use std::collections::HashMap;

use imperium_core::{GoodId, LocationId, RecipeId};
use imperium_pop::{JobType, PopIdx, PopStorage};
use serde::{Deserialize, Serialize};

use crate::building::BuildingWorld;
use crate::craftsmanship::CraftsmanshipWorld;
use crate::recipe::{BuildingRequirement, RecipeRegistry, resolve_input};

/// Per-location economic state: what is produced, demanded, and at what price.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocalEconomy {
	/// Goods produced per day at this location.
	pub production: HashMap<GoodId, f32>,
	/// Goods demanded per day (from pop needs).
	pub demand: HashMap<GoodId, f32>,
	/// Current local price for each good (supply/demand driven).
	pub price: HashMap<GoodId, f32>,
	/// Accumulated tax revenue this month.
	pub tax_revenue: f32,
}

/// All local economies indexed by location.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EconomyWorld {
	pub local: HashMap<LocationId, LocalEconomy>,
}

impl EconomyWorld {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn get_or_create(&mut self, loc: LocationId) -> &mut LocalEconomy {
		self.local.entry(loc).or_default()
	}

	/// Daily production tick: compute production and demand from pops and terrain.
	pub fn daily_production(
		&mut self,
		pops: &PopStorage,
		base_goods: &HashMap<LocationId, Vec<(GoodId, f32)>>,
		pop_demand_goods: &[GoodId],
	) {
		for (&loc, base_production) in base_goods {
			let econ = self.local.entry(loc).or_default();

			// Base production from terrain/buildings.
			econ.production.clear();
			for &(good, amount) in base_production {
				*econ.production.entry(good).or_default() += amount;
			}

			// Pop contribution to production.
			for &PopIdx(i) in pops.pops_at(loc) {
				let i = i as usize;
				let productivity = pops.job[i].productivity();
				let pop_output = pops.size[i] as f32 * productivity * 0.001;
				// Pops boost the first produced good at this location.
				if let Some(&(good, _)) = base_production.first() {
					*econ.production.entry(good).or_default() += pop_output;
				}
			}

			// Pop demand: each pop unit needs basic goods.
			econ.demand.clear();
			let total_pop = pops.population_at(loc) as f32;
			for &good in pop_demand_goods {
				*econ.demand.entry(good).or_default() += total_pop * 0.001;
			}
		}
	}

	/// Recipe-driven daily production at a single location.
	/// Replaces the simple `daily_production` for locations that have recipes + buildings.
	pub fn daily_recipe_production(
		&mut self,
		loc: LocationId,
		recipes: &RecipeRegistry,
		available_recipes: &[RecipeId],
		buildings: &BuildingWorld,
		craftsmanship: &mut CraftsmanshipWorld,
		pops: &PopStorage,
	) {
		let econ = self.local.entry(loc).or_default();

		// Calculate available labor per job type at this location.
		let mut labor_by_job: HashMap<JobType, f32> = HashMap::new();
		for &PopIdx(i) in pops.pops_at(loc) {
			let i = i as usize;
			let job = pops.job[i];
			let labor = pops.size[i] as f32 * pops.job[i].productivity();
			*labor_by_job.entry(job).or_default() += labor;
		}

		for &recipe_id in available_recipes {
			let Some(recipe) = recipes.get(recipe_id) else {
				continue;
			};

			// Check labor availability.
			let available_labor = labor_by_job.get(&recipe.required_job).copied().unwrap_or(0.0);
			if available_labor < recipe.labor_per_unit * 0.1 {
				continue;
			}

			// Check building requirement.
			let building_eff = match &recipe.building_req {
				BuildingRequirement::Required(kind) => {
					buildings.building_efficiency(loc, kind)
				}
				BuildingRequirement::Enhancing(kind, base, enhanced) => {
					if buildings.has_building(loc, kind) {
						buildings.building_efficiency(loc, kind) * enhanced
					} else {
						*base
					}
				}
				BuildingRequirement::None => 1.0,
			};
			if building_eff < 0.001 {
				continue; // Required building missing.
			}

			// Check and resolve inputs.
			let mut resolved_inputs: Vec<(GoodId, f32)> = Vec::new();
			let mut input_efficiency = 1.0f32;
			let mut inputs_ok = true;

			// Use current production as available stock for input checking.
			let available = &econ.production;
			for group in &recipe.input_groups {
				if let Some((good, qty, eff)) = resolve_input(group, available) {
					resolved_inputs.push((good, qty));
					input_efficiency *= eff;
				} else {
					inputs_ok = false;
					break;
				}
			}

			if !inputs_ok {
				continue;
			}

			// Calculate output quantity.
			let max_by_labor = available_labor / recipe.labor_per_unit;
			let max_by_inputs = resolved_inputs
				.iter()
				.map(|&(good, qty_per_unit)| {
					let stock = econ.production.get(&good).copied().unwrap_or(0.0);
					if qty_per_unit > 0.001 { stock / qty_per_unit } else { f32::MAX }
				})
				.fold(f32::MAX, f32::min);

			let units = max_by_labor.min(max_by_inputs).min(100.0); // cap per tick
			if units < 0.01 {
				continue;
			}

			let quality = craftsmanship.get_quality_mult(loc, recipe_id);

			// Consume inputs.
			for &(good, qty_per_unit) in &resolved_inputs {
				let consumed = qty_per_unit * units;
				if let Some(stock) = econ.production.get_mut(&good) {
					*stock = (*stock - consumed).max(0.0);
				}
			}

			// Produce outputs.
			for &(good, qty_per_unit) in &recipe.outputs {
				let produced = qty_per_unit * units * building_eff * input_efficiency * quality;
				*econ.production.entry(good).or_default() += produced;
			}

			// Consume labor.
			let labor_used = units * recipe.labor_per_unit;
			if let Some(labor) = labor_by_job.get_mut(&recipe.required_job) {
				*labor = (*labor - labor_used).max(0.0);
			}

			// Craftsmanship grows.
			craftsmanship.daily_practice(loc, recipe_id, units);
		}
	}

