use std::collections::{BinaryHeap, HashMap, HashSet};
use std::cmp::Ordering;

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::ids::LocationId;

/// Types of authority that can coexist at a location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AuthorityType {
	/// Secular administrative control (from polity capital).
	Secular,
	/// Religious authority (from religion head's seat).
	Religious,
	/// Military control (from garrison/command centers).
	Military,
}

/// Wrapper for BinaryHeap ordering.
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

/// Tracks per-(location, authority_type) control values.
///
/// Multiple authority types coexist at each location:
/// - Secular: from polity capital, decay by governance type
/// - Religious: from religion head's seat, decay by doctrine distance
/// - Military: from garrison locations, decay by supply lines
///
/// Conflict between authority types drives events (investiture controversy,
/// military coups, theocratic independence).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuthoritySystem {
	pub authority: HashMap<(LocationId, AuthorityType), f32>,
}

impl AuthoritySystem {
	pub fn new() -> Self {
		Self::default()
	}

	/// Get authority of a specific type at a location (0.0 if unknown).
	pub fn get(&self, loc: LocationId, auth_type: AuthorityType) -> f32 {
		self.authority.get(&(loc, auth_type)).copied().unwrap_or(0.0)
	}

	/// Get the dominant authority type at a location.
	pub fn dominant_type(&self, loc: LocationId) -> Option<AuthorityType> {
		[AuthorityType::Secular, AuthorityType::Religious, AuthorityType::Military]
			.into_iter()
			.max_by(|a, b| {
				self.get(loc, *a)
					.partial_cmp(&self.get(loc, *b))
					.unwrap_or(Ordering::Equal)
			})
			.filter(|t| self.get(loc, *t) > 0.0)
	}

	/// Monthly: propagate a specific authority type from source outward.
	///
	/// Uses max-product-path (Dijkstra-like) algorithm.
	pub fn monthly_propagate(
		&mut self,
		auth_type: AuthorityType,
		source: LocationId,
		locations: &[LocationId],
		adjacency: &HashMap<LocationId, SmallVec<[LocationId; 6]>>,
		decay_fn: &dyn Fn(LocationId, LocationId) -> f32,
	) {
		let loc_set: HashSet<LocationId> = locations.iter().copied().collect();

		// Reset this authority type for all given locations.
		for &loc in locations {
			self.authority.insert((loc, auth_type), 0.0);
		}

		if !loc_set.contains(&source) {
			return;
		}
		self.authority.insert((source, auth_type), 1.0);

		let mut heap = BinaryHeap::new();
		heap.push(AuthEntry {
			authority: 1.0,
			loc: source,
		});

		while let Some(entry) = heap.pop() {
			if entry.authority < self.get(entry.loc, auth_type) {
				continue;
			}

			if let Some(neighbors) = adjacency.get(&entry.loc) {
				for &neighbor in neighbors {
					if !loc_set.contains(&neighbor) {
						continue;
					}

					let decay = decay_fn(entry.loc, neighbor);
					let new_auth = entry.authority * decay;

					if new_auth > self.get(neighbor, auth_type) {
						self.authority.insert((neighbor, auth_type), new_auth);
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

		auth.monthly_propagate(AuthorityType::Secular, capital, &[capital], &adj, &|_, _| 0.9);
		assert!((auth.get(capital, AuthorityType::Secular) - 1.0).abs() < 0.001);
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
		auth.monthly_propagate(AuthorityType::Secular, a, &[a, b, c], &adj, &|_, _| 0.8);

		assert!((auth.get(a, AuthorityType::Secular) - 1.0).abs() < 0.001);
		assert!((auth.get(b, AuthorityType::Secular) - 0.8).abs() < 0.001);
		assert!((auth.get(c, AuthorityType::Secular) - 0.64).abs() < 0.001);
	}

	#[test]
	fn best_path_wins() {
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
		auth.monthly_propagate(AuthorityType::Secular, a, &[a, b, c, d], &adj, &|from, to| {
			if (from == b && to == d) || (from == a && to == b) {
				0.9
			} else {
				0.5
			}
		});

		assert!(auth.get(d, AuthorityType::Secular) > 0.8);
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
		auth.monthly_propagate(AuthorityType::Secular, a, &[a, b], &adj, &|_, _| 0.9);

		assert!((auth.get(a, AuthorityType::Secular) - 1.0).abs() < 0.001);
		assert!((auth.get(b, AuthorityType::Secular) - 0.9).abs() < 0.001);
		assert!((auth.get(foreign, AuthorityType::Secular) - 0.0).abs() < 0.001);
	}

	#[test]
	fn multiple_authority_types_coexist() {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(());
		let b = locs.insert(());

		let mut adj: HashMap<LocationId, SmallVec<[LocationId; 6]>> = HashMap::new();
		adj.insert(a, smallvec![b]);
		adj.insert(b, smallvec![a]);

		let mut auth = AuthoritySystem::new();

		// Secular from a (strong)
		auth.monthly_propagate(AuthorityType::Secular, a, &[a, b], &adj, &|_, _| 0.9);
		// Religious from b (weaker)
		auth.monthly_propagate(AuthorityType::Religious, b, &[a, b], &adj, &|_, _| 0.7);

		// At location a: secular=1.0, religious=0.7
		assert!((auth.get(a, AuthorityType::Secular) - 1.0).abs() < 0.001);
		assert!((auth.get(a, AuthorityType::Religious) - 0.7).abs() < 0.001);

		// At location b: secular=0.9, religious=1.0
		assert!((auth.get(b, AuthorityType::Secular) - 0.9).abs() < 0.001);
		assert!((auth.get(b, AuthorityType::Religious) - 1.0).abs() < 0.001);

		// Dominant type
		assert_eq!(auth.dominant_type(a), Some(AuthorityType::Secular));
		assert_eq!(auth.dominant_type(b), Some(AuthorityType::Religious));
	}
}
