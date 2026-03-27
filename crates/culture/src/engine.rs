use std::collections::HashMap;
use std::sync::Arc;

use aether_vector::DimensionRegistry;
use imperium_core::{CultureGroupId, CultureId, LocationId};
use imperium_pop::{PopIdx, PopStorage};
use rand::Rng;
#[cfg(test)]
use rand::SeedableRng;
use serde::{Deserialize, Serialize};
use slotmap::SlotMap;

use crate::vector::CultureVector;

/// A named culture with its trait vector.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Culture {
	pub name: String,
	pub group: CultureGroupId,
	pub traits: CultureVector,
	/// Parent cultures if this was created by fusion.
	pub parents: Vec<CultureId>,
}

/// A culture group (e.g., "Germanic", "Sinitic").
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CultureGroup {
	pub name: String,
}

/// Tracks a pop's gradual assimilation toward another culture.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CultureDrift {
	pub target: CultureId,
	/// 0.0 = just started, 1.0 = fully assimilated.
	pub progress: f32,
}

/// Threshold distance below which two vectors are considered "same culture."
pub const CULTURE_SIMILARITY_THRESHOLD: f32 = 0.3;

/// The culture simulation engine.
///
/// Every pop has its own CultureVector — no two are identical.
/// CultureIds are named prototypes used for grouping/display.
/// A pop's CultureId = nearest prototype to its vector.
/// A location's "culture" = weighted average of its pop vectors.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CultureEngine {
	/// Named culture prototypes (for display, grouping, game mechanics).
	pub cultures: SlotMap<CultureId, Culture>,
	pub groups: SlotMap<CultureGroupId, CultureGroup>,
	/// Per-pop culture vector, indexed by PopIdx (parallel to PopStorage).
	/// This is the ground truth. CultureId on PopStorage is derived/cached.
	pub pop_vectors: Vec<CultureVector>,
	/// Dimension registry for culture vectors.
	#[serde(skip)]
	registry: Option<Arc<DimensionRegistry>>,
}

impl CultureEngine {
	pub fn new(registry: &Arc<DimensionRegistry>) -> Self {
		Self {
			cultures: SlotMap::with_key(),
			groups: SlotMap::with_key(),
			pop_vectors: Vec::new(),
			registry: Some(Arc::clone(registry)),
		}
	}

	fn reg(&self) -> &Arc<DimensionRegistry> {
		self.registry.as_ref().expect("CultureEngine missing registry")
	}

	pub fn create_group(&mut self, name: impl Into<String>) -> CultureGroupId {
		self.groups.insert(CultureGroup { name: name.into() })
	}

	/// Create a named culture prototype (for grouping/display).
	pub fn create_culture(
		&mut self,
		name: impl Into<String>,
		group: CultureGroupId,
		traits: CultureVector,
	) -> CultureId {
		self.cultures.insert(Culture {
			name: name.into(),
			group,
			traits,
			parents: Vec::new(),
		})
	}

	/// Initialize a pop's culture vector near a prototype, with random jitter.
	/// Call this when adding a pop to PopStorage.
	pub fn init_pop(&mut self, prototype: CultureId, rng: &mut impl Rng) -> PopIdx {
		let idx = PopIdx(self.pop_vectors.len() as u32);
		let reg = Arc::clone(self.reg());
		if let Some(culture) = self.cultures.get(prototype) {
			let mut vec = culture.traits.clone();
			let dim_count = vec.dim_count();
			for i in 0..dim_count {
				let v = vec.get_by_index(i);
				vec.set_by_index(i, (v + rng.random_range(-0.05..0.05)).clamp(0.0, 1.0));
			}
			self.pop_vectors.push(vec);
		} else {
			self.pop_vectors.push(CultureVector::medieval_default(&reg));
		}
		idx
	}

	/// Get a pop's culture vector.
	pub fn pop_vector(&self, pop: PopIdx) -> Option<&CultureVector> {
		self.pop_vectors.get(pop.0 as usize)
	}

