use std::collections::HashMap;

use clap::Parser;
use imperium_core::{
	AdminNodeId, GameDate, GoodId, GovernanceKind, GovernanceWorld, HeredityLaw, LocationId,
	Modifier, ModifierKind, ModifierOp, PolityId, SuccessionKind, TimedModifier, TitleId,
	TitlePowers,
};
use imperium_core::authority::AuthoritySystem;
use imperium_core::network::{ChannelContext, OverlayNet};
use imperium_economy::{
	Building, BuildingRequirement, BuildingWorld, CraftsmanshipWorld, EconomyWorld, GoodRegistry,
	InputGroup, MerchantChannel, Recipe, RecipeRegistry, RecipeMasteryMap, RecipeSpreadConfig,
	StandardGoods, TradeWorld, compute_merchant_decisions, MerchantTraits,
};
use imperium_map::{AdminTier, Location, Terrain, World};
use imperium_pop::{JobType, PopStorage};
use imperium_ideas::{IdeaEngine, IdeaVector, vector::medieval_registry};
use imperium_disease::{Disease, DiseaseEngine};
use aether_schedule::{PhaseScheduler, PhaseId, TickInterval};
use rand::SeedableRng;
use tracing::info;

/// Imperium tick intervals.
const DAILY: TickInterval = 0;
const MONTHLY: TickInterval = 1;
const YEARLY: TickInterval = 2;

/// Per-polity runtime data (modifiers, etc.).
struct PolityState {
	modifiers: Vec<TimedModifier>,
}

/// ChannelContext implementation for the game state.
struct GameChannelContext<'a> {
	pops: &'a PopStorage,
}

impl ChannelContext for GameChannelContext<'_> {
	fn agent_count(&self, loc: LocationId, job: &str) -> f32 {
		let job_type = match job {
			"merchant" => JobType::Merchant,
			"artisan" => JobType::Artisan,
			"priest" => JobType::Priest,
			_ => return 0.0,
		};
		self.pops
			.pops_at(loc)
			.iter()
			.filter(|&&imperium_pop::PopIdx(i)| self.pops.job[i as usize] == job_type)
			.map(|&imperium_pop::PopIdx(i)| self.pops.size[i as usize] as f32)
			.sum()
	}

	fn cultural_distance(&self, _a: LocationId, _b: LocationId) -> f32 {
		0.2 // TODO: derive from actual CultureVector when implemented
	}

	fn infrastructure(&self, _from: LocationId, _to: LocationId) -> f32 {
		0.5 // TODO: derive from buildings/terrain
	}

	fn safety(&self, _from: LocationId, _to: LocationId) -> f32 {
		1.0 // TODO: derive from military state
	}
}

/// All registered phase IDs for dispatch.
struct Phases {
	production: PhaseId,
	recipe_production: PhaseId,
	trade_deliver: PhaseId,
	trade_intel: PhaseId,
	trade_dispatch: PhaseId,
	price_update: PhaseId,
	pop_economics: PhaseId,
	disease_spread: PhaseId,
	tax_collection: PhaseId,
	pop_growth: PhaseId,
	militancy: PhaseId,
	craftsmanship_decay: PhaseId,
	recipe_spread: PhaseId,
	idea_spread: PhaseId,
	disease_monthly: PhaseId,
	authority_propagation: PhaseId,
	overlay_rebuild: PhaseId,
	modifier_expiry: PhaseId,
	cache_recalc: PhaseId,
	yearly_summary: PhaseId,
}

fn build_scheduler() -> (PhaseScheduler, Phases) {
	let mut s = PhaseScheduler::new();

	// Daily phases — sequential pipeline.
	let production = s.register("production", DAILY, &[]);
	let recipe_production = s.register("recipe_production", DAILY, &[production]);
	let trade_deliver = s.register("trade_deliver", DAILY, &[recipe_production]);
	let trade_intel = s.register("trade_intel", DAILY, &[trade_deliver]);
	let trade_dispatch = s.register("trade_dispatch", DAILY, &[trade_intel]);
	let price_update = s.register("price_update", DAILY, &[trade_dispatch]);
	let pop_economics = s.register("pop_economics", DAILY, &[price_update]);
	let disease_spread = s.register("disease_spread", DAILY, &[pop_economics]);

	// Monthly phases — some can run in parallel.
	let tax_collection = s.register("tax_collection", MONTHLY, &[]);
	let pop_growth = s.register("pop_growth", MONTHLY, &[]);
	let militancy = s.register("militancy", MONTHLY, &[pop_growth]);
	let craftsmanship_decay = s.register("craftsmanship_decay", MONTHLY, &[]);
	let recipe_spread = s.register("recipe_spread", MONTHLY, &[craftsmanship_decay]);
	let idea_spread = s.register("idea_spread", MONTHLY, &[]);
	let disease_monthly = s.register("disease_monthly", MONTHLY, &[]);
	let authority_propagation = s.register("authority_propagation", MONTHLY, &[]);
	let overlay_rebuild = s.register("overlay_rebuild", MONTHLY, &[recipe_spread, idea_spread]);
	let modifier_expiry = s.register("modifier_expiry", MONTHLY, &[]);
	let cache_recalc = s.register("cache_recalc", MONTHLY, &[overlay_rebuild, authority_propagation]);

	// Yearly.
	let yearly_summary = s.register("yearly_summary", YEARLY, &[]);

	let phases = Phases {
		production,
		recipe_production,
		trade_deliver,
		trade_intel,
		trade_dispatch,
		price_update,
		pop_economics,
		disease_spread,
		tax_collection,
		pop_growth,
		militancy,
		craftsmanship_decay,
		recipe_spread,
		idea_spread,
		disease_monthly,
		authority_propagation,
		overlay_rebuild,
		modifier_expiry,
		cache_recalc,
		yearly_summary,
	};

	(s, phases)
}

