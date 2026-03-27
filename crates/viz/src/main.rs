use std::collections::HashMap;

use eframe::egui;
use imperium_core::{
	GameDate, GoodId, GovernanceKind, GovernanceWorld, HeredityLaw, LocationId,
	PolityId, SuccessionKind, TimedModifier,
};
use imperium_core::network::{ChannelContext, OverlayNet};
use imperium_economy::{
	Building, BuildingRequirement, BuildingWorld, CraftsmanshipWorld, EconomyWorld, GoodRegistry,
	InputGroup, MerchantChannel, MerchantTraits, Recipe, RecipeRegistry, StandardGoods, TradeWorld,
	compute_merchant_decisions,
};
use imperium_culture::{CultureEngine, CultureVector, vector::culture_registry};
use imperium_core::authority::AuthoritySystem;
use imperium_disease::DiseaseEngine;
use imperium_economy::RecipeMasteryMap;
use imperium_ideas::IdeaEngine;
use imperium_map::{AdminTier, Location, Terrain, World};
use imperium_pop::{JobType, PopStorage};

// ═══════════════════════════════════════════════════
// Game State (shared with CLI)
// ═══════════════════════════════════════════════════

struct PolityState {
	modifiers: Vec<TimedModifier>,
}

struct GameState {
	date: GameDate,
	world: World,
	governance: GovernanceWorld,
	pops: PopStorage,
	economy: EconomyWorld,
	trade: TradeWorld,
	cultures: CultureEngine,
	good_registry: GoodRegistry,
	recipe_registry: RecipeRegistry,
	buildings: BuildingWorld,
	craftsmanship: CraftsmanshipWorld,
	base_production: HashMap<LocationId, Vec<(GoodId, f32)>>,
	location_recipes: HashMap<LocationId, Vec<imperium_core::RecipeId>>,
	pop_demand_goods: Vec<GoodId>,
	merchant_net: OverlayNet,
	transport_costs: HashMap<(LocationId, LocationId), f32>,
	transit_times: HashMap<(LocationId, LocationId), u8>,
	polity_states: HashMap<PolityId, PolityState>,
	recipe_mastery: RecipeMasteryMap,
	idea_engine: IdeaEngine,
	disease_engine: DiseaseEngine,
	authority: AuthoritySystem,
}

struct GameChannelContext<'a> {
	pops: &'a PopStorage,
}

impl ChannelContext for GameChannelContext<'_> {
	fn agent_count(&self, loc: LocationId, job: &str) -> f32 {
		let job_type = match job {
			"merchant" => JobType::Merchant,
			"artisan" => JobType::Artisan,
			_ => return 0.0,
		};
		self.pops
			.pops_at(loc)
			.iter()
			.filter(|&&imperium_pop::PopIdx(i)| self.pops.job[i as usize] == job_type)
			.map(|&imperium_pop::PopIdx(i)| self.pops.size[i as usize] as f32)
			.sum()
	}
	fn cultural_distance(&self, _a: LocationId, _b: LocationId) -> f32 { 0.2 }
	fn infrastructure(&self, _from: LocationId, _to: LocationId) -> f32 { 0.5 }
	fn safety(&self, _from: LocationId, _to: LocationId) -> f32 { 1.0 }
}

