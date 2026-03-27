use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::army::ArmyWorld;
use crate::ids::{LocationId, PolityId};

/// A military front between two polities.
///
/// Fronts are auto-detected from army positions — they emerge when
/// armies of different polities are adjacent to each other's territory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Front {
	pub side_a: PolityId,
	pub side_b: PolityId,
	/// Pairs of adjacent (side_a location, side_b location) forming the front line.
	pub segments: Vec<(LocationId, LocationId)>,
}

/// Detects and tracks military fronts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FrontSystem {
	pub fronts: Vec<Front>,
}

impl FrontSystem {
	pub fn new() -> Self {
		Self::default()
	}

	/// Monthly: detect all active fronts from army positions.
	///
	/// A front exists between polity A and polity B when:
	/// - A has an army at location X
	/// - X is adjacent to location Y
	/// - Y is owned by B (or B has an army there)
	pub fn detect_fronts(
		&mut self,
		armies: &ArmyWorld,
		adjacency: &HashMap<LocationId, SmallVec<[LocationId; 6]>>,
		location_owner: &dyn Fn(LocationId) -> Option<PolityId>,
	) {
		self.fronts.clear();

		// Build map: location → set of polities with armies there.
		let mut army_presence: HashMap<LocationId, Vec<PolityId>> = HashMap::new();
		for (_, army) in &armies.armies {
			if !army.is_moving() {
				army_presence
					.entry(army.location)
					.or_default()
					.push(army.owner);
			}
		}

		// Deduplicate polities per location.
		for polities in army_presence.values_mut() {
			polities.sort();
			polities.dedup();
		}

		// Detect front segments.
		let mut front_map: HashMap<(PolityId, PolityId), Vec<(LocationId, LocationId)>> =
			HashMap::new();

		for (&loc, polities) in &army_presence {
			if let Some(neighbors) = adjacency.get(&loc) {
				for &neighbor in neighbors {
					let neighbor_owner = location_owner(neighbor);
					let neighbor_polities = army_presence.get(&neighbor);

					for &army_polity in polities {
						// Check if neighbor is enemy territory or has enemy armies.
						let is_enemy_territory =
							neighbor_owner.is_some_and(|owner| owner != army_polity);
						let has_enemy_army = neighbor_polities
							.map(|ps| ps.iter().any(|&p| p != army_polity))
							.unwrap_or(false);

						if is_enemy_territory || has_enemy_army {
							let enemy = if has_enemy_army {
								neighbor_polities
									.unwrap()
									.iter()
									.find(|&&p| p != army_polity)
									.copied()
									.unwrap_or_else(|| neighbor_owner.unwrap())
							} else {
								neighbor_owner.unwrap()
							};

							// Normalize key so (A,B) == (B,A).
							let key = if army_polity < enemy {
								(army_polity, enemy)
							} else {
								(enemy, army_polity)
							};

							let segment = if army_polity < enemy {
								(loc, neighbor)
							} else {
								(neighbor, loc)
							};

							let segments = front_map.entry(key).or_default();
							if !segments.contains(&segment) {
								segments.push(segment);
							}
						}
					}
				}
			}
		}

		// Convert to Front structs.
		for ((side_a, side_b), segments) in front_map {
			self.fronts.push(Front {
				side_a,
				side_b,
				segments,
			});
		}
	}

	/// Check if two polities have an active front.
	pub fn has_front(&self, a: PolityId, b: PolityId) -> bool {
		self.fronts.iter().any(|f| {
			(f.side_a == a && f.side_b == b) || (f.side_a == b && f.side_b == a)
		})
	}

	/// Get total front segments between two polities.
	pub fn front_length(&self, a: PolityId, b: PolityId) -> usize {
		self.fronts
			.iter()
			.filter(|f| {
				(f.side_a == a && f.side_b == b) || (f.side_a == b && f.side_b == a)
			})
			.map(|f| f.segments.len())
			.sum()
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::army::ArmyWorld;
	use slotmap::SlotMap;
	use smallvec::smallvec;

	#[test]
	fn front_detected_between_adjacent_armies() {
		let mut polities: SlotMap<PolityId, ()> = SlotMap::with_key();
		let france = polities.insert(());
		let england = polities.insert(());

		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let paris = locs.insert(());
		let calais = locs.insert(());

		let mut adj: HashMap<LocationId, SmallVec<[LocationId; 6]>> = HashMap::new();
		adj.insert(paris, smallvec![calais]);
		adj.insert(calais, smallvec![paris]);

		let mut armies = ArmyWorld::new();
		armies.create_army("French Army", france, paris, 5000, 0);
		armies.create_army("English Army", england, calais, 5000, 0);

		let owners: HashMap<LocationId, PolityId> =
			[(paris, france), (calais, england)].into();

		let mut fronts = FrontSystem::new();
		fronts.detect_fronts(&armies, &adj, &|loc| owners.get(&loc).copied());

		assert!(fronts.has_front(france, england));
		assert!(fronts.front_length(france, england) > 0);
	}

	#[test]
	fn no_front_without_armies() {
		let mut polities: SlotMap<PolityId, ()> = SlotMap::with_key();
		let france = polities.insert(());
		let england = polities.insert(());

		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let paris = locs.insert(());
		let calais = locs.insert(());

		let mut adj: HashMap<LocationId, SmallVec<[LocationId; 6]>> = HashMap::new();
		adj.insert(paris, smallvec![calais]);
		adj.insert(calais, smallvec![paris]);

		let armies = ArmyWorld::new(); // no armies
		let owners: HashMap<LocationId, PolityId> =
			[(paris, france), (calais, england)].into();

		let mut fronts = FrontSystem::new();
		fronts.detect_fronts(&armies, &adj, &|loc| owners.get(&loc).copied());

		assert!(!fronts.has_front(france, england));
	}

	#[test]
	fn no_front_between_allies() {
		let mut polities: SlotMap<PolityId, ()> = SlotMap::with_key();
		let france = polities.insert(());

		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let paris = locs.insert(());
		let lyon = locs.insert(());

		let mut adj: HashMap<LocationId, SmallVec<[LocationId; 6]>> = HashMap::new();
		adj.insert(paris, smallvec![lyon]);
		adj.insert(lyon, smallvec![paris]);

		let mut armies = ArmyWorld::new();
		armies.create_army("Army A", france, paris, 5000, 0);
		armies.create_army("Army B", france, lyon, 3000, 0);

		let owners: HashMap<LocationId, PolityId> =
			[(paris, france), (lyon, france)].into();

		let mut fronts = FrontSystem::new();
		fronts.detect_fronts(&armies, &adj, &|loc| owners.get(&loc).copied());

		assert!(fronts.fronts.is_empty());
	}
}