/// Top-level game state.
struct GameState {
	date: GameDate,
	world: World,
	governance: GovernanceWorld,
	pops: PopStorage,
	economy: EconomyWorld,
	trade: TradeWorld,
	good_registry: GoodRegistry,
	recipe_registry: RecipeRegistry,
	buildings: BuildingWorld,
	craftsmanship: CraftsmanshipWorld,
	/// What each location produces as raw goods (base, from terrain).
	base_production: HashMap<LocationId, Vec<(GoodId, f32)>>,
	/// Which recipes are available at each location.
	location_recipes: HashMap<LocationId, Vec<imperium_core::RecipeId>>,
	/// Goods that pops need to survive.
	pop_demand_goods: Vec<GoodId>,
	/// Merchant overlay network (rebuilt monthly).
	merchant_net: OverlayNet,
	/// Transport costs per edge (simplified).
	transport_costs: HashMap<(LocationId, LocationId), f32>,
	/// Transit times per edge.
	transit_times: HashMap<(LocationId, LocationId), u8>,
	polity_states: HashMap<PolityId, PolityState>,
	/// Recipe mastery tracking (per-location, per-recipe).
	recipe_mastery: RecipeMasteryMap,
	/// Idea/思潮 engine — per-pop belief vectors.
	idea_engine: IdeaEngine,
	/// Disease engine — SIR epidemics.
	disease_engine: DiseaseEngine,
	/// Control authority propagation.
	authority: AuthoritySystem,
	/// Phase scheduler.
	scheduler: PhaseScheduler,
	phases: Phases,
}

impl GameState {
	fn tick(&mut self) {
		// Run daily phases in dependency order.
		let daily_layers = self.scheduler.resolve(DAILY);
		for layer in &daily_layers {
			for &phase in layer {
				self.run_phase(phase);
			}
		}

		// Run monthly phases on month tick.
		if self.date.is_month_tick() {
			let monthly_layers = self.scheduler.resolve(MONTHLY);
			for layer in &monthly_layers {
				for &phase in layer {
					self.run_phase(phase);
				}
			}
		}

		// Run yearly phases on year tick.
		if self.date.is_year_tick() {
			let yearly_layers = self.scheduler.resolve(YEARLY);
			for layer in &yearly_layers {
				for &phase in layer {
					self.run_phase(phase);
				}
			}
		}

		self.date.advance_day();
	}