impl GameState {
	fn tick(&mut self) {
		// Production
		self.economy.daily_production(&self.pops, &self.base_production, &self.pop_demand_goods);

		let locs_with_recipes: Vec<_> = self.location_recipes.keys().copied().collect();
		for loc in locs_with_recipes {
			let recipes = self.location_recipes[&loc].clone();
			self.economy.daily_recipe_production(
				loc, &self.recipe_registry, &recipes, &self.buildings,
				&mut self.craftsmanship, &self.pops,
			);
		}

		// Trade
		self.trade.transit.daily_advance(&mut self.economy);
		{
			let mut rng = rand::rng();
			self.trade.intel.daily_observe_neighbors(&self.world.geo.adjacency, &self.economy, &mut rng);
			self.trade.intel.daily_age_rumors();

			let good_cats: HashMap<GoodId, imperium_economy::GoodCategory> = self.good_registry.goods.iter().map(|(id, g)| (id, g.category)).collect();
			let mt: HashMap<LocationId, MerchantTraits> = HashMap::new();
			let decisions = compute_merchant_decisions(
				&self.trade.intel, &self.economy, &self.pops,
				&self.world.geo.adjacency, &good_cats, &mt,
				&self.transport_costs, &mut rng,
			);
			if !decisions.is_empty() {
				self.trade.transit.dispatch(&decisions, &self.transit_times, &HashMap::new(), &mut self.economy);
			}
		}

		let base_prices: HashMap<GoodId, f32> = self.good_registry.goods.iter().map(|(id, g)| (id, g.base_price)).collect();
		self.economy.daily_price_update(&base_prices, 0.1);
		self.economy.update_pop_income(&mut self.pops);
		self.economy.update_pop_needs(&mut self.pops);

		if self.date.is_month_tick() {
			self.economy.monthly_collect_taxes(&self.pops);
			self.pops.monthly_growth(0.002);
			self.pops.monthly_update_militancy();
			self.craftsmanship.monthly_decay_all(|loc| {
				self.pops.pops_at(loc).iter()
					.filter(|&&imperium_pop::PopIdx(i)| self.pops.job[i as usize] == JobType::Artisan)
					.map(|&imperium_pop::PopIdx(i)| self.pops.size[i as usize]).sum()
			});
			// Culture spread + drift.
			{
				let mut rng = rand::rng();
				let geo = &self.world.geo;
				self.cultures.monthly_spread(
					&self.pops,
					&geo.adjacency,
					&|loc| {
						let terrain = geo.locations.get(loc).map(|l| l.terrain);
						let is_coastal = terrain == Some(imperium_map::Terrain::Coast);
						let trade_vol = self.economy.local.get(&loc).map(|e| e.tax_revenue).unwrap_or(0.0);
						let total_pop = self.pops.population_at(loc) as f32;
						let artisan_pop: f32 = self.pops.pops_at(loc).iter()
							.filter(|p| self.pops.job[p.0 as usize] == JobType::Artisan)
							.map(|p| self.pops.size[p.0 as usize] as f32)
							.sum();
						let is_farming = terrain == Some(imperium_map::Terrain::Plains);
						(is_coastal, trade_vol, artisan_pop / total_pop.max(1.0), 0.0, 0.0, is_farming)
					},
					&mut rng,
				);
				let _conversions = self.cultures.apply_drifts(&mut self.pops);
			}

			let ctx = GameChannelContext { pops: &self.pops };
			self.merchant_net.rebuild(&MerchantChannel, &self.world.geo.adjacency, &ctx);
			for state in self.polity_states.values_mut() {
				state.modifiers.retain(|m: &TimedModifier| !m.is_expired(&self.date));
			}
			self.world.recalculate_caches();
		}

		self.date.advance_day();
	}
}

// ═══════════════════════════════════════════════════
// Demo builder (same as CLI)
// ═══════════════════════════════════════════════════

