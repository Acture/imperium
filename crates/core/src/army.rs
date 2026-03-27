use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use slotmap::SlotMap;

use crate::ids::{ArmyId, CharacterId, LocationId, PolityId};

/// Movement cost in days for each terrain type.
pub fn terrain_movement_days(terrain: &str) -> u8 {
	match terrain {
		"Plains" => 3,
		"Coast" => 3,
		"Hills" => 5,
		"Forest" => 5,
		"Desert" => 6,
		"Marsh" => 7,
		"Mountains" => 8,
		"Jungle" => 7,
		"Arctic" => 8,
		_ => 4,
	}
}

/// Terrain attrition rate (daily, base).
pub fn terrain_attrition(terrain: &str) -> f32 {
	match terrain {
		"Mountains" => 0.002,
		"Desert" => 0.003,
		"Marsh" => 0.002,
		"Arctic" => 0.003,
		"Jungle" => 0.002,
		_ => 0.0,
	}
}

/// A military unit that can move, fight, and consume supplies.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Army {
	pub name: String,
	pub owner: PolityId,
	pub commander: Option<CharacterId>,
	pub location: LocationId,

	// Composition
	pub infantry: u32,
	pub cavalry: u32,

	// State
	pub morale: f32,
	pub supply_level: f32,
	pub organization: f32,

	// Movement
	pub movement_target: Option<LocationId>,
	pub movement_progress: f32,
	pub movement_days: u8,
}

impl Army {
	pub fn new(
		name: impl Into<String>,
		owner: PolityId,
		location: LocationId,
		infantry: u32,
		cavalry: u32,
	) -> Self {
		Self {
			name: name.into(),
			owner,
			commander: None,
			location,
			infantry,
			cavalry,
			morale: 1.0,
			supply_level: 1.0,
			organization: 1.0,
			movement_target: None,
			movement_progress: 0.0,
			movement_days: 0,
		}
	}

	pub fn total_strength(&self) -> u32 {
		self.infantry + self.cavalry
	}

	pub fn is_moving(&self) -> bool {
		self.movement_target.is_some()
	}

	/// Start moving toward a target location.
	pub fn order_move(&mut self, target: LocationId, days: u8) {
		self.movement_target = Some(target);
		self.movement_progress = 0.0;
		self.movement_days = days;
	}

	/// Daily: advance movement. Returns true if arrived.
	pub fn daily_movement(&mut self) -> bool {
		if self.movement_target.is_none() || self.movement_days == 0 {
			return false;
		}
		self.movement_progress += 1.0 / self.movement_days as f32;
		if self.movement_progress >= 1.0 {
			self.location = self.movement_target.take().unwrap();
			self.movement_progress = 0.0;
			self.movement_days = 0;
			true
		} else {
			false
		}
	}

	/// Daily: consume supply and apply attrition if low.
	/// `local_supply`: supply availability at current location (0.0–1.0).
	/// Returns number of casualties from attrition.
	pub fn daily_supply_and_attrition(
		&mut self,
		local_supply: f32,
		terrain_attrition_rate: f32,
	) -> u32 {
		let strength = self.total_strength() as f32;
		if strength < 1.0 {
			return 0;
		}

		// Resupply from local supply. Higher supply = more food available.
		let resupply = local_supply * 0.15;
		// Consumption proportional to army size (normalized so ~10000 troops balance at supply=1.0).
		let consumption = (strength / 10000.0) * 0.15;
		self.supply_level = (self.supply_level + resupply - consumption).clamp(0.0, 1.0);

		let mut casualties = 0u32;

		// Supply attrition: low supply → troops starve.
		if self.supply_level < 0.3 {
			let rate = (0.3 - self.supply_level) * 0.01;
			let losses = (strength * rate).ceil() as u32;
			casualties += losses;
			self.morale = (self.morale - 0.005).max(0.0);
		}

		// Terrain attrition.
		if terrain_attrition_rate > 0.0 {
			let losses = (strength * terrain_attrition_rate).ceil() as u32;
			casualties += losses;
		}

		// Apply casualties (infantry first, then cavalry).
		if casualties > 0 {
			let inf_losses = casualties.min(self.infantry);
			self.infantry -= inf_losses;
			let remaining = casualties - inf_losses;
			self.cavalry = self.cavalry.saturating_sub(remaining);
		}

		casualties
	}
}

/// Manages all armies.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArmyWorld {
	pub armies: SlotMap<ArmyId, Army>,
}

impl ArmyWorld {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn create_army(
		&mut self,
		name: impl Into<String>,
		owner: PolityId,
		location: LocationId,
		infantry: u32,
		cavalry: u32,
	) -> ArmyId {
		self.armies.insert(Army::new(name, owner, location, infantry, cavalry))
	}

	/// Get all armies at a location.
	pub fn armies_at(&self, loc: LocationId) -> Vec<ArmyId> {
		self.armies
			.iter()
			.filter(|(_, a)| a.location == loc && !a.is_moving())
			.map(|(id, _)| id)
			.collect()
	}