	fn run_phase(&mut self, phase: PhaseId) {
		let p = &self.phases;

		if phase == p.production {
			self.economy.daily_production(
				&self.pops,
				&self.base_production,
				&self.pop_demand_goods,
			);
		} else if phase == p.recipe_production {
			let locs_with_recipes: Vec<_> = self.location_recipes.keys().copied().collect();
			for loc in locs_with_recipes {
				let recipes = self.location_recipes[&loc].clone();
				self.economy.daily_recipe_production(
					loc,
					&self.recipe_registry,
					&recipes,
					&self.buildings,
					&mut self.craftsmanship,
					&self.pops,
				);
			}
		} else if phase == p.trade_deliver {
			self.trade.transit.daily_advance(&mut self.economy);
		} else if phase == p.trade_intel {
			let mut rng = rand::rng();
			self.trade
				.intel
				.daily_observe_neighbors(&self.world.geo.adjacency, &self.economy, &mut rng);
			self.trade.intel.daily_age_rumors();
		} else if phase == p.trade_dispatch {
			let mut rng = rand::rng();
			let good_categories: HashMap<GoodId, imperium_economy::GoodCategory> = self
				.good_registry
				.goods
				.iter()
				.map(|(id, g)| (id, g.category))
				.collect();
			let merchant_traits: HashMap<LocationId, MerchantTraits> = HashMap::new();
			let decisions = compute_merchant_decisions(
				&self.trade.intel,
				&self.economy,
				&self.pops,
				&self.world.geo.adjacency,
				&good_categories,
				&merchant_traits,
				&self.transport_costs,
				&mut rng,
			);
			if !decisions.is_empty() {
				let spoilage: HashMap<(LocationId, LocationId), f32> = HashMap::new();
				self.trade.transit.dispatch(
					&decisions,
					&self.transit_times,
					&spoilage,
					&mut self.economy,
				);
			}
		} else if phase == p.price_update {
			let base_prices: HashMap<GoodId, f32> = self
				.good_registry
				.goods
				.iter()
				.map(|(id, g)| (id, g.base_price))
				.collect();
			self.economy.daily_price_update(&base_prices, 0.1);
		} else if phase == p.pop_economics {
			self.economy.update_pop_income(&mut self.pops);
			self.economy.update_pop_needs(&mut self.pops);
		} else if phase == p.disease_spread {
			let disease_edges: Vec<(LocationId, LocationId, f32)> = self
				.merchant_net
				.edges_from
				.values()
				.flat_map(|edges| {
					edges.iter().map(|e| (e.from, e.to, e.properties.bandwidth * 0.1))
				})
				.collect();
			let deaths = self.disease_engine.daily_tick(&disease_edges, &|loc| {
				let pop = self.pops.population_at(loc);
				(pop as f32 / 5000.0).clamp(0.5, 3.0)
			});
			for (&loc, &death_fraction) in &deaths {
				let indices: Vec<u32> = self.pops.pops_at(loc).iter().map(|p| p.0).collect();
				for i in indices {
					let i = i as usize;
					let dead = (self.pops.size[i] as f32 * death_fraction).round() as u32;
					self.pops.size[i] = self.pops.size[i].saturating_sub(dead);
				}
			}
		} else if phase == p.tax_collection {
			self.economy.monthly_collect_taxes(&self.pops);
		} else if phase == p.pop_growth {
			self.pops.monthly_growth(0.002);
		} else if phase == p.militancy {
			self.pops.monthly_update_militancy();
		} else if phase == p.craftsmanship_decay {
			self.craftsmanship.monthly_decay_all(|loc| {
				self.pops
					.pops_at(loc)
					.iter()
					.filter(|&&imperium_pop::PopIdx(i)| {
						self.pops.job[i as usize] == JobType::Artisan
					})
					.map(|&imperium_pop::PopIdx(i)| self.pops.size[i as usize])
					.sum()
			});
		} else if phase == p.recipe_spread {
			let recipe_ids: Vec<_> = self
				.location_recipes
				.values()
				.flatten()
				.copied()
				.collect::<std::collections::HashSet<_>>()
				.into_iter()
				.collect();
			let edges: Vec<(LocationId, LocationId, f32)> = self
				.merchant_net
				.edges_from
				.values()
				.flat_map(|el| el.iter().map(|e| (e.from, e.to, e.properties.bandwidth.min(1.0))))
				.collect();
			let config = RecipeSpreadConfig::default();
			for recipe in &recipe_ids {
				let events = self.recipe_mastery.monthly_spread(
					*recipe,
					&edges,
					&config,
					&|loc, rid| self.location_recipes.get(&loc).is_some_and(|rs| rs.contains(&rid)),
				);
				for event in &events {
					match event {
						imperium_economy::RecipeSpreadEvent::Discovered(loc, rid) => {
							let name = self.recipe_registry.get(*rid).map(|r| r.name.as_str()).unwrap_or("?");
							info!("  Recipe discovered: {name} at {:?}", loc);
						}
						imperium_economy::RecipeSpreadEvent::Lost(loc, rid) => {
							let name = self.recipe_registry.get(*rid).map(|r| r.name.as_str()).unwrap_or("?");
							info!("  Recipe lost: {name} at {:?}", loc);
						}
					}
				}
			}
		} else if phase == p.idea_spread {
			let scholar_edges: Vec<(LocationId, LocationId, f32)> = self
				.merchant_net
				.edges_from
				.values()
				.flat_map(|el| el.iter().map(|e| (e.from, e.to, e.properties.bandwidth.min(1.0) * 0.5)))
				.collect();
			let mut rng = rand::rng();
			self.idea_engine.monthly_spread(
				&self.pops,
				&self.world.geo.adjacency,
				&scholar_edges,
				&mut rng,
			);
		} else if phase == p.disease_monthly {
			self.disease_engine.monthly_immunity_decay();
		} else if phase == p.authority_propagation {
			// Propagate control authority from each polity's capital.
			for (polity_id, polity) in &self.governance.polities {
				if let Some(capital) = polity.capital {
					let owned = self.world.geo.locations_owned_by(polity_id);
					let gov_kind = polity.government;
					self.authority.monthly_propagate(
						capital,
						&owned,
						&self.world.geo.adjacency,
						&|_from, _to| {
							// Decay factor based on governance type.
							match gov_kind {
								GovernanceKind::Bureaucratic => 0.92,
								GovernanceKind::Feudal => 0.75,
								GovernanceKind::MilitaryGovernor => 0.85,
								_ => 0.80,
							}
						},
					);
				}
			}
		} else if phase == p.overlay_rebuild {
			let ctx = GameChannelContext { pops: &self.pops };
			self.merchant_net.rebuild(
				&MerchantChannel,
				&self.world.geo.adjacency,
				&ctx,
			);
		} else if phase == p.modifier_expiry {
			for state in self.polity_states.values_mut() {
				state
					.modifiers
					.retain(|m: &TimedModifier| !m.is_expired(&self.date));
			}
		} else if phase == p.cache_recalc {
			self.world.recalculate_caches();
		} else if phase == p.yearly_summary {
			self.log_yearly_summary();
		}
	}

