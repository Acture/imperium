use std::collections::HashMap;

use clap::Parser;
use imperium_core::{
	AdminNodeId, CharacterId, GameDate, GoodId, GovernanceKind, GovernanceWorld, HeredityLaw,
	LocationId, Modifier, ModifierKind, ModifierOp, PolityId, ReligionId, SuccessionKind,
	TimedModifier, TitleId, TitlePowers,
};
use imperium_core::army::{self, ArmyWorld};
use imperium_core::authority::{AuthoritySystem, AuthorityType};
use imperium_core::character::CharacterWorld;
use imperium_core::event::{EventEngine, EventDef, Condition, Effect, EventContext};
use imperium_core::front::FrontSystem;
use imperium_core::religion::{Doctrine, ReligionWorld};
use imperium_core::supply::SupplySystem;
use imperium_core::network::{ChannelContext, OverlayNet};
use std::collections::HashSet;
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
	army_movement: PhaseId,
	supply_consumption: PhaseId,
	military_attrition: PhaseId,
	event_evaluation: PhaseId,
	front_detection: PhaseId,
	supply_propagation: PhaseId,
	religion_spread: PhaseId,
	character_aging: PhaseId,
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

	// Military daily phases.
	let army_movement = s.register("army_movement", DAILY, &[]);
	let supply_consumption = s.register("supply_consumption", DAILY, &[army_movement]);
	let military_attrition = s.register("military_attrition", DAILY, &[supply_consumption, disease_spread]);

	// Daily: event evaluation (after all daily phases).
	let event_evaluation = s.register("event_evaluation", DAILY, &[military_attrition]);

	// Military monthly phases.
	let front_detection = s.register("front_detection", MONTHLY, &[]);
	let supply_propagation = s.register("supply_propagation", MONTHLY, &[]);

	// Monthly: religion spread + character aging.
	let religion_spread = s.register("religion_spread", MONTHLY, &[]);
	let character_aging = s.register("character_aging", MONTHLY, &[]);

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
		army_movement,
		supply_consumption,
		military_attrition,
		event_evaluation,
		front_detection,
		supply_propagation,
		religion_spread,
		character_aging,
		authority_propagation,
		overlay_rebuild,
		modifier_expiry,
		cache_recalc,
		yearly_summary,
	};

	(s, phases)
}

/// EventContext implementation for condition evaluation.
struct GameEventContext<'a> {
	date: &'a GameDate,
	pops: &'a PopStorage,
	authority: &'a AuthoritySystem,
	governance: &'a GovernanceWorld,
	disease_engine: &'a imperium_disease::DiseaseEngine,
	idea_engine: &'a imperium_ideas::IdeaEngine,
}