	/// Weighted average culture vector at a location.
	pub fn location_average(&self, loc: LocationId, pops: &PopStorage) -> Option<CultureVector> {
		let pop_indices = pops.pops_at(loc);
		if pop_indices.is_empty() {
			return None;
		}

		let reg = self.reg();
		let mut total_weight = 0.0f32;
		let mut avg = CultureVector::new(reg);

		for &PopIdx(i) in pop_indices {
			let i = i as usize;
			let weight = pops.size[i] as f32;
			if let Some(vec) = self.pop_vectors.get(i) {
				if total_weight == 0.0 {
					avg = vec.clone();
					total_weight = weight;
				} else {
					avg.drift_toward(vec, weight / (total_weight + weight));
					total_weight += weight;
				}
			}
		}

		Some(avg)
	}

	/// Find nearest prototype for a vector.
	pub fn nearest_prototype(&self, vec: &CultureVector) -> Option<CultureId> {
		self.cultures
			.iter()
			.min_by(|(_, a), (_, b)| {
				let da = vec.distance(&a.traits);
				let db = vec.distance(&b.traits);
				da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
			})
			.map(|(id, _)| id)
	}

	/// Get the dominant culture name at a location.
	pub fn dominant_culture_at(&self, loc: LocationId, pops: &PopStorage) -> Option<CultureId> {
		self.location_average(loc, pops)
			.and_then(|avg| self.nearest_prototype(&avg))
	}

	/// Cultural distance between two locations (via pop-weighted averages).
	pub fn cultural_distance_between(
		&self,
		a: LocationId,
		b: LocationId,
		pops: &PopStorage,
	) -> f32 {
		match (self.location_average(a, pops), self.location_average(b, pops)) {
			(Some(va), Some(vb)) => va.distance(&vb),
			_ => 1.0,
		}
	}

	/// Environmental pressure targets for a location.
	/// Returns (dimension_index, target_value) pairs that push culture
	/// toward locally-adapted values based on geography and economy.
	///
	/// `env_fn` returns (is_coastal, trade_volume, artisan_ratio, soldier_ratio, priest_ratio, is_farming)
	/// for each location. The caller provides this to avoid coupling to map/economy crates.
	fn environmental_pressure(
		reg: &DimensionRegistry,
		env: &(bool, f32, f32, f32, f32, bool),
	) -> Vec<(usize, f32)> {
		let mut pressures = Vec::new();
		let (is_coastal, trade_vol, artisan_ratio, soldier_ratio, priest_ratio, is_farming) = *env;

		if is_coastal {
			if let Some(i) = reg.idx("maritime") {
				pressures.push((i, 0.7));
			}
		}
		if trade_vol > 5.0 {
			if let Some(i) = reg.idx("mercantilism") {
				pressures.push((i, 0.6));
			}
		}
		if artisan_ratio > 0.15 {
			if let Some(i) = reg.idx("urbanization") {
				pressures.push((i, 0.7));
			}
		}
		if soldier_ratio > 0.1 {
			if let Some(i) = reg.idx("militarism") {
				pressures.push((i, 0.7));
			}
		}
		if priest_ratio > 0.05 {
			if let Some(i) = reg.idx("hierarchy") {
				pressures.push((i, 0.6));
			}
		}
		if is_farming {
			if let Some(i) = reg.idx("agrarian_pastoral") {
				pressures.push((i, 0.7));
			}
		}

		pressures
	}

