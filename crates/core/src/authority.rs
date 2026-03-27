use std::collections::{BinaryHeap, HashMap, HashSet};
use std::cmp::Ordering;

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::ids::LocationId;

/// Wrapper for f32 to use in BinaryHeap (max-heap by authority).
#[derive(Debug, Clone, Copy, PartialEq)]
struct AuthEntry {
	authority: f32,
	loc: LocationId,
}

impl Eq for AuthEntry {}

impl PartialOrd for AuthEntry {
	fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
		Some(self.cmp(other))
	}
}

impl Ord for AuthEntry {
	fn cmp(&self, other: &Self) -> Ordering {
		self.authority
			.partial_cmp(&other.authority)
			.unwrap_or(Ordering::Equal)
	}
}

/// Tracks per-location control authority for all polities.
///
/// Authority propagates from each polity's capital outward along the
/// adjacency graph, decaying at each edge based on governance type,
/// infrastructure, and cultural distance.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuthoritySystem {
	/// Per-location control authority 0.0–1.0.
	pub authority: HashMap<LocationId, f32>,
}

impl AuthoritySystem {
	pub fn new() -> Self {
		Self::default()
	}

	/// Get control authority at a location (0.0 if unknown).
	pub fn get(&self, loc: LocationId) -> f32 {
		self.authority.get(&loc).copied().unwrap_or(0.0)
	}

	/// Monthly: recompute control authority from capital outward.
	///
	/// Uses Dijkstra-like max-product-path algorithm:
	/// each location's authority = max over all paths from capital of
	/// the product of decay factors along the path.
	///
	/// `capital`: source location (authority = 1.0).
	/// `owned_locations`: all locations this polity owns.
	/// `adjacency`: geographic adjacency graph.
	/// `decay_fn(from, to)`: returns 0.0–1.0 decay factor for this edge.
	///   Higher = better control transmission. Depends on governance type,
	///   infrastructure, cultural distance, etc.
	pub fn monthly_propagate(
		&mut self,
		capital: LocationId,
		owned_locations: &[LocationId],
		adjacency: &HashMap<LocationId, SmallVec<[LocationId; 6]>>,
		decay_fn: &dyn Fn(LocationId, LocationId) -> f32,
	) {
		let owned_set: HashSet<LocationId> = owned_locations.iter().copied().collect();

		// Reset all owned locations to 0.
		for &loc in owned_locations {
			self.authority.insert(loc, 0.0);
		}

		// Capital always has full authority.
		if !owned_set.contains(&capital) {
			return;
		}
		self.authority.insert(capital, 1.0);

		// Max-product-path via priority queue (highest authority first).
		let mut heap = BinaryHeap::new();
		heap.push(AuthEntry {
			authority: 1.0,
			loc: capital,
		});

		while let Some(entry) = heap.pop() {
			// Skip if we already found a better path.
			if entry.authority < self.get(entry.loc) {
				continue;
			}

			if let Some(neighbors) = adjacency.get(&entry.loc) {
				for &neighbor in neighbors {
					if !owned_set.contains(&neighbor) {
						continue;
					}

					let decay = decay_fn(entry.loc, neighbor);
					let new_auth = entry.authority * decay;

					if new_auth > self.get(neighbor) {
						self.authority.insert(neighbor, new_auth);
						heap.push(AuthEntry {
							authority: new_auth,
							loc: neighbor,
						});
					}
				}
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use slotmap::SlotMap;
	use smallvec::smallvec;

	#[test]
	fn capital_has_full_authority() {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let capital = locs.insert(());

		let mut auth = AuthoritySystem::new();
		let adj = HashMap::new();

		auth.monthly_propagate(capital, &[capital], &adj, &|_, _| 0.9);
		assert!((auth.get(capital) - 1.0).abs() < 0.001);
	}

	#[test]
	fn authority_decays_with_distance() {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(());
		let b = locs.insert(());
		let c = locs.insert(());

		let mut adj: HashMap<LocationId, SmallVec<[LocationId; 6]>> = HashMap::new();
		adj.insert(a, smallvec![b]);
		adj.insert(b, smallvec![a, c]);
		adj.insert(c, smallvec![b]);

		let mut auth = AuthoritySystem::new();
		auth.monthly_propagate(a, &[a, b, c], &adj, &|_, _| 0.8);

		assert!((auth.get(a) - 1.0).abs() < 0.001);
		assert!((auth.get(b) - 0.8).abs() < 0.001);
		assert!((auth.get(c) - 0.64).abs() < 0.001); // 0.8 × 0.8
	}

	#[test]
	fn best_path_wins() {
		// Diamond: A→B→D and A→C→D, with different decay factors.
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(());
		let b = locs.insert(());
		let c = locs.insert(());
		let d = locs.insert(());

		let mut adj: HashMap<LocationId, SmallVec<[LocationId; 6]>> = HashMap::new();
		adj.insert(a, smallvec![b, c]);
		adj.insert(b, smallvec![a, d]);
		adj.insert(c, smallvec![a, d]);
		adj.insert(d, smallvec![b, c]);

		let mut auth = AuthoritySystem::new();
		// B path: 0.9 × 0.9 = 0.81. C path: 0.5 × 0.5 = 0.25.
		auth.monthly_propagate(a, &[a, b, c, d], &adj, &|from, to| {
			if (from == b && to == d) || (from == a && to == b) {
				0.9
			} else {
				0.5
			}
		});

		assert!(auth.get(d) > 0.8, "should take best path: {}", auth.get(d));
	}

	#[test]
	fn foreign_locations_excluded() {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(());
		let b = locs.insert(());
		let foreign = locs.insert(());

		let mut adj: HashMap<LocationId, SmallVec<[LocationId; 6]>> = HashMap::new();
		adj.insert(a, smallvec![b, foreign]);
		adj.insert(b, smallvec![a]);
		adj.insert(foreign, smallvec![a]);

		let mut auth = AuthoritySystem::new();
		// Only a and b are owned.
		auth.monthly_propagate(a, &[a, b], &adj, &|_, _| 0.9);

		assert!((auth.get(a) - 1.0).abs() < 0.001);
		assert!((auth.get(b) - 0.9).abs() < 0.001);
		assert!((auth.get(foreign) - 0.0).abs() < 0.001);
	}
}
