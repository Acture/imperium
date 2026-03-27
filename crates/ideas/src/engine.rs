use std::collections::HashMap;

use imperium_core::LocationId;
use imperium_pop::{JobType, PopIdx, PopStorage};
use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::vector::IdeaVector;

/// The idea simulation engine.
///
/// Every pop has its own IdeaVector — their political/economic beliefs.
/// Ideas spread through scholar networks (Priest/Bureaucrat pops).
/// Capacity is limited by scholar density (attention resource model).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdeaEngine {
	/// Per-pop idea vectors, indexed by PopIdx (parallel to PopStorage).
	pub pop_ideas: Vec<IdeaVector>,
	/// Number of dimensions.
	pub dim_count: usize,
}

impl IdeaEngine {
	pub fn new(dim_count: usize) -> Self {
		Self {
			pop_ideas: Vec::new(),
			dim_count,
		}
	}

	/// Initialize a pop's idea vector near a default, with random jitter.
	pub fn init_pop(&mut self, base: &IdeaVector, rng: &mut impl Rng) -> PopIdx {
		let idx = PopIdx(self.pop_ideas.len() as u32);
		let mut v = base.clone();
		for i in 0..self.dim_count {
			let current = v.inner.get_by_index(i);
			let jittered = (current + rng.random_range(-0.05..0.05)).clamp(0.0, 1.0);
			v.inner.set_by_index(i, jittered);
		}
		self.pop_ideas.push(v);
		idx
	}

	/// Get a pop's idea vector.
	pub fn pop_idea(&self, pop: PopIdx) -> Option<&IdeaVector> {
		self.pop_ideas.get(pop.0 as usize)
	}

	/// Compute idea capacity for a location based on scholar density.
	/// More scholars → can sustain more active ideas simultaneously.
	pub fn idea_capacity(loc: LocationId, pops: &PopStorage) -> f32 {
		let pop_indices = pops.pops_at(loc);
		if pop_indices.is_empty() {
			return 0.3;
		}

		let mut scholar_count = 0.0f32;
		let mut total_pop = 0.0f32;

		for &PopIdx(i) in pop_indices {
			let i = i as usize;
			let size = pops.size[i] as f32;
			total_pop += size;
			if matches!(pops.job[i], JobType::Priest | JobType::Bureaucrat) {
				scholar_count += size;
			}
		}

		let scholar_ratio = scholar_count / total_pop.max(1.0);
		0.3 + scholar_ratio * 5.0
	}

	/// Weighted average idea vector at a location.
	pub fn location_average(&self, loc: LocationId, pops: &PopStorage) -> Option<IdeaVector> {
		let pop_indices = pops.pops_at(loc);
		if pop_indices.is_empty() {
			return None;
		}

		let dim = self.dim_count;
		let mut avg = IdeaVector::new(dim);
		let mut total_weight = 0.0f32;

		for &PopIdx(i) in pop_indices {
			let i = i as usize;
			let weight = pops.size[i] as f32;
			if let Some(idea) = self.pop_ideas.get(i) {
				if total_weight == 0.0 {
					avg = idea.clone();
					total_weight = weight;
				} else {
					avg.drift_toward(idea, weight / (total_weight + weight));
					total_weight += weight;
				}
			}
		}

		Some(avg)
	}