fn build_demo() -> GameState {
	let mut world = World::new();
	let mut gov = GovernanceWorld::new();
	let mut pops = PopStorage::new();
	let mut good_reg = GoodRegistry::new();
	let std_goods = StandardGoods::register(&mut good_reg);
	let mut base_production: HashMap<LocationId, Vec<(GoodId, f32)>> = HashMap::new();
	// Pops need grain (food), cloth (clothing), tools (work), wine (luxury).
	// This creates demand everywhere, but not all locations produce all goods.
	let pop_demand_goods = vec![std_goods.grain, std_goods.cloth, std_goods.tools, std_goods.wine];
	let polity_states = HashMap::new();
	let mut recipe_reg = RecipeRegistry::new();
	let mut building_world = BuildingWorld::new();
	let craftsmanship = CraftsmanshipWorld::new();
	let mut location_recipes: HashMap<LocationId, Vec<imperium_core::RecipeId>> = HashMap::new();

	let recipe_wine = recipe_reg.register(Recipe {
		name: "Brew Wine".into(),
		input_groups: vec![InputGroup::single(std_goods.grain, 3.0)],
		outputs: vec![(std_goods.wine, 1.0)],
		required_job: JobType::Artisan,
		building_req: BuildingRequirement::Enhancing("brewery".into(), 0.2, 1.0),
		labor_per_unit: 4.0,
	});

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

	let culture_reg = culture_registry();
	let mut culture_engine = CultureEngine::new(&culture_reg);
	let western = culture_engine.create_group("Western European");
	let eastern = culture_engine.create_group("East Asian");

	// French sub-cultures — similar but not identical.
	let mut ile_de_france_v = CultureVector::medieval_default(&culture_reg);
	ile_de_france_v.set("mercantilism", 0.6).set("literacy", 0.6).set("openness", 0.5).set("urbanization", 0.6);
	let ile_de_france = culture_engine.create_culture("Francien", western, ile_de_france_v);

	let mut norman_v = CultureVector::medieval_default(&culture_reg);
	norman_v.set("maritime", 0.7).set("militarism", 0.6).set("openness", 0.6).set("mercantilism", 0.5);
	let norman = culture_engine.create_culture("Norman", western, norman_v);

	let mut occitan_v = CultureVector::medieval_default(&culture_reg);
	occitan_v.set("mercantilism", 0.5).set("openness", 0.6).set("maritime", 0.4).set("literacy", 0.5);
	let occitan = culture_engine.create_culture("Occitan", western, occitan_v);

	// Chinese sub-cultures — significant regional differences.
	let mut guanzhong_v = CultureVector::medieval_default(&culture_reg);
	guanzhong_v.set("hierarchy", 0.9).set("literacy", 0.8).set("urbanization", 0.8)
		.set("agrarian_pastoral", 0.2).set("openness", 0.4).set("mercantilism", 0.3);
	let guanzhong = culture_engine.create_culture("关中", eastern, guanzhong_v);

	let mut hebei_v = CultureVector::medieval_default(&culture_reg);
	hebei_v.set("hierarchy", 0.7).set("militarism", 0.7).set("literacy", 0.5)
		.set("agrarian_pastoral", 0.3).set("openness", 0.3);
	let hebei_culture = culture_engine.create_culture("河北", eastern, hebei_v);

	let mut shu_v = CultureVector::medieval_default(&culture_reg);
	shu_v.set("hierarchy", 0.6).set("literacy", 0.6).set("agrarian_pastoral", 0.4)
		.set("openness", 0.5).set("mercantilism", 0.4);
	let shu = culture_engine.create_culture("蜀地", eastern, shu_v);

	let mut religions: slotmap::SlotMap<imperium_core::ReligionId, ()> = slotmap::SlotMap::with_key();
	let catholic = religions.insert(());
	let buddhist = religions.insert(());
	let mut culture_rng = rand::rng();

	// France
	let (france_id, _) = gov.create_polity("France", "FRA", "King of France",
		GovernanceKind::Feudal, SuccessionKind::Hereditary { law: HeredityLaw::Primogeniture }, None);

	// French locations — well spread out
	let fra_locs: Vec<_> = [
		(Terrain::Plains, (150.0, 120.0)),   // Paris
		(Terrain::Plains, (120.0, 220.0)),   // Orléans
		(Terrain::Plains, (60.0, 100.0)),    // Rouen
		(Terrain::Coast, (10.0, 80.0)),      // Caen
		(Terrain::Hills, (250.0, 330.0)),    // Lyon
		(Terrain::Coast, (280.0, 440.0)),    // Marseille
		(Terrain::Plains, (210.0, 420.0)),   // Avignon
	].into_iter().map(|(terrain, pos)| {
		world.geo.create_location(Location::new(terrain, pos).with_owner(france_id))
	}).collect();

	// Adjacencies
	world.geo.add_adjacency(fra_locs[0], fra_locs[1]);
	world.geo.add_adjacency(fra_locs[0], fra_locs[2]);
	world.geo.add_adjacency(fra_locs[2], fra_locs[3]);
	world.geo.add_adjacency(fra_locs[4], fra_locs[5]);
	world.geo.add_adjacency(fra_locs[5], fra_locs[6]);
	world.geo.add_adjacency(fra_locs[1], fra_locs[4]);

	// Pops + buildings — each location has its own sub-culture
	for (i, &loc) in fra_locs.iter().enumerate() {
		let local_culture = match i {
			0 | 1 => ile_de_france,
			2 | 3 => norman,
			_ => occitan,
		};
		// Each pop gets its own unique vector near the prototype.
		culture_engine.init_pop(local_culture, &mut culture_rng);
		pops.add(loc, local_culture, catholic, JobType::Farmer, 8000);
		culture_engine.init_pop(local_culture, &mut culture_rng);
		pops.add(loc, local_culture, catholic, JobType::Artisan, 2000);
		culture_engine.init_pop(local_culture, &mut culture_rng);
		pops.add(loc, local_culture, catholic, JobType::Merchant, 1500);
		match i {
			0 => { // Paris: iron + smithy (tools), less grain
				base_production.insert(loc, vec![
					(std_goods.grain, 4.0), (std_goods.iron, 5.0), (std_goods.wood, 3.0),
				]);
				building_world.add_building(loc, Building::new("smithy", 2, 300));
				location_recipes.entry(loc).or_default().push(recipe_tools);
			}
			1 => { // Orléans: grain breadbasket
				base_production.insert(loc, vec![
					(std_goods.grain, 15.0), (std_goods.wood, 2.0),
				]);
				location_recipes.entry(loc).or_default().push(recipe_wine);
			}
			2 | 3 => { // Rouen/Caen: wool + wood (coastal trade)
				base_production.insert(loc, vec![
					(std_goods.grain, 5.0), (std_goods.wool, 8.0), (std_goods.wood, 5.0),
				]);
			}
			4 => { // Lyon: textile hub
				base_production.insert(loc, vec![
					(std_goods.grain, 5.0), (std_goods.wool, 6.0),
				]);
				building_world.add_building(loc, Building::new("textile_mill", 3, 600));
				location_recipes.entry(loc).or_default().push(recipe_cloth);
			}
			5 => { // Marseille: port, salt + trade
				base_production.insert(loc, vec![
					(std_goods.grain, 4.0), (std_goods.salt, 8.0), (std_goods.wool, 2.0),
				]);
				building_world.add_building(loc, Building::new("textile_mill", 1, 200));
				location_recipes.entry(loc).or_default().push(recipe_cloth);
			}
			_ => { // Avignon: wine country
				base_production.insert(loc, vec![
					(std_goods.grain, 10.0), (std_goods.wood, 1.0),
				]);
				building_world.add_building(loc, Building::new("brewery", 2, 300));
				location_recipes.entry(loc).or_default().push(recipe_wine);
			}
		}
	}

	// Tang Dynasty
	let (tang_id, _) = gov.create_polity("Tang Dynasty", "TNG", "Emperor of Tang",
		GovernanceKind::Bureaucratic, SuccessionKind::Hereditary { law: HeredityLaw::Primogeniture }, None);

	let tang_locs: Vec<_> = [
		(Terrain::Plains, (550.0, 150.0)),   // Chang'an
		(Terrain::Plains, (720.0, 80.0)),    // Youzhou
		(Terrain::Plains, (680.0, 180.0)),   // Hebei
		(Terrain::Plains, (620.0, 260.0)),   // Luoyang
		(Terrain::Hills, (480.0, 330.0)),    // Chengdu
	].into_iter().map(|(terrain, pos)| {
		world.geo.create_location(Location::new(terrain, pos).with_owner(tang_id))
	}).collect();

	world.geo.add_adjacency(tang_locs[0], tang_locs[3]);
	world.geo.add_adjacency(tang_locs[1], tang_locs[2]);
	world.geo.add_adjacency(tang_locs[2], tang_locs[3]);
	world.geo.add_adjacency(tang_locs[0], tang_locs[4]);

	for (i, &loc) in tang_locs.iter().enumerate() {
		let local_culture = match i {
			0 | 3 => guanzhong,
			1 | 2 => hebei_culture,
			_ => shu,
		};
		culture_engine.init_pop(local_culture, &mut culture_rng);
		pops.add(loc, local_culture, buddhist, JobType::Farmer, 15000);
		culture_engine.init_pop(local_culture, &mut culture_rng);
		pops.add(loc, local_culture, buddhist, JobType::Artisan, 4000);
		culture_engine.init_pop(local_culture, &mut culture_rng);
		pops.add(loc, local_culture, buddhist, JobType::Merchant, 3000);
		match i {
			0 => { // Chang'an: silk/textile capital — NO iron, NO grain surplus → needs imports
				base_production.insert(loc, vec![
					(std_goods.grain, 3.0), (std_goods.wool, 12.0),
				]);
				building_world.add_building(loc, Building::new("textile_mill", 3, 800));
				location_recipes.entry(loc).or_default().push(recipe_cloth);
			}
			1 => { // Youzhou: iron forge — NO wool, little grain → needs grain imports
				base_production.insert(loc, vec![
					(std_goods.grain, 4.0), (std_goods.iron, 12.0), (std_goods.wood, 8.0),
				]);
				building_world.add_building(loc, Building::new("smithy", 3, 500));
				location_recipes.entry(loc).or_default().push(recipe_tools);
			}
			2 => { // Hebei: grain breadbasket — NO industry, exports grain
				base_production.insert(loc, vec![
					(std_goods.grain, 20.0), (std_goods.wood, 2.0),
				]);
			}
			3 => { // Luoyang: trade crossroads — moderate everything
				base_production.insert(loc, vec![
					(std_goods.grain, 6.0), (std_goods.iron, 2.0), (std_goods.wool, 2.0), (std_goods.wood, 2.0),
				]);
				building_world.add_building(loc, Building::new("smithy", 1, 200));
				location_recipes.entry(loc).or_default().push(recipe_tools);
			}
			_ => { // Chengdu: wine country — lots of grain, NO wool/iron → needs cloth+tools imports
				base_production.insert(loc, vec![
					(std_goods.grain, 18.0), (std_goods.wood, 3.0),
				]);
				building_world.add_building(loc, Building::new("brewery", 3, 500));
				location_recipes.entry(loc).or_default().push(recipe_wine);
			}
		}
	}

	world.register_admin_system(france_id, vec![AdminTier { name: "Commune".into(), level: 0 }]);
	world.register_admin_system(tang_id, vec![AdminTier { name: "县".into(), level: 0 }]);
	world.recalculate_caches();

	let mut transport_costs = HashMap::new();
	let mut transit_times = HashMap::new();
	for (&loc, neighbors) in &world.geo.adjacency {
		for &n in neighbors {
			transport_costs.insert((loc, n), 0.3);
			// Longer transit = trade edges visible longer
			transit_times.insert((loc, n), 3);
		}
	}

	let merchant_net = {
		let ctx = GameChannelContext { pops: &pops };
		let mut net = OverlayNet::new();
		net.rebuild(&MerchantChannel, &world.geo.adjacency, &ctx);
		net
	};

	// Initialize recipe mastery — locations start with mastery for their known recipes.
	let mut recipe_mastery = RecipeMasteryMap::new();
	for (&loc, recipes) in &location_recipes {
		for &recipe in recipes {
			recipe_mastery.set(loc, recipe, 0.7);
		}
	}

	// Initialize idea engine (empty for now — viz doesn't run idea spread yet).
	let idea_engine = IdeaEngine::new(0);

	// Initialize disease engine (empty).
	let disease_engine = DiseaseEngine::new();

	GameState {
		date: GameDate::new(755, 1, 1), world, governance: gov, pops,
		economy: EconomyWorld::new(), trade: TradeWorld::new(), cultures: culture_engine,
		good_registry: good_reg, recipe_registry: recipe_reg,
		buildings: building_world, craftsmanship, base_production,
		location_recipes, pop_demand_goods, merchant_net,
		transport_costs, transit_times, polity_states,
		recipe_mastery, idea_engine, disease_engine,
		authority: AuthoritySystem::new(),
	}
}