	fn log_yearly_summary(&self) {
		info!("═══ Year {} Summary ═══", self.date.year());
		for (polity_id, polity) in &self.governance.polities {
			let locs = self.world.geo.locations_owned_by(polity_id);
			let loc_count = locs.len();
			let total_dev: f32 = locs
				.iter()
				.filter_map(|&id| self.world.geo.locations.get(id))
				.map(|loc| loc.total_dev())
				.sum();

			let total_pop: u64 = locs
				.iter()
				.map(|&loc| self.pops.population_at(loc))
				.sum();

			let tax_rev: f32 = locs
				.iter()
				.filter_map(|&loc| self.economy.local.get(&loc))
				.map(|e| e.tax_revenue)
				.sum();

			let sovereign = &self.governance.titles[polity.sovereign_title];
			let title_count = self.governance.titles_in_polity(polity_id).len();

			info!(
				"  {} [{}]: {} locs, {:.0} dev, {} pop, {:.1} tax/mo, {} titles ({:?})",
				polity.name,
				polity.tag,
				loc_count,
				total_dev,
				total_pop,
				tax_rev,
				title_count,
				sovereign.governance,
			);

			for &vassal_id in &sovereign.vassals {
				if let Some(vassal) = self.governance.titles.get(vassal_id) {
					info!(
						"    └─ {} [{:?}] autonomy={:.0}%",
						vassal.name,
						vassal.governance,
						vassal.autonomy * 100.0,
					);
				}
			}

			// Show top craftsmanship specializations.
			let mut masteries: Vec<_> = locs
				.iter()
				.flat_map(|&loc| {
					self.craftsmanship
						.levels
						.iter()
						.filter(move |&(&(l, _), _)| l == loc)
						.map(move |(&(_, recipe_id), level)| {
							let recipe_name = self
								.recipe_registry
								.get(recipe_id)
								.map(|r| r.name.as_str())
								.unwrap_or("?");
							(recipe_name, level.mastery)
						})
				})
				.filter(|(_, m)| *m > 0.01)
				.collect();
			masteries.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
			for (name, mastery) in masteries.iter().take(3) {
				info!("    ★ {} mastery={:.1}%", name, mastery * 100.0);
			}

			if let Some(state) = self.polity_states.get(&polity_id) {
				for m in &state.modifiers {
					info!("    modifier: {}", m.name);
				}
			}
		}

		// Global trade stats.
		let in_transit = self.trade.transit.total_in_transit();
		let shipments = self.trade.transit.shipment_count();
		if shipments > 0 || in_transit > 0.1 {
			info!(
				"  Trade: {} shipments in transit, {:.1} goods moving",
				shipments, in_transit
			);
		}

		// Authority stats.
		for (polity_id, polity) in &self.governance.polities {
			if polity.capital.is_some() {
				let locs = self.world.geo.locations_owned_by(polity_id);
				let min_auth = locs.iter()
					.map(|&l| self.authority.get(l))
					.fold(1.0f32, f32::min);
				let avg_auth: f32 = if locs.is_empty() { 0.0 } else {
					locs.iter().map(|&l| self.authority.get(l)).sum::<f32>() / locs.len() as f32
				};
				if avg_auth > 0.01 {
					info!(
						"  {} authority: avg={:.0}%, min={:.0}%",
						polity.tag, avg_auth * 100.0, min_auth * 100.0
					);
				}
			}
		}

		// Disease stats.
		for (disease_id, disease) in &self.disease_engine.diseases {
			let outbreaks = self.disease_engine.active_outbreaks(*disease_id);
			if !outbreaks.is_empty() {
				info!(
					"  🦠 {}: {} active outbreaks (worst: {:.1}% infected)",
					disease.name,
					outbreaks.len(),
					outbreaks.iter().map(|(_, i)| *i).fold(0.0f32, f32::max) * 100.0
				);
			}
		}
	}
}