	/// Daily price adjustment: prices move toward equilibrium.
	/// Now also generates prices for demanded-but-not-produced goods (scarcity signal).
	pub fn daily_price_update(&mut self, base_prices: &HashMap<GoodId, f32>, elasticity: f32) {
		for econ in self.local.values_mut() {
			// Collect all goods that are either produced or demanded.
			let all_goods: Vec<GoodId> = econ
				.production
				.keys()
				.chain(econ.demand.keys())
				.copied()
				.collect::<std::collections::HashSet<_>>()
				.into_iter()
				.collect();

			for good in all_goods {
				let produced = econ.production.get(&good).copied().unwrap_or(0.0);
				let demanded = econ.demand.get(&good).copied().unwrap_or(0.0);
				let base = base_prices.get(&good).copied().unwrap_or(1.0);
				let current = econ.price.entry(good).or_insert(base);

				let ratio = if produced > 0.001 {
					(demanded / produced).clamp(0.2, 5.0)
				} else if demanded > 0.001 {
					3.0 // high demand, no supply → price spikes
				} else {
					1.0
				};

				let target = base * ratio;
				*current += (target - *current) * elasticity;
				*current = current.max(base * 0.1);
			}
		}
	}

	/// Collect taxes from all locations (monthly).
	pub fn monthly_collect_taxes(&mut self, pops: &PopStorage) {
		for (&loc, econ) in &mut self.local {
			econ.tax_revenue = 0.0;
			for &PopIdx(i) in pops.pops_at(loc) {
				let i = i as usize;
				let tax = pops.size[i] as f32 * pops.job[i].tax_rate();
				econ.tax_revenue += tax;
			}
		}
	}

	/// Update pop income based on local economy (daily).
	pub fn update_pop_income(&self, pops: &mut PopStorage) {
		for i in 0..pops.len() as usize {
			let loc = pops.location[i];
			let econ = self.local.get(&loc);

			// Income = job productivity × local economic activity.
			let local_activity = econ
				.map(|e| {
					e.production.values().sum::<f32>()
				})
				.unwrap_or(0.0);

			let productivity = pops.job[i].productivity();
			pops.income[i] = productivity * local_activity * 0.01;
			pops.savings[i] += pops.income[i];
		}
	}

	/// Update pop needs satisfaction based on whether demand is met (daily).
	pub fn update_pop_needs(&self, pops: &mut PopStorage) {
		for i in 0..pops.len() as usize {
			let loc = pops.location[i];
			let econ = self.local.get(&loc);

			let satisfaction = econ
				.map(|e| {
					if e.demand.is_empty() {
						return 1.0;
					}
					let mut total_satisfaction = 0.0;
					let mut count = 0;
					for (&good, &demanded) in &e.demand {
						let produced = e.production.get(&good).copied().unwrap_or(0.0);
						let ratio = if demanded > 0.001 {
							(produced / demanded).min(1.0)
						} else {
							1.0
						};
						total_satisfaction += ratio;
						count += 1;
					}
					if count > 0 {
						total_satisfaction / count as f32
					} else {
						1.0
					}
				})
				.unwrap_or(0.5);

			// Smooth transition: don't flip instantly.
			pops.needs_satisfaction[i] +=
				(satisfaction - pops.needs_satisfaction[i]) * 0.1;
		}
	}