impl EventContext for GameEventContext<'_> {
	fn date(&self) -> &GameDate { self.date }

	fn militancy_at(&self, loc: LocationId) -> f32 {
		self.pops.pops_at(loc).iter()
			.map(|&imperium_pop::PopIdx(i)| self.pops.militancy[i as usize])
			.sum::<f32>()
			/ self.pops.pops_at(loc).len().max(1) as f32
	}

	fn population_at(&self, loc: LocationId) -> u64 {
		self.pops.population_at(loc)
	}

	fn authority_at(&self, loc: LocationId) -> f32 {
		self.authority.get(loc, AuthorityType::Secular)
	}

	fn governance_of(&self, title: TitleId) -> Option<GovernanceKind> {
		self.governance.titles.get(title).map(|t| t.governance)
	}

	fn title_holder(&self, title: TitleId) -> Option<CharacterId> {
		self.governance.titles.get(title).and_then(|t| t.holder)
	}

	fn infection_at(&self, loc: LocationId) -> f32 {
		self.disease_engine.diseases.keys()
			.filter_map(|&did| self.disease_engine.get_state(loc, did))
			.map(|s| s.infected)
			.sum()
	}

	fn idea_dimension_at(&self, loc: LocationId, dim: usize) -> f32 {
		self.idea_engine.location_average(loc, self.pops)
			.map(|avg| avg.inner.get_by_index(dim))
			.unwrap_or(0.0)
	}

	fn religion_at(&self, loc: LocationId) -> Option<ReligionId> {
		// Dominant religion = religion of largest pop at location.
		self.pops.pops_at(loc).iter()
			.max_by_key(|&&imperium_pop::PopIdx(i)| self.pops.size[i as usize])
			.map(|&imperium_pop::PopIdx(i)| self.pops.religion[i as usize])
	}

	fn evaluate_custom(&self, name: &str) -> bool {
		match name {
			"any_province_rebellious" => {
				// True if ANY location has high militancy + low authority.
				self.pops.by_location.keys().any(|&loc| {
					let avg_militancy = {
						let pops = self.pops.pops_at(loc);
						if pops.is_empty() { return false; }
						pops.iter()
							.map(|&imperium_pop::PopIdx(i)| self.pops.militancy[i as usize])
							.sum::<f32>() / pops.len() as f32
					};
					let authority = self.authority.get(loc, AuthorityType::Secular);
					avg_militancy > 0.7 && authority < 0.2
				})
			}
			_ => false,
		}
	}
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
	/// Key good IDs for quick lookup.
	grain_id: GoodId,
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
	/// Military.
	army_world: ArmyWorld,
	supply: SupplySystem,
	fronts: FrontSystem,
	/// Character management.
	characters: CharacterWorld,
	/// Event engine.
	events: EventEngine,
	/// Religion system.
	religions: ReligionWorld,
	/// Phase scheduler.
	scheduler: PhaseScheduler,
	phases: Phases,
}