/// Build a demo with France (feudal), Tang Dynasty (bureaucratic + jiedushi).
fn build_demo() -> GameState {
	let mut world = World::new();
	let mut gov = GovernanceWorld::new();
	let mut pops = PopStorage::new();
	let mut good_reg = GoodRegistry::new();
	let std_goods = StandardGoods::register(&mut good_reg);
	let mut base_production: HashMap<LocationId, Vec<(GoodId, f32)>> = HashMap::new();
	let pop_demand_goods = vec![std_goods.grain, std_goods.cloth];
	let mut polity_states = HashMap::new();
	let mut recipe_reg = RecipeRegistry::new();
	let mut building_world = BuildingWorld::new();
	let craftsmanship = CraftsmanshipWorld::new();
	let mut location_recipes: HashMap<LocationId, Vec<imperium_core::RecipeId>> = HashMap::new();

	// Register recipes
	let recipe_cloth = recipe_reg.register(Recipe {
		name: "Weave Cloth".into(),
		input_groups: vec![InputGroup::single(std_goods.wool, 1.5)],
		outputs: vec![(std_goods.cloth, 1.0)],
		required_job: JobType::Artisan,
		building_req: BuildingRequirement::Enhancing("textile_mill".into(), 0.2, 1.0),
		labor_per_unit: 5.0,
	});

	let recipe_tools = recipe_reg.register(Recipe {
		name: "Forge Tools".into(),
		input_groups: vec![
			InputGroup::single(std_goods.iron, 2.0),
			InputGroup::single(std_goods.wood, 1.0),
		],
		outputs: vec![(std_goods.tools, 1.0)],
		required_job: JobType::Artisan,
		building_req: BuildingRequirement::Required("smithy".into()),
		labor_per_unit: 8.0,
	});

	let recipe_wine = recipe_reg.register(Recipe {
		name: "Brew Wine".into(),
		input_groups: vec![InputGroup::single(std_goods.grain, 3.0)],
		outputs: vec![(std_goods.wine, 1.0)],
		required_job: JobType::Artisan,
		building_req: BuildingRequirement::Enhancing("brewery".into(), 0.2, 1.0),
		labor_per_unit: 4.0,
	});

	// We need culture/religion IDs for pops.
	let mut cultures: slotmap::SlotMap<imperium_core::CultureId, ()> = slotmap::SlotMap::with_key();
	let mut religions: slotmap::SlotMap<imperium_core::ReligionId, ()> = slotmap::SlotMap::with_key();
	let french = cultures.insert(());
	let han = cultures.insert(());
	let catholic = religions.insert(());
	let buddhist = religions.insert(());

	// ═══ FRANCE (Feudal) ═══
	let (france_id, fra_king) = gov.create_polity(
		"France",
		"FRA",
		"King of France",
		GovernanceKind::Feudal,
		SuccessionKind::Hereditary {
			law: HeredityLaw::Primogeniture,
		},
		None,
	);

	polity_states.insert(
		france_id,
		PolityState {
			modifiers: vec![TimedModifier::permanent(
				"Élan National",
				Modifier::new().with(ModifierKind::TaxIncome, ModifierOp::Additive, 0.10),
			)],
		},
	);

	// French vassal offices
	let duke_idf = gov.create_vassal_title(
		fra_king,
		"Duke of Île-de-France",
		GovernanceKind::Feudal,
		SuccessionKind::Hereditary { law: HeredityLaw::Primogeniture },
		TitlePowers::feudal_vassal(),
		None,
	);

	let duke_normandy = gov.create_vassal_title(
		fra_king,
		"Duke of Normandy",
		GovernanceKind::Feudal,
		SuccessionKind::Hereditary { law: HeredityLaw::Primogeniture },
		TitlePowers::feudal_vassal(),
		None,
	);

	let duke_provence = gov.create_vassal_title(
		fra_king,
		"Duke of Provence",
		GovernanceKind::Feudal,
		SuccessionKind::Hereditary { law: HeredityLaw::Primogeniture },
		TitlePowers::feudal_vassal(),
		None,
	);

	// Create French locations
	let fra_locs: Vec<_> = [
		(Terrain::Plains, (2.3, 48.9), (5.0, 4.0, 3.0)),  // Paris
		(Terrain::Plains, (1.9, 47.9), (3.0, 3.0, 2.0)),  // Orléans
		(Terrain::Plains, (1.1, 49.4), (3.0, 2.0, 2.0)),  // Rouen
		(Terrain::Coast, (-0.4, 49.2), (2.0, 2.0, 3.0)),  // Caen
		(Terrain::Hills, (4.8, 45.8), (3.0, 4.0, 2.0)),   // Lyon
		(Terrain::Coast, (5.4, 43.3), (3.0, 5.0, 2.0)),   // Marseille
		(Terrain::Plains, (4.8, 43.9), (2.0, 3.0, 1.0)),  // Avignon
	]
	.into_iter()
	.map(|(terrain, pos, (t, p, m))| {
		world.geo.create_location(
			Location::new(terrain, pos)
				.with_owner(france_id)
				.with_dev(t, p, m),
		)
	})
	.collect();

	// Adjacencies
	world.geo.add_adjacency(fra_locs[0], fra_locs[1]); // Paris-Orléans
	world.geo.add_adjacency(fra_locs[0], fra_locs[2]); // Paris-Rouen
	world.geo.add_adjacency(fra_locs[2], fra_locs[3]); // Rouen-Caen
	world.geo.add_adjacency(fra_locs[4], fra_locs[5]); // Lyon-Marseille
	world.geo.add_adjacency(fra_locs[5], fra_locs[6]); // Marseille-Avignon

	// French admin: Commune (0) → Département (1)
	world.register_admin_system(
		france_id,
		vec![
			AdminTier { name: "Commune".into(), level: 0 },
			AdminTier { name: "Duché".into(), level: 1 },
		],
	);

	let fra_admin = world.admin.get_mut(france_id).unwrap();

	let idf_dept = fra_admin.create_node("Île-de-France", 1, None);
	let norm_dept = fra_admin.create_node("Normandie", 1, None);
	let prov_dept = fra_admin.create_node("Provence", 1, None);

	let paris_c = fra_admin.create_node("Paris", 0, Some(idf_dept));
	let orleans_c = fra_admin.create_node("Orléans", 0, Some(idf_dept));
	let rouen_c = fra_admin.create_node("Rouen", 0, Some(norm_dept));
	let caen_c = fra_admin.create_node("Caen", 0, Some(norm_dept));
	let lyon_c = fra_admin.create_node("Lyon", 0, Some(prov_dept));
	let marseille_c = fra_admin.create_node("Marseille", 0, Some(prov_dept));
	let avignon_c = fra_admin.create_node("Avignon", 0, Some(prov_dept));

	fra_admin.assign_location(fra_locs[0], paris_c);
	fra_admin.assign_location(fra_locs[1], orleans_c);
	fra_admin.assign_location(fra_locs[2], rouen_c);
	fra_admin.assign_location(fra_locs[3], caen_c);
	fra_admin.assign_location(fra_locs[4], lyon_c);
	fra_admin.assign_location(fra_locs[5], marseille_c);
	fra_admin.assign_location(fra_locs[6], avignon_c);

	// Link titles to admin jurisdiction
	gov.set_jurisdiction(duke_idf, vec![idf_dept]);
	gov.set_jurisdiction(duke_normandy, vec![norm_dept]);
	gov.set_jurisdiction(duke_provence, vec![prov_dept]);

	// French pops + buildings + recipes
	for (i, &loc) in fra_locs.iter().enumerate() {
		pops.add(loc, french, catholic, JobType::Farmer, 8000);
		pops.add(loc, french, catholic, JobType::Artisan, 2000);
		pops.add(loc, french, catholic, JobType::Merchant, 1000);
		base_production.insert(loc, vec![
			(std_goods.grain, 8.0),
			(std_goods.wool, 3.0),
			(std_goods.wood, 2.0),
		]);
		// All French locations can brew wine (cottage industry).
		location_recipes.entry(loc).or_default().push(recipe_wine);

		// Lyon (i=4) and Marseille (i=5) have textile mills.
		if i == 4 || i == 5 {
			building_world.add_building(loc, Building::new("textile_mill", 2, 500));
			location_recipes.entry(loc).or_default().push(recipe_cloth);
		}
		// Paris area (i=0) has smithy.
		if i == 0 {
			building_world.add_building(loc, Building::new("smithy", 1, 200));
			base_production.get_mut(&loc).unwrap().push((std_goods.iron, 1.0));
			location_recipes.entry(loc).or_default().push(recipe_tools);
		}
	}

	// ═══ TANG DYNASTY (Bureaucratic + Military Governors) ═══
	let (tang_id, tang_emperor) = gov.create_polity(
		"Tang Dynasty",
		"TNG",
		"Emperor of Tang",
		GovernanceKind::Bureaucratic,
		SuccessionKind::Hereditary {
			law: HeredityLaw::Primogeniture,
		},
		None,
	);

	polity_states.insert(
		tang_id,
		PolityState {
			modifiers: vec![TimedModifier::permanent(
				"Mandate of Heaven",
				Modifier::new().with(ModifierKind::AdminEfficiency, ModifierOp::Multiplicative, 1.15),
			)],
		},
	);

	// Jiedushi — military governor with high autonomy
	let jiedushi_hebei = gov.create_vassal_title(
		tang_emperor,
		"Jiedushi of Hebei",
		GovernanceKind::MilitaryGovernor,
		SuccessionKind::Appointed {
			by: tang_emperor,
			term_limited: false,
			term_days: 0,
		},
		TitlePowers::military_governor(),
		None,
	);
	gov.titles.get_mut(jiedushi_hebei).unwrap().autonomy = 0.7;

	// Regular bureaucratic prefects under the jiedushi
	let _zhifu_youzhou = gov.create_vassal_title(
		jiedushi_hebei,
		"Prefect of Youzhou (幽州知府)",
		GovernanceKind::Bureaucratic,
		SuccessionKind::Appointed {
			by: tang_emperor, // appointed by emperor, NOT jiedushi
			term_limited: true,
			term_days: 365 * 3,
		},
		TitlePowers::bureaucrat(),
		None,
	);

	// Direct bureaucratic province under emperor (no jiedushi)
	let _zhifu_chang = gov.create_vassal_title(
		tang_emperor,
		"Prefect of Chang'an (长安知府)",
		GovernanceKind::Bureaucratic,
		SuccessionKind::Appointed {
			by: tang_emperor,
			term_limited: true,
			term_days: 365 * 3,
		},
		TitlePowers::bureaucrat(),
		None,
	);

	// Tang locations
	let tang_locs: Vec<_> = [
		(Terrain::Plains, (108.9, 34.3), (8.0, 6.0, 4.0)),  // Chang'an
		(Terrain::Plains, (116.4, 39.9), (4.0, 3.0, 5.0)),  // Youzhou (Beijing)
		(Terrain::Plains, (114.5, 38.0), (3.0, 3.0, 4.0)),  // Hebei province
		(Terrain::Plains, (113.3, 34.8), (5.0, 4.0, 3.0)),  // Luoyang
		(Terrain::Hills, (104.1, 30.6), (3.0, 4.0, 2.0)),   // Chengdu
	]
	.into_iter()
	.map(|(terrain, pos, (t, p, m))| {
		world.geo.create_location(
			Location::new(terrain, pos)
				.with_owner(tang_id)
				.with_dev(t, p, m),
		)
	})
	.collect();

	world.geo.add_adjacency(tang_locs[0], tang_locs[3]); // Chang'an-Luoyang
	world.geo.add_adjacency(tang_locs[1], tang_locs[2]); // Youzhou-Hebei
	world.geo.add_adjacency(tang_locs[2], tang_locs[3]); // Hebei-Luoyang
	world.geo.add_adjacency(tang_locs[0], tang_locs[4]); // Chang'an-Chengdu

	// Tang admin: 县 County (0) → 府 Prefecture (1) → 道 Circuit (2)
	world.register_admin_system(
		tang_id,
		vec![
			AdminTier { name: "县 County".into(), level: 0 },
			AdminTier { name: "府 Prefecture".into(), level: 1 },
			AdminTier { name: "道 Circuit".into(), level: 2 },
		],
	);

	let tang_admin = world.admin.get_mut(tang_id).unwrap();

	let guannei = tang_admin.create_node("关内道 Guannei", 2, None);
	let hebei_circuit = tang_admin.create_node("河北道 Hebei", 2, None);

	let changan_pref = tang_admin.create_node("京兆府 Jingzhao", 1, Some(guannei));
	let chengdu_pref = tang_admin.create_node("蜀郡 Shu", 1, Some(guannei));
	let youzhou_pref = tang_admin.create_node("幽州 Youzhou", 1, Some(hebei_circuit));

	let changan_c = tang_admin.create_node("长安", 0, Some(changan_pref));
	let luoyang_c = tang_admin.create_node("洛阳", 0, Some(changan_pref));
	let chengdu_c = tang_admin.create_node("成都", 0, Some(chengdu_pref));
	let youzhou_c = tang_admin.create_node("幽州", 0, Some(youzhou_pref));
	let hebei_c = tang_admin.create_node("邢台", 0, Some(youzhou_pref));

	tang_admin.assign_location(tang_locs[0], changan_c);
	tang_admin.assign_location(tang_locs[3], luoyang_c);
	tang_admin.assign_location(tang_locs[4], chengdu_c);
	tang_admin.assign_location(tang_locs[1], youzhou_c);
	tang_admin.assign_location(tang_locs[2], hebei_c);

	// Link titles to admin jurisdiction
	gov.set_jurisdiction(jiedushi_hebei, vec![hebei_circuit]);

	// Tang pops + buildings + recipes
	for (i, &loc) in tang_locs.iter().enumerate() {
		pops.add(loc, han, buddhist, JobType::Farmer, 15000);
		pops.add(loc, han, buddhist, JobType::Artisan, 3000);
		pops.add(loc, han, buddhist, JobType::Merchant, 2000);
		base_production.insert(loc, vec![
			(std_goods.grain, 10.0),
			(std_goods.iron, 2.0),
			(std_goods.wood, 3.0),
		]);
		// All Tang locations can forge tools.
		building_world.add_building(loc, Building::new("smithy", 1, 300));
		location_recipes.entry(loc).or_default().push(recipe_tools);

		// Chang'an (i=0) is the silk capital — has a high-level textile mill.
		if i == 0 {
			building_world.add_building(loc, Building::new("textile_mill", 3, 800));
			base_production.get_mut(&loc).unwrap().push((std_goods.wool, 2.0));
			location_recipes.entry(loc).or_default().push(recipe_cloth);
		}
	}

	// Add Priest pops to key cities (for idea/scholar spread).
	pops.add(fra_locs[0], french, catholic, JobType::Priest, 300);  // Paris
	pops.add(fra_locs[6], french, catholic, JobType::Priest, 200);  // Avignon (papal seat)
	pops.add(tang_locs[0], han, buddhist, JobType::Priest, 500);    // Chang'an
	pops.add(tang_locs[3], han, buddhist, JobType::Priest, 300);    // Luoyang

	// Initialize recipe mastery — locations start with mastery for their known recipes.
	let mut recipe_mastery = RecipeMasteryMap::new();
	for (&loc, recipes) in &location_recipes {
		for &recipe in recipes {
			recipe_mastery.set(loc, recipe, 0.7); // above full mastery threshold
		}
	}

	// Initialize idea engine.
	let idea_reg = medieval_registry();
	let dim_count = idea_reg.len();
	let mut idea_engine = IdeaEngine::new(dim_count);
	let base_idea = IdeaVector::medieval_default(dim_count);
	// Init idea vectors for all existing pops.
	let mut idea_rng = rand::rngs::SmallRng::seed_from_u64(42);
	for _ in 0..pops.len() {
		idea_engine.init_pop(&base_idea, &mut idea_rng);
	}
	// Set some differentiated ideas for French vs Tang.
	// French pops: higher mercantilism. Tang: higher centralization + scholasticism.
	for &loc in &fra_locs {
		for &imperium_pop::PopIdx(i) in pops.pops_at(loc) {
			if let Some(idea) = idea_engine.pop_ideas.get_mut(i as usize) {
				idea.inner.set_by_index(1, 0.6); // mercantilism
			}
		}
	}
	for &loc in &tang_locs {
		for &imperium_pop::PopIdx(i) in pops.pops_at(loc) {
			if let Some(idea) = idea_engine.pop_ideas.get_mut(i as usize) {
				idea.inner.set_by_index(0, 0.7); // centralization
				idea.inner.set_by_index(3, 0.6); // scholasticism
			}
		}
	}

	// Set capitals.
	gov.polities.get_mut(france_id).unwrap().capital = Some(fra_locs[0]); // Paris
	gov.polities.get_mut(tang_id).unwrap().capital = Some(tang_locs[0]); // Chang'an

	// Initialize authority system.
	let authority = AuthoritySystem::new();

	// Initialize disease engine (empty — outbreak seeded later in game loop).
	let disease_engine = DiseaseEngine::new();

	// Build phase scheduler.
	let (scheduler, phases) = build_scheduler();

	// Recalculate caches.
	world.recalculate_caches();

	// Build transport costs and transit times from adjacency.
	let mut transport_costs: HashMap<(LocationId, LocationId), f32> = HashMap::new();
	let mut transit_times: HashMap<(LocationId, LocationId), u8> = HashMap::new();
	for (&loc, neighbors) in &world.geo.adjacency {
		for &neighbor in neighbors {
			transport_costs.insert((loc, neighbor), 0.5);
			transit_times.insert((loc, neighbor), 1);
		}
	}

	// Build initial merchant overlay.
	let merchant_net = {
		let ctx = GameChannelContext { pops: &pops };
		let mut net = OverlayNet::new();
		net.rebuild(&MerchantChannel, &world.geo.adjacency, &ctx);
		net
	};

	GameState {
		date: GameDate::new(755, 1, 1),
		world,
		governance: gov,
		pops,
		economy: EconomyWorld::new(),
		trade: TradeWorld::new(),
		good_registry: good_reg,
		recipe_registry: recipe_reg,
		buildings: building_world,
		craftsmanship,
		base_production,
		location_recipes,
		pop_demand_goods,
		merchant_net,
		transport_costs,
		transit_times,
		polity_states,
		recipe_mastery,
		idea_engine,
		disease_engine,
		authority,
		scheduler,
		phases,
	}
}