// ═══════════════════════════════════════════════════
// Visualization App
// ═══════════════════════════════════════════════════

/// Overlay layers — multiple can be active at once.
#[derive(Clone)]
struct LayerState {
	ownership: bool,
	trade_flow: bool,
	culture: bool,
	mastery: bool,
	population: bool,
	disease: bool,
	ideas: bool,
	recipe_mastery: bool,
}

impl Default for LayerState {
	fn default() -> Self {
		Self {
			ownership: true,
			trade_flow: true,
			culture: false,
			mastery: false,
			population: true,
			disease: false,
			ideas: false,
			recipe_mastery: false,
		}
	}
}

struct ImperiumApp {
	state: GameState,
	paused: bool,
	speed: u32,
	selected: Option<LocationId>,
	layers: LayerState,
	fonts_loaded: bool,
	polity_colors: HashMap<PolityId, egui::Color32>,
	location_names: HashMap<LocationId, String>,
}

impl ImperiumApp {
	fn new(state: GameState) -> Self {
		let mut polity_colors = HashMap::new();
		let colors = [
			egui::Color32::from_rgb(100, 160, 220),  // Bright blue (France)
			egui::Color32::from_rgb(230, 100, 80),   // Bright red (Tang)
			egui::Color32::from_rgb(100, 210, 100),  // Green
			egui::Color32::from_rgb(230, 200, 70),   // Gold
		];
		for (i, (id, _)) in state.governance.polities.iter().enumerate() {
			polity_colors.insert(id, colors[i % colors.len()]);
		}

		// Build location names
		let names = [
			"Paris", "Orléans", "Rouen", "Caen", "Lyon", "Marseille", "Avignon",
			"长安", "幽州", "邢台", "洛阳", "成都",
		];
		let mut location_names = HashMap::new();
		for (i, (id, _)) in state.world.geo.locations.iter().enumerate() {
			if i < names.len() {
				location_names.insert(id, names[i].to_string());
			}
		}

		Self {
			state,
			paused: true,
			speed: 1,
			selected: None,
			layers: LayerState::default(),
			fonts_loaded: false,
			polity_colors,
			location_names,
		}
	}