	/// Monthly: each pop's vector drifts toward the weighted average of
	/// its location + neighboring locations' averages, with mutation and
	/// environmental pressure to maintain diversity.
	///
	/// `env_fn(loc)` returns (is_coastal, trade_volume, artisan_ratio, soldier_ratio, priest_ratio, is_farming).
	pub fn monthly_spread(
		&mut self,
		pops: &PopStorage,
		adjacency: &HashMap<LocationId, smallvec::SmallVec<[LocationId; 6]>>,
		env_fn: &dyn Fn(LocationId) -> (bool, f32, f32, f32, f32, bool),
		rng: &mut impl Rng,
	) {
		// Pre-compute location averages.
		let loc_avgs: HashMap<LocationId, CultureVector> = adjacency
			.keys()
			.filter_map(|&loc| {
				self.location_average(loc, pops).map(|avg| (loc, avg))
			})
			.collect();

		let reg = Arc::clone(self.reg());
		let dim_count = reg.len();

		// Pre-compute environmental pressures per location.
		let env_pressures: HashMap<LocationId, Vec<(usize, f32)>> = adjacency
			.keys()
			.map(|&loc| (loc, Self::environmental_pressure(&reg, &env_fn(loc))))
			.collect();

		// For each pop, drift toward local + neighbor average.
		for i in 0..pops.len() as usize {
			let loc = pops.location[i];
			let Some(pop_vec) = self.pop_vectors.get(i) else {
				continue;
			};

			// Build target: weighted average of local location + neighbors.
			let Some(local_avg) = loc_avgs.get(&loc) else {
				continue;
			};

			let mut target = local_avg.clone();
			let mut weight = 1.0f32;

			if let Some(neighbors) = adjacency.get(&loc) {
				for &neighbor in neighbors {
					if let Some(n_avg) = loc_avgs.get(&neighbor) {
						let dist = local_avg.distance(n_avg);
						let w = 0.3 / (1.0 + dist * 3.0);
						target.drift_toward(n_avg, w / (weight + w));
						weight += w;
					}
				}
			}

			// Drift rate based on pop's own openness + size.
			let openness = pop_vec.get("openness").max(0.1);
			let pop_size = pops.size[i] as f32;
			let size_factor = (1000.0 / pop_size.max(100.0)).min(1.5);
			let rate = 0.005 * openness * size_factor;

			if let Some(vec) = self.pop_vectors.get_mut(i) {
				// 1. Drift toward neighbors (homogenizing force).
				vec.drift_toward(&target, rate);

				// 2. Mutation (diversifying force).
				for d in 0..dim_count {
					let v = vec.get_by_index(d);
					// Small mutation every month.
					let small_mutation = rng.random_range(-0.005..0.005);
					// Rare large mutation (1% per dimension per month).
					let large_mutation = if rng.random_range(0.0..1.0) < 0.01 {
						rng.random_range(-0.05..0.05)
					} else {
						0.0
					};
					vec.set_by_index(d, (v + small_mutation + large_mutation).clamp(0.0, 1.0));
				}

				// 3. Environmental pressure (differentiating force).
				if let Some(pressures) = env_pressures.get(&loc) {
					for &(dim_idx, target_val) in pressures {
						let current = vec.get_by_index(dim_idx);
						let pressure = (target_val - current) * 0.005;
						vec.set_by_index(dim_idx, (current + pressure).clamp(0.0, 1.0));
					}
				}
			}
		}
	}

	/// Sync pop CultureIds to nearest prototype based on their vectors.
	pub fn apply_drifts(&mut self, pops: &mut PopStorage) -> Vec<(PopIdx, CultureId, CultureId)> {
		let mut conversions = Vec::new();

		for i in 0..pops.len() as usize {
			if let Some(vec) = self.pop_vectors.get(i) {
				if let Some(nearest) = self.nearest_prototype(vec) {
					let old = pops.culture[i];
					if old != nearest {
						pops.culture[i] = nearest;
						conversions.push((PopIdx(i as u32), old, nearest));
					}
				}
			}
		}

		conversions
	}

	/// Get culture name for a pop.
	pub fn pop_culture_name(&self, pop: PopIdx, pops: &PopStorage) -> &str {
		let culture_id = pops.culture[pop.0 as usize];
		self.cultures
			.get(culture_id)
			.map(|c| c.name.as_str())
			.unwrap_or("Unknown")
	}

