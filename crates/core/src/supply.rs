use std::collections::{BinaryHeap, HashMap, HashSet};
use std::cmp::Ordering;

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::ids::LocationId;

/// BFS entry for supply propagation.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SupplyEntry {
	supply: f32,
	loc: LocationId,
}

impl Eq for SupplyEntry {}

impl PartialOrd for SupplyEntry {
	fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
		Some(self.cmp(other))
	}
}

impl Ord for SupplyEntry {
	fn cmp(&self, other: &Self) -> Ordering {
		self.supply
			.partial_cmp(&other.supply)
			.unwrap_or(Ordering::Equal)
	}
}

/// Terrain-based supply decay factor (0.0–1.0, higher = better supply throughput).
pub fn terrain_supply_decay(terrain: &str) -> f32 {
	match terrain {
		"Plains" => 0.95,
		"Coast" => 0.93,
		"Hills" => 0.85,
		"Forest" => 0.88,
		"Desert" => 0.70,
		"Marsh" => 0.75,
		"Mountains" => 0.65,
		"Jungle" => 0.70,
		"Arctic" => 0.60,
		_ => 0.80,
	}
}

/// Tracks per-location supply availability for a polity's forces.
///
/// Supply propagates from grain-producing locations along friendly-controlled
/// paths, decaying with distance and terrain difficulty.
/// Supply lines can be cut by enemy control of intermediate locations.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SupplySystem {
	/// Per-location supply level 0.0–1.0.
	pub supply: HashMap<LocationId, f32>,
}

impl SupplySystem {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn get(&self, loc: LocationId) -> f32 {
		self.supply.get(&loc).copied().unwrap_or(0.0)
	}

	/// Monthly: recompute supply network.
	///
	/// `grain_sources`: locations that produce grain, with production amount.
	/// `friendly_locations`: locations controlled by this polity (supply can flow through).
	/// `adjacency`: geographic adjacency graph.
	/// `terrain_fn`: returns terrain name for decay calculation.
	pub fn monthly_propagate(
		&mut self,
		grain_sources: &[(LocationId, f32)],
		friendly_locations: &HashSet<LocationId>,
		adjacency: &HashMap<LocationId, SmallVec<[LocationId; 6]>>,
		terrain_fn: &dyn Fn(LocationId) -> &'static str,
	) {
		// Reset all friendly locations to 0.
		for &loc in friendly_locations {
			self.supply.insert(loc, 0.0);
		}

		// Multi-source BFS: each grain source injects supply proportional to production.
		let mut heap = BinaryHeap::new();
		for &(loc, production) in grain_sources {
			if friendly_locations.contains(&loc) {
				let initial = (production / 10.0).min(1.0); // normalize: 10+ grain = full supply
				if initial > self.get(loc) {
					self.supply.insert(loc, initial);
					heap.push(SupplyEntry {
						supply: initial,
						loc,
					});
				}
			}
		}

		// Propagate outward along friendly paths.
		while let Some(entry) = heap.pop() {
			if entry.supply < self.get(entry.loc) {
				continue;
			}

			if let Some(neighbors) = adjacency.get(&entry.loc) {
				for &neighbor in neighbors {
					// Supply only flows through friendly territory.
					if !friendly_locations.contains(&neighbor) {
						continue;
					}

					let decay = terrain_supply_decay(terrain_fn(neighbor));
					let new_supply = entry.supply * decay;

					if new_supply > self.get(neighbor) && new_supply > 0.05 {
						self.supply.insert(neighbor, new_supply);
						heap.push(SupplyEntry {
							supply: new_supply,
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
	fn grain_source_has_supply() {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(());

		let mut system = SupplySystem::new();
		let friendly: HashSet<LocationId> = [a].into();
		let adj = HashMap::new();

		system.monthly_propagate(&[(a, 10.0)], &friendly, &adj, &|_| "Plains");
		assert!(system.get(a) > 0.9);
	}

	#[test]
	fn supply_decays_with_distance() {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(());
		let b = locs.insert(());
		let c = locs.insert(());

		let mut adj: HashMap<LocationId, SmallVec<[LocationId; 6]>> = HashMap::new();
		adj.insert(a, smallvec![b]);
		adj.insert(b, smallvec![a, c]);
		adj.insert(c, smallvec![b]);

		let friendly: HashSet<LocationId> = [a, b, c].into();
		let mut system = SupplySystem::new();

		system.monthly_propagate(&[(a, 10.0)], &friendly, &adj, &|_| "Plains");

		assert!(system.get(a) > system.get(b));
		assert!(system.get(b) > system.get(c));
	}

	#[test]
	fn enemy_territory_cuts_supply() {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(());
		let b = locs.insert(()); // enemy controlled
		let c = locs.insert(());

		let mut adj: HashMap<LocationId, SmallVec<[LocationId; 6]>> = HashMap::new();
		adj.insert(a, smallvec![b]);
		adj.insert(b, smallvec![a, c]);
		adj.insert(c, smallvec![b]);

		// b is NOT friendly → supply can't reach c.
		let friendly: HashSet<LocationId> = [a, c].into();
		let mut system = SupplySystem::new();

		system.monthly_propagate(&[(a, 10.0)], &friendly, &adj, &|_| "Plains");

		assert!(system.get(a) > 0.9);
		assert!((system.get(c) - 0.0).abs() < 0.001, "c should have no supply (cut off)");
	}

	#[test]
	fn harsh_terrain_reduces_supply() {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(());
		let b_plains = locs.insert(());
		let b_mountain = locs.insert(());

		let mut adj: HashMap<LocationId, SmallVec<[LocationId; 6]>> = HashMap::new();
		adj.insert(a, smallvec![b_plains, b_mountain]);
		adj.insert(b_plains, smallvec![a]);
		adj.insert(b_mountain, smallvec![a]);

		let friendly: HashSet<LocationId> = [a, b_plains, b_mountain].into();
		let mut system = SupplySystem::new();

		system.monthly_propagate(
			&[(a, 10.0)],
			&friendly,
			&adj,
			&|loc| {
				if loc == b_mountain { "Mountains" } else { "Plains" }
			},
		);

		assert!(
			system.get(b_plains) > system.get(b_mountain),
			"mountains should have less supply: plains={}, mountains={}",
			system.get(b_plains), system.get(b_mountain)
		);
	}
}