	fn draw_map(&mut self, ui: &mut egui::Ui) {
		let (response, painter) = ui.allocate_painter(
			ui.available_size(),
			egui::Sense::click(),
		);
		let rect = response.rect;

		// Transform: game coords → screen coords
		let scale = 0.8;
		let offset = egui::vec2(rect.min.x + 20.0, rect.min.y + 20.0);

		let to_screen = |pos: (f32, f32)| -> egui::Pos2 {
			egui::pos2(pos.0 * scale + offset.x, pos.1 * scale + offset.y)
		};

		// Draw edges (adjacency) — always visible
		for (&loc, neighbors) in &self.state.world.geo.adjacency {
			if let Some(from_loc) = self.state.world.geo.locations.get(loc) {
				let from_pos = to_screen(from_loc.position);
				for &neighbor in neighbors {
					if loc < neighbor {
						if let Some(to_loc) = self.state.world.geo.locations.get(neighbor) {
							let to_pos = to_screen(to_loc.position);

							// Base edge.
							painter.line_segment(
								[from_pos, to_pos],
								egui::Stroke::new(1.0, egui::Color32::from_gray(50)),
							);

							// Trade flow (yellow).
							if self.layers.trade_flow {
								let shipment_count = self.state.trade.transit.shipments.iter()
									.filter(|s| (s.from == loc && s.to == neighbor) || (s.from == neighbor && s.to == loc))
									.count();
								if shipment_count > 0 {
									painter.line_segment(
										[from_pos, to_pos],
										egui::Stroke::new(
											2.5 + shipment_count as f32 * 1.5,
											egui::Color32::from_rgb(255, 200, 50),
										),
									);
								}
							}

							// Disease (red).
							if self.layers.disease {
								let from_inf: f32 = self.state.disease_engine.diseases.keys()
									.filter_map(|did| self.state.disease_engine.get_state(loc, *did))
									.map(|s| s.infected)
									.sum();
								let to_inf: f32 = self.state.disease_engine.diseases.keys()
									.filter_map(|did| self.state.disease_engine.get_state(neighbor, *did))
									.map(|s| s.infected)
									.sum();
								let intensity = from_inf.max(to_inf);
								if intensity > 0.01 {
									let alpha = (intensity.min(1.0) * 200.0) as u8;
									painter.line_segment(
										[from_pos, to_pos],
										egui::Stroke::new(
											2.0 + intensity * 4.0,
											egui::Color32::from_rgba_unmultiplied(255, 50, 50, alpha),
										),
									);
								}
							}

							// Authority (blue gradient).
							if self.layers.ideas {
								let from_auth = self.state.authority.get(loc, imperium_core::authority::AuthorityType::Secular);
								let to_auth = self.state.authority.get(neighbor, imperium_core::authority::AuthorityType::Secular);
								let avg = (from_auth + to_auth) * 0.5;
								if avg > 0.1 {
									let alpha = (avg * 150.0) as u8;
									painter.line_segment(
										[from_pos, to_pos],
										egui::Stroke::new(
											1.5 + avg * 2.0,
											egui::Color32::from_rgba_unmultiplied(80, 120, 255, alpha),
										),
									);
								}
							}
						}
					}
				}
			}
		}

		// Draw nodes
		let mut clicked_loc = None;
		for (loc_id, loc) in &self.state.world.geo.locations {
			let pos = to_screen(loc.position);
			let pop = self.state.pops.population_at(loc_id);
			let radius = if self.layers.population {
				10.0 + (pop as f32 / 2000.0).sqrt() * 4.0
			} else {
				14.0
			};

			// Blend node color from active layers.
			let mut r = 40.0f32;
			let mut g = 40.0f32;
			let mut b = 50.0f32;
			let mut layer_count = 0.0f32;

			if self.layers.ownership {
				let c = loc.owner
					.and_then(|o| self.polity_colors.get(&o))
					.copied()
					.unwrap_or(egui::Color32::GRAY);
				r += c.r() as f32;
				g += c.g() as f32;
				b += c.b() as f32;
				layer_count += 1.0;
			}

			if self.layers.culture {
				// Use actual location average vector for color (not prototype).
				if let Some(avg) = self.state.cultures.location_average(loc_id, &self.state.pops) {
					let hue = avg.to_hue();
					let c = hsl_to_rgb(hue, 0.8, 0.55);
					r += c.r() as f32;
					g += c.g() as f32;
					b += c.b() as f32;
					layer_count += 1.0;
				}
			}

			if self.layers.mastery {
				let max_mastery = self.state.craftsmanship.levels.iter()
					.filter(|&(&(l, _), _)| l == loc_id)
					.map(|(_, c)| c.mastery)
					.fold(0.0f32, f32::max);
				r += 255.0 * max_mastery;
				g += 200.0 * max_mastery;
				b += 50.0 * max_mastery;
				layer_count += 1.0;
			}

			if self.layers.disease {
				// Red gradient by total infection level across all diseases.
				let infected: f32 = self.state.disease_engine.diseases.keys()
					.filter_map(|&did| self.state.disease_engine.get_state(loc_id, did))
					.map(|s| s.infected)
					.sum();
				let intensity = infected.min(1.0);
				r += 255.0 * intensity;
				g += 50.0 * (1.0 - intensity);
				b += 50.0 * (1.0 - intensity);
				layer_count += 1.0;
			}

			if self.layers.ideas {
				// Color by dominant idea dimension (highest value).
				if let Some(avg) = self.state.idea_engine.location_average(loc_id, &self.state.pops) {
					let dim_count = avg.inner.dim_count();
					if dim_count > 0 {
						let mut max_idx = 0;
						let mut max_val = 0.0f32;
						for i in 0..dim_count {
							let v = avg.inner.get_by_index(i);
							if v > max_val {
								max_val = v;
								max_idx = i;
							}
						}
						// Map dimension index to hue.
						let hue = (max_idx as f32 / dim_count as f32) * 360.0;
						let c = hsl_to_rgb(hue, 0.7 * max_val, 0.5);
						r += c.r() as f32;
						g += c.g() as f32;
						b += c.b() as f32;
						layer_count += 1.0;
					}
				}
			}

			if self.layers.recipe_mastery {
				// Green gradient by average recipe mastery at location.
				let recipe_entries: Vec<f32> = self.state.recipe_mastery.mastery.iter()
					.filter(|((l, _), _)| *l == loc_id)
					.map(|(_, v)| *v)
					.collect();
				let avg_mastery = if recipe_entries.is_empty() {
					0.0
				} else {
					recipe_entries.iter().sum::<f32>() / recipe_entries.len() as f32
				};
				r += 50.0;
				g += 220.0 * avg_mastery;
				b += 80.0 * avg_mastery;
				layer_count += 1.0;
			}

			if layer_count > 0.0 {
				r /= layer_count;
				g /= layer_count;
				b /= layer_count;
			}

			let color = egui::Color32::from_rgb(
				(r.min(255.0)) as u8,
				(g.min(255.0)) as u8,
				(b.min(255.0)) as u8,
			);

			let is_selected = self.selected == Some(loc_id);
			let stroke = if is_selected {
				egui::Stroke::new(3.0, egui::Color32::WHITE)
			} else {
				egui::Stroke::new(1.0, egui::Color32::from_gray(200))
			};

			painter.circle(pos, radius, color, stroke);

			// Label
			if let Some(name) = self.location_names.get(&loc_id) {
				painter.text(
					pos + egui::vec2(0.0, radius + 8.0),
					egui::Align2::CENTER_TOP,
					name,
					egui::FontId::proportional(13.0),
					egui::Color32::WHITE,
				);
			}

			// Click detection
			if response.clicked() {
				if let Some(click_pos) = response.interact_pointer_pos() {
					if click_pos.distance(pos) < radius + 5.0 {
						clicked_loc = Some(loc_id);
					}
				}
			}
		}

		if let Some(loc) = clicked_loc {
			self.selected = Some(loc);
		}
	}

