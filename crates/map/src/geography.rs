use std::collections::HashMap;

use imperium_core::{LocationId, PolityId};
use serde::{Deserialize, Serialize};
use slotmap::SlotMap;
use smallvec::SmallVec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Terrain {
	Plains,
	Hills,
	Mountains,
	Forest,
	Desert,
	Marsh,
	Jungle,
	Arctic,
	Coast,
	Ocean,
}

/// Atomic geographic unit — the smallest indivisible point on the map.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Location {
	pub terrain: Terrain,
	pub position: (f32, f32),
	/// Political owner (None = unclaimed/terra incognita).
	pub owner: Option<PolityId>,
	/// Military controller (may differ from owner during war).
	pub controller: Option<PolityId>,
	/// Base economic values.
	pub base_tax: f32,
	pub base_production: f32,
	pub base_manpower: f32,
}

impl Location {
	pub fn new(terrain: Terrain, position: (f32, f32)) -> Self {
		Self {
			terrain,
			position,
			owner: None,
			controller: None,
			base_tax: 1.0,
			base_production: 1.0,
			base_manpower: 1.0,
		}
	}

	pub fn with_owner(mut self, owner: PolityId) -> Self {
		self.owner = Some(owner);
		self.controller = Some(owner);
		self
	}

	pub fn with_dev(mut self, tax: f32, production: f32, manpower: f32) -> Self {
		self.base_tax = tax;
		self.base_production = production;
		self.base_manpower = manpower;
		self
	}

	pub fn total_dev(&self) -> f32 {
		self.base_tax + self.base_production + self.base_manpower
	}
}

/// The physical world: locations and their spatial relationships.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Geography {
	pub locations: SlotMap<LocationId, Location>,
	pub adjacency: HashMap<LocationId, SmallVec<[LocationId; 6]>>,
}

impl Geography {
	pub fn new() -> Self {
		Self {
			locations: SlotMap::with_key(),
			adjacency: HashMap::new(),
		}
	}

	/// Create a new location and return its ID.
	pub fn create_location(&mut self, location: Location) -> LocationId {
		let id = self.locations.insert(location);
		self.adjacency.entry(id).or_default();
		id
	}

	/// Add a bidirectional adjacency between two locations.
	pub fn add_adjacency(&mut self, a: LocationId, b: LocationId) {
		let adj_a = self.adjacency.entry(a).or_default();
		if !adj_a.contains(&b) {
			adj_a.push(b);
		}
		let adj_b = self.adjacency.entry(b).or_default();
		if !adj_b.contains(&a) {
			adj_b.push(a);
		}
	}

	/// Transfer political ownership of a location.
	pub fn transfer_ownership(&mut self, loc: LocationId, new_owner: PolityId) {
		if let Some(location) = self.locations.get_mut(loc) {
			location.owner = Some(new_owner);
			location.controller = Some(new_owner);
		}
	}

	/// Set military controller (e.g., during occupation).
	pub fn set_controller(&mut self, loc: LocationId, controller: PolityId) {
		if let Some(location) = self.locations.get_mut(loc) {
			location.controller = Some(controller);
		}
	}

	/// Get all neighbors of a location.
	pub fn neighbors(&self, loc: LocationId) -> &[LocationId] {
		self.adjacency
			.get(&loc)
			.map(|v| v.as_slice())
			.unwrap_or(&[])
	}

	/// Get all locations owned by a country.
	pub fn locations_owned_by(&self, country: PolityId) -> Vec<LocationId> {
		self.locations
			.iter()
			.filter(|(_, loc)| loc.owner == Some(country))
			.map(|(id, _)| id)
			.collect()
	}
}

impl Default for Geography {
	fn default() -> Self {
		Self::new()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn setup_geo() -> (Geography, LocationId, LocationId, LocationId) {
		let mut geo = Geography::new();
		let a = geo.create_location(Location::new(Terrain::Plains, (0.0, 0.0)));
		let b = geo.create_location(Location::new(Terrain::Hills, (1.0, 0.0)));
		let c = geo.create_location(Location::new(Terrain::Forest, (0.0, 1.0)));
		geo.add_adjacency(a, b);
		geo.add_adjacency(a, c);
		(geo, a, b, c)
	}

	#[test]
	fn adjacency_is_bidirectional() {
		let (geo, a, b, _) = setup_geo();
		assert!(geo.neighbors(a).contains(&b));
		assert!(geo.neighbors(b).contains(&a));
	}

	#[test]
	fn no_duplicate_adjacency() {
		let (mut geo, a, b, _) = setup_geo();
		geo.add_adjacency(a, b); // duplicate
		assert_eq!(
			geo.neighbors(a).iter().filter(|&&n| n == b).count(),
			1
		);
	}

	#[test]
	fn transfer_ownership() {
		let (mut geo, a, _, _) = setup_geo();
		let mut country_map: SlotMap<PolityId, ()> = SlotMap::with_key();
		let france = country_map.insert(());

		geo.transfer_ownership(a, france);
		assert_eq!(geo.locations[a].owner, Some(france));
		assert_eq!(geo.locations[a].controller, Some(france));
	}

	#[test]
	fn occupation_differs_from_ownership() {
		let mut country_map: SlotMap<PolityId, ()> = SlotMap::with_key();
		let france = country_map.insert(());
		let england = country_map.insert(());

		let (mut geo, a, _, _) = setup_geo();
		geo.transfer_ownership(a, france);
		geo.set_controller(a, england);

		assert_eq!(geo.locations[a].owner, Some(france));
		assert_eq!(geo.locations[a].controller, Some(england));
	}
}