	/// Get all armies owned by a polity.
	pub fn armies_of(&self, polity: PolityId) -> Vec<ArmyId> {
		self.armies
			.iter()
			.filter(|(_, a)| a.owner == polity)
			.map(|(id, _)| id)
			.collect()
	}

	/// Total military strength of a polity.
	pub fn total_strength_of(&self, polity: PolityId) -> u32 {
		self.armies
			.values()
			.filter(|a| a.owner == polity)
			.map(|a| a.total_strength())
			.sum()
	}

	/// Daily: advance all army movements. Returns list of (army_id, arrived_at).
	pub fn daily_movement(&mut self) -> Vec<(ArmyId, LocationId)> {
		let mut arrivals = Vec::new();
		for (id, army) in &mut self.armies {
			if army.daily_movement() {
				arrivals.push((id, army.location));
			}
		}
		arrivals
	}

	/// Remove armies that have been destroyed (0 strength).
	pub fn remove_destroyed(&mut self) -> Vec<(ArmyId, String)> {
		let destroyed: Vec<_> = self.armies
			.iter()
			.filter(|(_, a)| a.total_strength() == 0)
			.map(|(id, a)| (id, a.name.clone()))
			.collect();

		for (id, _) in &destroyed {
			self.armies.remove(*id);
		}

		destroyed
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use slotmap::SlotMap;

	fn setup() -> (PolityId, LocationId, LocationId) {
		let mut polities: SlotMap<PolityId, ()> = SlotMap::with_key();
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		(polities.insert(()), locs.insert(()), locs.insert(()))
	}

	#[test]
	fn create_and_query() {
		let (polity, loc_a, _loc_b) = setup();
		let mut world = ArmyWorld::new();

		let army = world.create_army("1st Legion", polity, loc_a, 5000, 1000);
		assert_eq!(world.armies[army].total_strength(), 6000);
		assert_eq!(world.armies_at(loc_a).len(), 1);
		assert_eq!(world.total_strength_of(polity), 6000);
	}

	#[test]
	fn movement() {
		let (polity, loc_a, loc_b) = setup();
		let mut world = ArmyWorld::new();

		let army = world.create_army("1st", polity, loc_a, 1000, 0);
		world.armies.get_mut(army).unwrap().order_move(loc_b, 3);

		// During movement, not at either location (is_moving = true).
		assert!(world.armies[army].is_moving());
		assert!(world.armies_at(loc_a).is_empty()); // moving armies excluded

		// Advance 3 days.
		world.daily_movement();
		world.daily_movement();
		let arrivals = world.daily_movement();

		assert_eq!(arrivals.len(), 1);
		assert_eq!(arrivals[0].1, loc_b);
		assert_eq!(world.armies[army].location, loc_b);
		assert!(!world.armies[army].is_moving());
	}

	#[test]
	fn supply_attrition() {
		let (polity, loc_a, _) = setup();
		let mut world = ArmyWorld::new();

		let army = world.create_army("Starving Army", polity, loc_a, 10000, 0);
		world.armies.get_mut(army).unwrap().supply_level = 0.0;

		let mut total_casualties = 0;
		for _ in 0..30 {
			total_casualties += world.armies[army].daily_supply_and_attrition(0.0, 0.0);
		}

		assert!(total_casualties > 0, "should have attrition casualties");
		assert!(world.armies[army].total_strength() < 10000);
		assert!(world.armies[army].morale < 1.0);
	}

	#[test]
	fn well_supplied_no_attrition() {
		let (polity, loc_a, _) = setup();
		let mut world = ArmyWorld::new();

		let army = world.create_army("Happy Army", polity, loc_a, 1000, 0);

		for _ in 0..30 {
			world.armies.get_mut(army).unwrap().daily_supply_and_attrition(1.0, 0.0);
		}

		assert_eq!(world.armies[army].total_strength(), 1000);
	}

	#[test]
	fn terrain_attrition() {
		let (polity, loc_a, _) = setup();
		let mut world = ArmyWorld::new();

		let army = world.create_army("Mountain Army", polity, loc_a, 10000, 0);

		let mut total = 0;
		for _ in 0..30 {
			total += world.armies.get_mut(army).unwrap().daily_supply_and_attrition(1.0, 0.002);
		}

		assert!(total > 0);
		assert!(world.armies[army].total_strength() < 10000);
	}

	#[test]
	fn destroyed_armies_removed() {
		let (polity, loc_a, _) = setup();
		let mut world = ArmyWorld::new();

		let army = world.create_army("Doomed", polity, loc_a, 1, 0);
		world.armies.get_mut(army).unwrap().infantry = 0;

		let destroyed = world.remove_destroyed();
		assert_eq!(destroyed.len(), 1);
		assert!(world.armies.get(army).is_none());
	}
}