	/// Get culture name at a location.
	pub fn culture_name_at(&self, loc: LocationId, pops: &PopStorage) -> &str {
		self.dominant_culture_at(loc, pops)
			.and_then(|id| self.cultures.get(id))
			.map(|c| c.name.as_str())
			.unwrap_or("Unknown")
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::vector::culture_registry;
	use imperium_pop::JobType;

	fn setup() -> (CultureEngine, PopStorage, LocationId, LocationId, CultureId, CultureId) {
		let reg = culture_registry();
		let mut engine = CultureEngine::new(&reg);
		let western = engine.create_group("Western");
		let mut rng = rand::rngs::SmallRng::seed_from_u64(123);

		let mut french_v = CultureVector::medieval_default(&reg);
		french_v.set("mercantilism", 0.6);
		french_v.set("openness", 0.5);
		let french = engine.create_culture("French", western, french_v);

		let mut norman_v = CultureVector::medieval_default(&reg);
		norman_v.set("militarism", 0.7);
		norman_v.set("maritime", 0.6);
		norman_v.set("openness", 0.6);
		let norman = engine.create_culture("Norman", western, norman_v);

		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let paris = locs.insert(());
		let rouen = locs.insert(());

		let mut religions: SlotMap<imperium_core::ReligionId, ()> = SlotMap::with_key();
		let catholic = religions.insert(());

		let mut pops = PopStorage::new();

		// Paris: French pop (init_pop creates unique vector near prototype).
		engine.init_pop(french, &mut rng);
		pops.add(paris, french, catholic, JobType::Farmer, 10000);

		// Rouen: Norman pop + small French minority.
		engine.init_pop(norman, &mut rng);
		pops.add(rouen, norman, catholic, JobType::Farmer, 8000);

		engine.init_pop(french, &mut rng);
		pops.add(rouen, french, catholic, JobType::Merchant, 500);

		(engine, pops, paris, rouen, french, norman)
	}

	#[test]
	fn each_pop_has_unique_vector() {
		let (engine, _, _, _, _, _) = setup();
		assert_eq!(engine.pop_vectors.len(), 3);
		let d01 = engine.pop_vectors[0].distance(&engine.pop_vectors[1]);
		assert!(d01 > 0.0, "pop vectors should differ due to jitter");
	}

	#[test]
	fn dominant_culture() {
		let (engine, pops, paris, rouen, french, norman) = setup();
		assert_eq!(engine.dominant_culture_at(paris, &pops), Some(french));
		assert_eq!(engine.dominant_culture_at(rouen, &pops), Some(norman));
	}

	#[test]
	fn cultural_distance() {
		let (engine, pops, paris, rouen, _, _) = setup();
		let dist = engine.cultural_distance_between(paris, rouen, &pops);
		assert!(dist > 0.0, "different cultures should have positive distance");
		assert!(dist < 1.5, "same culture group should have moderate distance");
	}

	/// Neutral environment — no pressure.
	fn neutral_env(_loc: LocationId) -> (bool, f32, f32, f32, f32, bool) {
		(false, 0.0, 0.0, 0.0, 0.0, false)
	}

	#[test]
	fn spread_drifts_vectors() {
		// High openness + small pops → fast drift.
		let reg = culture_registry();
		let mut engine = CultureEngine::new(&reg);
		let western = engine.create_group("Western");
		let mut rng = rand::rngs::SmallRng::seed_from_u64(123);

		let mut french_v = CultureVector::medieval_default(&reg);
		french_v.set("openness", 0.9);
		let french = engine.create_culture("French", western, french_v);

		let mut norman_v = CultureVector::medieval_default(&reg);
		norman_v.set("militarism", 0.7);
		norman_v.set("openness", 0.9);
		let norman = engine.create_culture("Norman", western, norman_v);

		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let paris = locs.insert(());
		let rouen = locs.insert(());

		let mut religions: SlotMap<imperium_core::ReligionId, ()> = SlotMap::with_key();
		let catholic = religions.insert(());

		let mut pops = PopStorage::new();
		engine.init_pop(french, &mut rng);
		pops.add(paris, french, catholic, JobType::Farmer, 1000);
		engine.init_pop(norman, &mut rng);
		pops.add(rouen, norman, catholic, JobType::Farmer, 1000);

		let mut adj: HashMap<LocationId, smallvec::SmallVec<[LocationId; 6]>> = HashMap::new();
		adj.insert(paris, smallvec::smallvec![rouen]);
		adj.insert(rouen, smallvec::smallvec![paris]);

		let initial_dist = engine.cultural_distance_between(paris, rouen, &pops);

		for _ in 0..200 {
			engine.monthly_spread(&pops, &adj, &neutral_env, &mut rng);
		}

		let final_dist = engine.cultural_distance_between(paris, rouen, &pops);
		// With mutation noise, convergence is weaker but still present.
		assert!(
			final_dist < initial_dist * 0.95,
			"neighboring locations should trend toward convergence: {initial_dist} -> {final_dist}"
		);
	}

	#[test]
	fn environmental_pressure_differentiates() {
		let reg = culture_registry();
		let mut engine = CultureEngine::new(&reg);
		let group = engine.create_group("Test");
		let mut rng = rand::rngs::SmallRng::seed_from_u64(99);

		let base = CultureVector::medieval_default(&reg);
		let culture = engine.create_culture("Base", group, base);

		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let coastal = locs.insert(());
		let inland = locs.insert(());

		let mut religions: SlotMap<imperium_core::ReligionId, ()> = SlotMap::with_key();
		let rel = religions.insert(());

		let mut pops = PopStorage::new();
		engine.init_pop(culture, &mut rng);
		pops.add(coastal, culture, rel, JobType::Farmer, 1000);
		engine.init_pop(culture, &mut rng);
		pops.add(inland, culture, rel, JobType::Farmer, 1000);

		// Non-adjacent — test pure environmental pressure without cross-drift.
		let mut adj: HashMap<LocationId, smallvec::SmallVec<[LocationId; 6]>> = HashMap::new();
		adj.insert(coastal, smallvec::smallvec![]);
		adj.insert(inland, smallvec::smallvec![]);

		// Coastal location gets maritime pressure; inland gets farming pressure.
		let env = move |loc: LocationId| -> (bool, f32, f32, f32, f32, bool) {
			if loc == coastal {
				(true, 10.0, 0.0, 0.0, 0.0, false)  // coastal, high trade
			} else {
				(false, 0.0, 0.0, 0.0, 0.0, true)    // farming inland
			}
		};

		let maritime_idx = reg.idx("maritime").unwrap();
		let agrarian_idx = reg.idx("agrarian_pastoral").unwrap();

		let initial_maritime_diff = (engine.pop_vectors[0].get_by_index(maritime_idx)
			- engine.pop_vectors[1].get_by_index(maritime_idx)).abs();

		// Run many iterations and average the last N to smooth out mutation noise.
		for _ in 0..1000 {
			engine.monthly_spread(&pops, &adj, &env, &mut rng);
		}

		// Sample average over 100 more ticks.
		let mut coastal_maritime_sum = 0.0;
		let mut inland_maritime_sum = 0.0;
		let samples = 100;
		for _ in 0..samples {
			engine.monthly_spread(&pops, &adj, &env, &mut rng);
			coastal_maritime_sum += engine.pop_vectors[0].get_by_index(maritime_idx);
			inland_maritime_sum += engine.pop_vectors[1].get_by_index(maritime_idx);
		}

		let coastal_maritime_avg = coastal_maritime_sum / samples as f32;
		let inland_maritime_avg = inland_maritime_sum / samples as f32;

		// Coastal should have higher average maritime due to environmental pressure.
		assert!(
			coastal_maritime_avg > inland_maritime_avg,
			"coastal should be more maritime on average: coastal={coastal_maritime_avg}, inland={inland_maritime_avg}"
		);
	}
}