	fn draw_control_panel(&mut self, ui: &mut egui::Ui) {
		ui.heading("Imperium");
		ui.separator();

		// Date
		ui.label(format!("Date: {}", self.state.date));
		ui.separator();

		// Play/Pause
		ui.horizontal(|ui| {
			if ui.button(if self.paused { "▶ Play" } else { "⏸ Pause" }).clicked() {
				self.paused = !self.paused;
			}
			ui.label(format!("Speed: {}x", self.speed));
		});
		ui.add(egui::Slider::new(&mut self.speed, 1..=30).text("Speed"));
		ui.separator();

		// Layer toggles (multiple can be active).
		ui.label("Map Layers:");
		ui.checkbox(&mut self.layers.ownership, "Ownership");
		ui.checkbox(&mut self.layers.population, "Population (size)");
		ui.checkbox(&mut self.layers.trade_flow, "Trade Flow");
		ui.checkbox(&mut self.layers.mastery, "Craftsmanship");
		ui.checkbox(&mut self.layers.culture, "Culture");
		ui.checkbox(&mut self.layers.disease, "Disease");
		ui.checkbox(&mut self.layers.ideas, "Ideas/思潮");
		ui.checkbox(&mut self.layers.recipe_mastery, "Recipe Mastery");
		ui.separator();

		// Global stats
		ui.heading("Global");
		let total_pop: u64 = self.state.world.geo.locations.keys()
			.map(|id| self.state.pops.population_at(id))
			.sum();
		ui.label(format!("Total pop: {}", total_pop));
		ui.label(format!("Shipments: {}", self.state.trade.transit.shipment_count()));
		ui.label(format!("In transit: {:.1}", self.state.trade.transit.total_in_transit()));
		// Disease stats.
		for (did, disease) in &self.state.disease_engine.diseases {
			let outbreaks = self.state.disease_engine.active_outbreaks(*did);
			if !outbreaks.is_empty() {
				ui.colored_label(
					egui::Color32::from_rgb(255, 80, 80),
					format!("{}: {} outbreaks", disease.name, outbreaks.len()),
				);
			}
		}
		ui.separator();

		// Polities
		ui.heading("Polities");
		for (pid, polity) in &self.state.governance.polities {
			let color = self.polity_colors.get(&pid).copied().unwrap_or(egui::Color32::GRAY);
			let locs = self.state.world.geo.locations_owned_by(pid);
			let pop: u64 = locs.iter().map(|&l| self.state.pops.population_at(l)).sum();
			ui.horizontal(|ui| {
				ui.colored_label(color, format!("■ {} [{}]", polity.name, polity.tag));
			});
			ui.label(format!("  {} locs, {} pop", locs.len(), pop));
		}
	}