impl GameState {
	fn tick(&mut self) {
		// Monthly phases run FIRST on month ticks (setup before daily processing).
		if self.date.is_month_tick() {
			let monthly_layers = self.scheduler.resolve(MONTHLY);
			for layer in &monthly_layers {
				for &phase in layer {
					self.run_phase(phase);
				}
			}
		}

		// Run daily phases in dependency order.
		let daily_layers = self.scheduler.resolve(DAILY);
		for layer in &daily_layers {
			for &phase in layer {
				self.run_phase(phase);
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
		} else if phase == p.army_movement {
			self.army_world.daily_movement();
			let destroyed = self.army_world.remove_destroyed();
			for (_, name) in &destroyed {
				info!("  Army destroyed: {}", name);
			}
		} else if phase == p.supply_consumption {
			for (_, army_unit) in &mut self.army_world.armies {
				let local_supply = self.supply.get(army_unit.location);
				let terrain_name = self.world.geo.locations.get(army_unit.location)
					.map(|l| format!("{:?}", l.terrain))
					.unwrap_or_default();
				let attrition = army::terrain_attrition(&terrain_name);
				let casualties = army_unit.daily_supply_and_attrition(local_supply, attrition);
				if casualties > 10 {
					info!("  {} lost {} to attrition (supply={:.0}%)",
						army_unit.name, casualties, army_unit.supply_level * 100.0);
				}
			}
		} else if phase == p.military_attrition {
			// Combined with supply_consumption above for now.
		} else if phase == p.front_detection {
			self.fronts.detect_fronts(
				&self.army_world,
				&self.world.geo.adjacency,
				&|loc| self.world.geo.locations.get(loc).and_then(|l| l.owner),
			);
		} else if phase == p.supply_propagation {
			// Propagate supply for each polity.
			let polity_ids: Vec<PolityId> = self.governance.polities.keys().collect();
			let gid = self.grain_id;
			for polity_id in polity_ids {
				let owned = self.world.geo.locations_owned_by(polity_id);
				let controlled: HashSet<LocationId> = owned.iter().copied().collect();
				let grain_sources: Vec<(LocationId, f32)> = owned.iter()
					.filter_map(|&loc| {
						self.base_production.get(&loc).and_then(|goods| {
							for &(g, amount) in goods {
								if g == gid {
									return Some((loc, amount));
								}
							}
							None
						})
					})
					.collect();
				self.supply.monthly_propagate(
					&grain_sources,
					&controlled,
					&self.world.geo.adjacency,
					&|loc| {
						self.world.geo.locations.get(loc)
							.map(|l| match l.terrain {
								Terrain::Plains => "Plains",
								Terrain::Hills => "Hills",
								Terrain::Mountains => "Mountains",
								Terrain::Forest => "Forest",
								Terrain::Desert => "Desert",
								Terrain::Marsh => "Marsh",
								Terrain::Jungle => "Jungle",
								Terrain::Arctic => "Arctic",
								Terrain::Coast => "Coast",
								Terrain::Ocean => "Ocean",
							})
							.unwrap_or("Plains")
					},
				);
			}
		} else if phase == p.event_evaluation {
			let ctx = GameEventContext {
				date: &self.date,
				pops: &self.pops,
				authority: &self.authority,
				governance: &self.governance,
				disease_engine: &self.disease_engine,
				idea_engine: &self.idea_engine,
			};
			let triggered = self.events.evaluate(&ctx);
			for (event_id, effects) in triggered {
				let name = self.events.definitions.get(event_id)
					.map(|d| d.name.as_str())
					.unwrap_or("?");
				info!("");
				info!("══ EVENT: {} ══", name);
				for effect in &effects {
					self.apply_effect(effect);
				}
				info!("");
			}
		} else if phase == p.religion_spread {
			// Simple religion spread: minority pops at a location slowly convert
			// to the majority religion. Conversion chance ∝ priest ratio.
			let locs: Vec<LocationId> = self.pops.by_location.keys().copied().collect();
			for loc in locs {
				let pop_indices: Vec<(u32, u32, imperium_core::ReligionId)> = self.pops.pops_at(loc)
					.iter()
					.map(|&imperium_pop::PopIdx(i)| (i, self.pops.size[i as usize], self.pops.religion[i as usize]))
					.collect();

				if pop_indices.len() < 2 { continue; }

				// Find dominant religion by total pop.
				let mut religion_pop: HashMap<imperium_core::ReligionId, u32> = HashMap::new();
				for &(_, size, rel) in &pop_indices {
					*religion_pop.entry(rel).or_insert(0) += size;
				}
				let dominant = religion_pop.iter()
					.max_by_key(|(_, size)| **size)
					.map(|(rel, _)| *rel);

				if let Some(dom_rel) = dominant {
					// Priest ratio boosts conversion.
					let priest_pop: f32 = self.pops.pops_at(loc).iter()
						.filter(|&&imperium_pop::PopIdx(i)| self.pops.job[i as usize] == JobType::Priest)
						.map(|&imperium_pop::PopIdx(i)| self.pops.size[i as usize] as f32)
						.sum();
					let total_pop: f32 = pop_indices.iter().map(|(_, s, _)| *s as f32).sum();
					let priest_ratio = priest_pop / total_pop.max(1.0);
					let conversion_chance = 0.001 + priest_ratio * 0.01; // very slow

					for &(i, _, rel) in &pop_indices {
						if rel != dom_rel {
							// Small chance to convert.
							let roll: f32 = ((i as f32 * 0.7 + self.date.day() as f32 * 0.3) % 1.0).abs();
							if roll < conversion_chance {
								self.pops.religion[i as usize] = dom_rel;
							}
						}
					}
				}
			}
		} else if phase == p.character_aging {
			self.characters.monthly_age();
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
			// Propagate secular authority from each polity's capital.
			for (polity_id, polity) in &self.governance.polities {
				if let Some(capital) = polity.capital {
					let owned = self.world.geo.locations_owned_by(polity_id);
					let gov_kind = polity.government;
					self.authority.monthly_propagate(
						AuthorityType::Secular,
						capital,
						&owned,
						&self.world.geo.adjacency,
						&|_from, _to| {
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

	fn apply_effect(&mut self, effect: &Effect) {
		match effect {
			Effect::LogMessage(msg) => info!("  {}", msg),
			Effect::Custom(name) => self.apply_custom_effect(name),
			Effect::Sequence(effects) => {
				for e in effects {
					self.apply_effect(e);
				}
			}
			Effect::ChangeMilitancy { location, delta } => {
				let indices: Vec<u32> = self.pops.pops_at(*location).iter().map(|p| p.0).collect();
				for i in indices {
					self.pops.militancy[i as usize] = (self.pops.militancy[i as usize] + delta).clamp(0.0, 1.0);
				}
			}
			Effect::AddPolityModifier { polity, modifier } => {
				if let Some(state) = self.polity_states.get_mut(polity) {
					state.modifiers.push(modifier.clone());
				}
			}
			_ => {
				info!("  [unhandled effect]");
			}
		}
	}

	fn apply_custom_effect(&mut self, name: &str) {
		match name {
			"an_lushan_rebellion" => {
				let hebei_office = self
					.governance
					.titles
					.iter()
					.find(|(_, o)| o.name == "Jiedushi of Hebei")
					.map(|(id, _)| id);

				if let Some(hebei_id) = hebei_office {
					let old_polity = self.governance.titles[hebei_id].polity;

					let (yan_id, yan_emperor) = self.governance.create_polity(
						"Great Yan",
						"YAN",
						"Emperor of Yan",
						GovernanceKind::MilitaryGovernor,
						SuccessionKind::Conquest,
						self.governance.titles[hebei_id].holder,
					);

					let sub_offices: Vec<_> = self.governance.titles[hebei_id].vassals.clone();
					for sub in sub_offices {
						self.governance.transfer_vassalage(sub, yan_emperor);
					}

					let tang_sovereign = self.governance.polities[old_polity].sovereign_title;
					if let Some(tang) = self.governance.titles.get_mut(tang_sovereign) {
						tang.vassals.retain(|&v| v != hebei_id);
					}

					let hebei_circuit = self
						.governance
						.titles
						.get(hebei_id)
						.map(|o| o.jurisdiction.clone())
						.unwrap_or_default();

					if let Some(tang_admin) = self.world.admin.get(old_polity) {
						let mut locs_to_transfer = Vec::new();
						for &node_id in &hebei_circuit {
							collect_locations(tang_admin, node_id, &mut locs_to_transfer);
						}
						for &loc in &locs_to_transfer {
							self.world.geo.transfer_ownership(loc, yan_id);
						}
						info!("  {} locations transferred to Great Yan", locs_to_transfer.len());
					}

					self.governance.titles.remove(hebei_id);

					// Spawn rebel army.
					if let Some(&loc) = self.world.geo.locations_owned_by(yan_id).first() {
						self.army_world.create_army("Rebel Army (叛军)", yan_id, loc, 10000, 1000);
						info!("  Rebel army (11000) raised!");
					}

					self.polity_states.insert(
						yan_id,
						PolityState {
							modifiers: vec![TimedModifier::permanent(
								"Mandate Usurper",
								Modifier::new()
									.with(ModifierKind::Morale, ModifierOp::Multiplicative, 1.20),
							)],
						},
					);
				}
			}
			"seed_black_death" => {
				let marseille = self
					.world
					.geo
					.locations
					.iter()
					.find(|(_, loc)| loc.terrain == Terrain::Coast && loc.position.0 > 5.0 && loc.position.1 > 43.0)
					.map(|(id, _)| id);

				if let Some(loc) = marseille {
					// Find first registered disease.
					if let Some((&did, _)) = self.disease_engine.diseases.iter().next() {
						self.disease_engine.seed_outbreak(loc, did, 0.02);
						info!("  2% of population initially infected");
					}
				}
			}
			_ => {
				info!("  [unknown custom effect: {}]", name);
			}
		}
	}

	fn log_yearly_summary(&self) {
		info!("═══ Year {} Summary ═══", self.date.year());
		for (polity_id, polity) in &self.governance.polities {
			let locs = self.world.geo.locations_owned_by(polity_id);
			let loc_count = locs.len();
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
				"  {} [{}]: {} locs, {} pop, {:.1} tax/mo, {} titles ({:?})",
				polity.name,
				polity.tag,
				loc_count,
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

		// Military stats.
		for (polity_id, polity) in &self.governance.polities {
			let armies = self.army_world.armies_of(polity_id);
			if !armies.is_empty() {
				let total = self.army_world.total_strength_of(polity_id);
				info!("  {} military: {} armies, {} troops", polity.tag, armies.len(), total);
			}
		}
		// Front stats.
		for front in &self.fronts.fronts {
			let a_name = self.governance.polities.get(front.side_a).map(|p| p.tag.as_str()).unwrap_or("?");
			let b_name = self.governance.polities.get(front.side_b).map(|p| p.tag.as_str()).unwrap_or("?");
			info!("  Front: {} vs {} ({} segments)", a_name, b_name, front.segments.len());
		}

		// Authority stats (secular).
		for (polity_id, polity) in &self.governance.polities {
			if polity.capital.is_some() {
				let locs = self.world.geo.locations_owned_by(polity_id);
				let min_auth = locs.iter()
					.map(|&l| self.authority.get(l, AuthorityType::Secular))
					.fold(1.0f32, f32::min);
				let avg_auth: f32 = if locs.is_empty() { 0.0 } else {
					locs.iter().map(|&l| self.authority.get(l, AuthorityType::Secular)).sum::<f32>() / locs.len() as f32
				};
				if avg_auth > 0.01 {
					info!(
						"  {} secular authority: avg={:.0}%, min={:.0}%",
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
		(Terrain::Plains, (2.3, 48.9)),   // Paris
		(Terrain::Plains, (1.9, 47.9)),   // Orléans
		(Terrain::Plains, (1.1, 49.4)),   // Rouen
		(Terrain::Coast, (-0.4, 49.2)),   // Caen
		(Terrain::Hills, (4.8, 45.8)),    // Lyon
		(Terrain::Coast, (5.4, 43.3)),    // Marseille
		(Terrain::Plains, (4.8, 43.9)),   // Avignon
	]
	.into_iter()
	.map(|(terrain, pos)| {
		world.geo.create_location(
			Location::new(terrain, pos)
				.with_owner(france_id),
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
		(Terrain::Plains, (108.9, 34.3)),  // Chang'an
		(Terrain::Plains, (116.4, 39.9)),  // Youzhou (Beijing)
		(Terrain::Plains, (114.5, 38.0)),  // Hebei province
		(Terrain::Plains, (113.3, 34.8)),  // Luoyang
		(Terrain::Hills, (104.1, 30.6)),   // Chengdu
	]
	.into_iter()
	.map(|(terrain, pos)| {
		world.geo.create_location(
			Location::new(terrain, pos)
				.with_owner(tang_id),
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

	// Initialize military.
	let mut army_world = ArmyWorld::new();
	let supply = SupplySystem::new();
	let fronts = FrontSystem::new();

	// Tang Imperial Guard at Chang'an.
	let tang_army = army_world.create_army(
		"Imperial Guard (禁军)", tang_id, tang_locs[0], 8000, 2000,
	);
	// France standing army at Paris.
	let _fra_army = army_world.create_army(
		"Armée Royale", france_id, fra_locs[0], 5000, 1000,
	);

	// Initialize character system.
	let mut characters = CharacterWorld::new();
	let capetian = characters.create_dynasty("Capetian");
	let li_dynasty = characters.create_dynasty("Li (唐)");

	let king_of_france = characters.spawn("Philippe I", fra_locs[0], french, catholic);
	characters.characters.get_mut(king_of_france).unwrap().dynasty = Some(capetian);
	characters.characters.get_mut(king_of_france).unwrap().diplomacy = 12.0;
	characters.characters.get_mut(king_of_france).unwrap().stewardship = 10.0;

	let emperor_of_tang = characters.spawn("李隆基 (Xuanzong)", tang_locs[0], han, buddhist);
	characters.characters.get_mut(emperor_of_tang).unwrap().dynasty = Some(li_dynasty);
	characters.characters.get_mut(emperor_of_tang).unwrap().stewardship = 14.0;
	characters.characters.get_mut(emperor_of_tang).unwrap().learning = 11.0;

	// Wire characters to titles.
	gov.titles.get_mut(fra_king).unwrap().holder = Some(king_of_france);
	characters.assign_title(king_of_france, fra_king);
	gov.titles.get_mut(tang_emperor).unwrap().holder = Some(emperor_of_tang);
	characters.assign_title(emperor_of_tang, tang_emperor);

	// Initialize religion system.
	let mut religions = ReligionWorld::new();
	let christianity_group = religions.create_group("Christianity");
	let buddhism_group = religions.create_group("Buddhism");

	let catholic_rel = religions.create_religion(
		"Catholic",
		christianity_group,
		Doctrine::new()
			.with_tag("trinitarian", true)
			.with_tag("papal_supremacy", true)
			.with_tag("clerical_celibacy", true)
			.with_param("orthodoxy", 0.7)
			.with_param("tolerance", 0.3),
	);

	let _buddhist_rel = religions.create_religion(
		"Buddhism",
		buddhism_group,
		Doctrine::new()
			.with_tag("monasticism", true)
			.with_tag("reincarnation", true)
			.with_param("orthodoxy", 0.5)
			.with_param("tolerance", 0.8),
	);

	// Initialize event engine with demo events.
	let mut events = EventEngine::new();

	// Register An Lushan rebellion as a data-driven event.
	events.register(EventDef {
		name: "An Lushan Rebellion".into(),
		description: "The Jiedushi of Hebei declares independence!".into(),
		conditions: vec![
			Condition::DateAfter(GameDate::new(755, 4, 1)),
		],
		effects: vec![
			Effect::LogMessage("The Jiedushi of Hebei declares independence!".into()),
			Effect::LogMessage("Great Yan dynasty established!".into()),
			// Actual polity creation still handled by custom effect in game loop.
			Effect::Custom("an_lushan_rebellion".into()),
		],
		once: true,
		cooldown_days: 0,
		priority: 100,
	});

	// Register Black Death event.
	events.register(EventDef {
		name: "Black Death arrives at Marseille".into(),
		description: "The plague arrives via trade routes.".into(),
		conditions: vec![
			Condition::DateAfter(GameDate::new(755, 7, 1)),
		],
		effects: vec![
			Effect::LogMessage("The Black Death arrives at Marseille via trade routes!".into()),
			Effect::Custom("seed_black_death".into()),
		],
		once: true,
		cooldown_days: 0,
		priority: 90,
	});

	// Register a potential emergent rebellion event.
	// This fires for ANY location with high militancy + low authority.
	events.register(EventDef {
		name: "Provincial Rebellion".into(),
		description: "A province with high unrest and low central authority revolts.".into(),
		conditions: vec![
			Condition::DateAfter(GameDate::new(756, 1, 1)),
			// Custom condition checked by game layer.
			Condition::Custom("any_province_rebellious".into()),
		],
		effects: vec![
			Effect::LogMessage("A provincial rebellion breaks out!".into()),
			Effect::Custom("provincial_rebellion".into()),
		],
		once: false,
		cooldown_days: 365,
		priority: 50,
	});

	// Initialize disease engine with Black Death definition.
	let mut disease_engine = DiseaseEngine::new();
	{
		let mut disease_ids: slotmap::SlotMap<imperium_core::DiseaseId, ()> = slotmap::SlotMap::with_key();
		let plague_id = disease_ids.insert(());
		disease_engine.register_disease(Disease {
			id: plague_id,
			name: "Black Death".into(),
			transmission_rate: 0.15,
			recovery_rate: 0.04,
			mortality_rate: 0.01,
			immunity_duration_months: 36,
			severity: 0.6,
		});
	}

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
		grain_id: std_goods.grain,
		recipe_mastery,
		idea_engine,
		disease_engine,
		authority,
		army_world,
		supply,
		fronts,
		characters,
		events,
		religions,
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

	for _day in 0..cli.days {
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
				"{}{} [{}]: ({} locations, {} pop)",
				indent, node.name, tier_name, locs.len(), node.cached.total_pop,
			);
		}
		imperium_map::AdminChildren::Nodes(kids) => {
			info!(
				"{}{} [{}]: ({} sub-units, {} pop)",
				indent, node.name, tier_name, kids.len(), node.cached.total_pop,
			);
			for &kid in kids {
				print_admin_tree(admin, kid, depth + 1);
			}
		}
	}
}