	/// Get total tax revenue across all locations.
	pub fn total_tax_revenue(&self) -> f32 {
		self.local.values().map(|e| e.tax_revenue).sum()
	}

	/// Get total production value across all locations.
	pub fn total_production_value(&self) -> f32 {
		self.local
			.values()
			.flat_map(|e| {
				e.production.iter().map(|(&good, &amount)| {
					let price = e.price.get(&good).copied().unwrap_or(1.0);
					amount * price
				})
			})
			.sum()
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use imperium_pop::JobType;
	use slotmap::SlotMap;

	fn setup() -> (
		EconomyWorld,
		PopStorage,
		LocationId,
		GoodId,
		GoodId,
	) {
		let mut locations: SlotMap<LocationId, ()> = SlotMap::with_key();
		let paris = locations.insert(());

		let mut goods: SlotMap<GoodId, ()> = SlotMap::with_key();
		let grain = goods.insert(());
		let cloth = goods.insert(());

		let mut cultures: SlotMap<imperium_core::CultureId, ()> = SlotMap::with_key();
		let french = cultures.insert(());
		let mut religions: SlotMap<imperium_core::ReligionId, ()> = SlotMap::with_key();
		let catholic = religions.insert(());

		let mut pops = PopStorage::new();
		pops.add(paris, french, catholic, JobType::Farmer, 10000);
		pops.add(paris, french, catholic, JobType::Artisan, 3000);

		let economy = EconomyWorld::new();
		(economy, pops, paris, grain, cloth)
	}

	#[test]
	fn daily_production_and_demand() {
		let (mut econ, pops, paris, grain, _cloth) = setup();

		let mut base_goods = HashMap::new();
		base_goods.insert(paris, vec![(grain, 5.0)]);

		let demand_goods = vec![grain];
		econ.daily_production(&pops, &base_goods, &demand_goods);

		let local = &econ.local[&paris];
		// Base 5.0 + pop contribution.
		assert!(local.production[&grain] > 5.0);
		// 13000 people demanding grain.
		assert!(local.demand[&grain] > 0.0);
	}

	#[test]
	fn tax_collection() {
		let (mut econ, pops, paris, grain, _) = setup();

		// Need to initialize the local economy first.
		econ.get_or_create(paris);
		econ.monthly_collect_taxes(&pops);

		assert!(econ.local[&paris].tax_revenue > 0.0);
	}

	#[test]
	fn pop_income_updates() {
		let (mut econ, mut pops, paris, grain, _) = setup();

		let mut base_goods = HashMap::new();
		base_goods.insert(paris, vec![(grain, 10.0)]);

		econ.daily_production(&pops, &base_goods, &[grain]);
		econ.update_pop_income(&mut pops);

		assert!(pops.income[0] > 0.0);
		assert!(pops.savings[0] > 0.0);
	}

	#[test]
	fn needs_satisfaction_responds_to_supply() {
		let (mut econ, mut pops, paris, grain, _) = setup();

		// Good supply: production > demand.
		let mut base_goods = HashMap::new();
		base_goods.insert(paris, vec![(grain, 100.0)]);
		econ.daily_production(&pops, &base_goods, &[grain]);

		// Run several updates to converge.
		for _ in 0..20 {
			econ.update_pop_needs(&mut pops);
		}
		assert!(pops.needs_satisfaction[0] > 0.8);

		// Now cut supply completely — no base production, but pop demand remains.
		base_goods.remove(&paris);
		// Manually set production to 0 and demand high.
		let econ_local = econ.local.get_mut(&paris).unwrap();
		econ_local.production.insert(grain, 0.01);
		// demand stays from earlier computation

		for _ in 0..100 {
			econ.update_pop_needs(&mut pops);
		}
		// Satisfaction should have dropped significantly.
		assert!(
			pops.needs_satisfaction[0] < 0.5,
			"expected < 0.5, got {}",
			pops.needs_satisfaction[0]
		);
	}
}