	fn draw_detail_panel(&self, ui: &mut egui::Ui) {
		let Some(loc_id) = self.selected else {
			ui.label("Click a location to see details");
			return;
		};

		let Some(loc) = self.state.world.geo.locations.get(loc_id) else {
			return;
		};

		let name = self.location_names.get(&loc_id).map(|s| s.as_str()).unwrap_or("Unknown");
		ui.heading(name);
		ui.separator();

		let pop = self.state.pops.population_at(loc_id);
		ui.label(format!("Population: {}", pop));
		ui.label(format!("Terrain: {:?}", loc.terrain));
		ui.label(format!("Terrain: {:?}", loc.terrain));

		if let Some(owner) = loc.owner {
			if let Some(polity) = self.state.governance.polities.get(owner) {
				ui.label(format!("Owner: {} [{}]", polity.name, polity.tag));
			}
		}

		ui.separator();
		ui.label("Pop groups:");
		for &imperium_pop::PopIdx(i) in self.state.pops.pops_at(loc_id) {
			let i = i as usize;
			ui.label(format!(
				"  {:?}: {} (income={:.2}, sat={:.0}%)",
				self.state.pops.job[i],
				self.state.pops.size[i],
				self.state.pops.income[i],
				self.state.pops.needs_satisfaction[i] * 100.0,
			));
		}

		// Economy
		if let Some(econ) = self.state.economy.local.get(&loc_id) {
			ui.separator();
			ui.label("Production:");
			for (&good, &amount) in &econ.production {
				if amount > 0.01 {
					let name = self.state.good_registry.get(good).map(|g| g.name.as_str()).unwrap_or("?");
					let price = econ.price.get(&good).copied().unwrap_or(0.0);
					ui.label(format!("  {}: {:.1} (price={:.2})", name, amount, price));
				}
			}
			ui.label(format!("Tax/mo: {:.1}", econ.tax_revenue));
		}

		// Buildings
		if let Some(buildings) = self.state.buildings.buildings.get(&loc_id) {
			ui.separator();
			ui.label("Buildings:");
			for b in buildings {
				ui.label(format!("  {} (lv{})", b.kind, b.level));
			}
		}

		// Craftsmanship
		let masteries: Vec<_> = self.state.craftsmanship.levels.iter()
			.filter(|&(&(l, _), _)| l == loc_id)
			.filter(|(_, c)| c.mastery > 0.001)
			.collect();
		// Culture info — show actual vector-based identity.
		if let Some(dom) = self.state.cultures.dominant_culture_at(loc_id, &self.state.pops) {
			if let Some(culture) = self.state.cultures.cultures.get(dom) {
				ui.separator();
				ui.label(format!("Culture: ~{}", culture.name));
			}
		}
		// Show how unique this location's culture is.
		if let Some(avg) = self.state.cultures.location_average(loc_id, &self.state.pops) {
			if let Some(nearest) = self.state.cultures.nearest_prototype(&avg) {
				let dist = self.state.cultures.cultures.get(nearest)
					.map(|c| avg.distance(&c.traits))
					.unwrap_or(0.0);
				ui.label(format!("  drift from prototype: {:.2}", dist));
			}
			// Show distances to neighbors.
			if let Some(neighbors) = self.state.world.geo.adjacency.get(&loc_id) {
				for &n in neighbors.iter().take(3) {
					let n_name = self.location_names.get(&n).map(|s| s.as_str()).unwrap_or("?");
					let d = self.state.cultures.cultural_distance_between(loc_id, n, &self.state.pops);
					ui.label(format!("  → {}: dist={:.2}", n_name, d));
				}
			}
		}

		if !masteries.is_empty() {
			ui.separator();
			ui.label("Craftsmanship:");
			for &(&(_, recipe_id), ref level) in &masteries {
				let recipe_name = self.state.recipe_registry.get(recipe_id)
					.map(|r| r.name.as_str()).unwrap_or("?");
				ui.label(format!("  {}: {:.1}% mastery", recipe_name, level.mastery * 100.0));
			}
		}
	}
}