	/// Monthly spread: each pop's ideas drift toward local + neighbor averages.
	///
	/// `scholar_edges`: (from_loc, to_loc, bandwidth) from ScholarChannel overlay.
	pub fn monthly_spread(
		&mut self,
		pops: &PopStorage,
		adjacency: &HashMap<LocationId, smallvec::SmallVec<[LocationId; 6]>>,
		scholar_edges: &[(LocationId, LocationId, f32)],
		rng: &mut impl Rng,
	) {
		// Pre-compute location averages.
		let loc_avgs: HashMap<LocationId, IdeaVector> = adjacency
			.keys()
			.filter_map(|&loc| self.location_average(loc, pops).map(|avg| (loc, avg)))
			.collect();

		// Build neighbor influence map from scholar edges.
		let mut neighbor_influence: HashMap<LocationId, Vec<(LocationId, f32)>> = HashMap::new();
		for &(from, to, bw) in scholar_edges {
			neighbor_influence
				.entry(to)
				.or_default()
				.push((from, bw));
		}

		// For each pop, drift toward local + neighbor average.
		for i in 0..pops.len() as usize {
			let loc = pops.location[i];
			let Some(local_avg) = loc_avgs.get(&loc) else {
				continue;
			};
			let Some(pop_idea) = self.pop_ideas.get(i) else {
				continue;
			};

			// Build target: local average + weighted neighbor averages.
			let mut target = local_avg.clone();
			let mut weight = 1.0f32;

			if let Some(neighbors) = neighbor_influence.get(&loc) {
				for &(neighbor_loc, bw) in neighbors {
					if let Some(n_avg) = loc_avgs.get(&neighbor_loc) {
						let w = 0.3 * bw.min(1.0);
						target.drift_toward(n_avg, w / (weight + w));
						weight += w;
					}
				}
			}

			// Drift rate: scholasticism dimension × consciousness × scholar presence.
			let scholasticism = pop_idea.inner.get_by_index(3); // index 3 = scholasticism
			let consciousness = pops.consciousness[i];
			let rate = 0.01 * scholasticism.max(0.1) * (0.5 + consciousness * 0.5);

			if let Some(idea) = self.pop_ideas.get_mut(i) {
				idea.drift_toward(&target, rate);
				// Tiny noise to prevent perfect convergence.
				for d in 0..self.dim_count {
					let current = idea.inner.get_by_index(d);
					let noised = (current + rng.random_range(-0.001..0.001)).clamp(0.0, 1.0);
					idea.inner.set_by_index(d, noised);
				}
			}
		}

		// Enforce capacity at each location.
		for &loc in adjacency.keys() {
			let capacity = Self::idea_capacity(loc, pops);
			for &PopIdx(i) in pops.pops_at(loc) {
				if let Some(idea) = self.pop_ideas.get_mut(i as usize) {
					idea.enforce_capacity(capacity);
				}
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use imperium_core::{CultureId, ReligionId};
	use rand::SeedableRng;
	use slotmap::SlotMap;

	fn setup() -> (IdeaEngine, PopStorage, LocationId, LocationId) {
		let dim_count = 8;
		let mut engine = IdeaEngine::new(dim_count);
		let mut rng = rand::rngs::SmallRng::seed_from_u64(42);

		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let paris = locs.insert(());
		let lyon = locs.insert(());

		let mut cultures: SlotMap<CultureId, ()> = SlotMap::with_key();
		let french = cultures.insert(());

		let mut religions: SlotMap<ReligionId, ()> = SlotMap::with_key();
		let catholic = religions.insert(());

		let mut pops = PopStorage::new();

		// Paris: scholar pop + farmers
		let base = IdeaVector::medieval_default(dim_count);

		engine.init_pop(&base, &mut rng);
		pops.add(paris, french, catholic, JobType::Priest, 500);

		engine.init_pop(&base, &mut rng);
		pops.add(paris, french, catholic, JobType::Farmer, 5000);

		// Lyon: just farmers (low idea capacity)
		engine.init_pop(&base, &mut rng);
		pops.add(lyon, french, catholic, JobType::Farmer, 3000);

		(engine, pops, paris, lyon)
	}

	#[test]
	fn capacity_varies_with_scholars() {
		let (_, pops, paris, lyon) = setup();
		let paris_cap = IdeaEngine::idea_capacity(paris, &pops);
		let lyon_cap = IdeaEngine::idea_capacity(lyon, &pops);

		assert!(
			paris_cap > lyon_cap,
			"paris (has scholars) should have higher capacity: {paris_cap} vs {lyon_cap}"
		);
	}

	#[test]
	fn location_average_works() {
		let (engine, pops, paris, _) = setup();
		let avg = engine.location_average(paris, &pops);
		assert!(avg.is_some());
	}

	#[test]
	fn enforce_capacity_limits_norm() {
		let mut v = IdeaVector::new(8);
		for i in 0..8 {
			v.inner.set_by_index(i, 0.9);
		}
		v.enforce_capacity(1.0);
		assert!(v.l2_norm() <= 1.01);
	}
}