#[derive(Parser)]
#[command(name = "imperium", about = "Grand strategy game simulation")]
struct Cli {
	/// Number of days to simulate.
	#[arg(long, default_value = "365")]
	days: u32,
}

fn main() {
	tracing_subscriber::fmt()
		.with_target(false)
		.with_level(false)
		.init();

	let cli = Cli::parse();

	info!("Imperium — Grand Strategy Simulation");
	info!("Starting simulation for {} days", cli.days);

	let mut state = build_demo();
	state.log_yearly_summary();

	// Register a disease for later outbreak.
	let plague_id = {
		let mut diseases: slotmap::SlotMap<imperium_core::DiseaseId, ()> = slotmap::SlotMap::with_key();
		let id = diseases.insert(());
		state.disease_engine.register_disease(Disease {
			id,
			name: "Black Death".into(),
			transmission_rate: 0.15,
			recovery_rate: 0.04,
			mortality_rate: 0.01,
			immunity_duration_months: 36,
			severity: 0.6,
		});
		id
	};

	// Demo event: An Lushan Rebellion (day 100) — jiedushi seizes independence
	let mut rebellion_done = false;
	let mut plague_seeded = false;

	for day in 0..cli.days {
		if day == 100 && !rebellion_done {
			info!("");
			info!("══ EVENT: An Lushan Rebellion! ══");
			info!("  The Jiedushi of Hebei declares independence!");

			// Find the Hebei jiedushi office
			let hebei_office = state
				.governance
				.titles
				.iter()
				.find(|(_, o)| o.name == "Jiedushi of Hebei")
				.map(|(id, _)| id);

			if let Some(hebei_id) = hebei_office {
				// The jiedushi declares independence — becomes a new polity
				let old_polity = state.governance.titles[hebei_id].polity;

				// Create new rebel polity
				let (yan_id, yan_emperor) = state.governance.create_polity(
					"Great Yan",
					"YAN",
					"Emperor of Yan",
					GovernanceKind::MilitaryGovernor,
					SuccessionKind::Conquest,
					state.governance.titles[hebei_id].holder,
				);

				// Transfer the jiedushi's sub-offices to the new polity
				let sub_offices: Vec<_> = state.governance.titles[hebei_id].vassals.clone();
				for sub in sub_offices {
					state.governance.transfer_vassalage(sub, yan_emperor);
				}

				// Remove from Tang
				let tang_sovereign = state.governance.polities[old_polity].sovereign_title;
				if let Some(tang) = state.governance.titles.get_mut(tang_sovereign) {
					tang.vassals.retain(|&v| v != hebei_id);
				}

				// Transfer locations
				let hebei_circuit = state
					.governance
					.titles
					.get(hebei_id)
					.map(|o| o.jurisdiction.clone())
					.unwrap_or_default();

				// Transfer location ownership
				if let Some(tang_admin) = state.world.admin.get(old_polity) {
					let mut locs_to_transfer = Vec::new();
					for &node_id in &hebei_circuit {
						collect_locations(tang_admin, node_id, &mut locs_to_transfer);
					}
					for &loc in &locs_to_transfer {
						state.world.geo.transfer_ownership(loc, yan_id);
					}
					info!("  {} locations transferred to Great Yan", locs_to_transfer.len());
				}

				// Remove the old jiedushi office (replaced by the emperor office)
				state.governance.titles.remove(hebei_id);

				state.polity_states.insert(
					yan_id,
					PolityState {
						modifiers: vec![TimedModifier::permanent(
							"Mandate Usurper",
							Modifier::new()
								.with(ModifierKind::Morale, ModifierOp::Multiplicative, 1.20),
						)],
					},
				);

				info!("  Great Yan dynasty established!");
			}
			rebellion_done = true;
			info!("");
		}

		// Day 200: Black Death arrives at Marseille via trade routes.
		if day == 200 && !plague_seeded {
			info!("");
			info!("══ EVENT: Black Death arrives at Marseille! ══");
			// Marseille is fra_locs[5], but we don't have that ID here.
			// Find Marseille by looking at France's locations with Coast terrain.
			let marseille = state
				.world
				.geo
				.locations
				.iter()
				.find(|(_, loc)| loc.terrain == Terrain::Coast && loc.position.0 > 5.0 && loc.position.1 > 43.0)
				.map(|(id, _)| id);

			if let Some(loc) = marseille {
				state.disease_engine.seed_outbreak(loc, plague_id, 0.02);
				info!("  2% of population initially infected");
			}
			plague_seeded = true;
			info!("");
		}

		state.tick();
	}

	// Final state
	info!("");
	info!("══ Final State ({}) ══", state.date);
	state.log_yearly_summary();

	// Print governance trees
	info!("");
	for (polity_id, polity) in &state.governance.polities {
		info!("══ {} Governance Tree ══", polity.name);
		print_office_tree(&state.governance, polity.sovereign_title, 0);

		// Print admin tree if available
		if let Some(admin) = state.world.admin.get(polity_id) {
			info!("  ── Admin Structure ──");
			for &root in &admin.root_nodes {
				print_admin_tree(admin, root, 1);
			}
		}
		info!("");
	}

	info!("Simulation complete. {} days elapsed.", cli.days);
}