impl eframe::App for ImperiumApp {
	fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
		// Load CJK font on first frame.
		if !self.fonts_loaded {
			self.fonts_loaded = true;
			let mut fonts = egui::FontDefinitions::default();
			let cjk_paths = [
				"/System/Library/Fonts/PingFang.ttc",
				"/System/Library/Fonts/Hiragino Sans GB.ttc",
				"/System/Library/Fonts/STHeiti Light.ttc",
				"/System/Library/Fonts/Supplemental/Songti.ttc",
			];
			for path in &cjk_paths {
				if let Ok(data) = std::fs::read(path) {
					fonts.font_data.insert(
						"cjk".to_owned(),
						std::sync::Arc::new(egui::FontData::from_owned(data)),
					);
					fonts
						.families
						.get_mut(&egui::FontFamily::Proportional)
						.unwrap()
						.push("cjk".to_owned());
					fonts
						.families
						.get_mut(&egui::FontFamily::Monospace)
						.unwrap()
						.push("cjk".to_owned());
					break;
				}
			}
			ctx.set_fonts(fonts);
		}

		// Tick simulation
		if !self.paused {
			for _ in 0..self.speed {
				self.state.tick();
			}
			ctx.request_repaint();
		}

		// Right panel
		egui::SidePanel::right("control_panel")
			.min_width(250.0)
			.show(ctx, |ui| {
				egui::ScrollArea::vertical().show(ui, |ui| {
					self.draw_control_panel(ui);
					ui.separator();
					self.draw_detail_panel(ui);
				});
			});

		// Map (central area)
		egui::CentralPanel::default().show(ctx, |ui| {
			ui.style_mut().visuals.panel_fill = egui::Color32::from_rgb(20, 25, 30);
			self.draw_map(ui);
		});
	}
}

/// Convert HSL (hue 0-360, sat 0-1, lightness 0-1) to egui Color32.
fn hsl_to_rgb(h: f32, s: f32, l: f32) -> egui::Color32 {
	let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
	let h_prime = h / 60.0;
	let x = c * (1.0 - (h_prime % 2.0 - 1.0).abs());
	let (r1, g1, b1) = match h_prime as u32 {
		0 => (c, x, 0.0),
		1 => (x, c, 0.0),
		2 => (0.0, c, x),
		3 => (0.0, x, c),
		4 => (x, 0.0, c),
		_ => (c, 0.0, x),
	};
	let m = l - c / 2.0;
	egui::Color32::from_rgb(
		((r1 + m) * 255.0) as u8,
		((g1 + m) * 255.0) as u8,
		((b1 + m) * 255.0) as u8,
	)
}

fn main() -> eframe::Result<()> {
	let state = build_demo();

	let options = eframe::NativeOptions {
		viewport: egui::ViewportBuilder::default()
			.with_inner_size([1200.0, 700.0])
			.with_title("Imperium — Grand Strategy Simulation"),
		..Default::default()
	};

	eframe::run_native(
		"Imperium",
		options,
		Box::new(|_cc| Ok(Box::new(ImperiumApp::new(state)))),
	)
}