fn collect_locations(
	admin: &imperium_map::AdminSystem,
	node: AdminNodeId,
	out: &mut Vec<imperium_core::LocationId>,
) {
	if let Some(n) = admin.nodes.get(node) {
		match &n.children {
			imperium_map::AdminChildren::Locations(locs) => out.extend(locs),
			imperium_map::AdminChildren::Nodes(kids) => {
				for &kid in kids {
					collect_locations(admin, kid, out);
				}
			}
		}
	}
}

fn print_office_tree(gov: &GovernanceWorld, office: TitleId, depth: usize) {
	let Some(o) = gov.titles.get(office) else {
		return;
	};
	let indent = "  ".repeat(depth);
	let holder = o
		.holder
		.map(|_| "staffed")
		.unwrap_or("vacant");

	info!(
		"{}{} [{:?}] ({}, autonomy={:.0}%, tax={:.0}%, mil={:.0}%)",
		indent,
		o.name,
		o.governance,
		holder,
		o.autonomy * 100.0,
		o.powers.tax_authority * 100.0,
		o.powers.military_authority * 100.0,
	);

	for &vassal in &o.vassals {
		print_office_tree(gov, vassal, depth + 1);
	}
}

fn print_admin_tree(
	admin: &imperium_map::AdminSystem,
	node_id: AdminNodeId,
	depth: usize,
) {
	let Some(node) = admin.nodes.get(node_id) else {
		return;
	};
	let indent = "  ".repeat(depth);
	let tier_name = admin.tier_name(node.tier_level).unwrap_or("?");

	match &node.children {
		imperium_map::AdminChildren::Locations(locs) => {
			info!(
				"{}{} [{}]: ({} locations, {:.1} dev)",
				indent, node.name, tier_name, locs.len(), node.cached.total_dev,
			);
		}
		imperium_map::AdminChildren::Nodes(kids) => {
			info!(
				"{}{} [{}]: ({} sub-units, {:.1} dev)",
				indent, node.name, tier_name, kids.len(), node.cached.total_dev,
			);
			for &kid in kids {
				print_admin_tree(admin, kid, depth + 1);
			}
		}
	}
}
