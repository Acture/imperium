use std::collections::HashMap;

use imperium_core::LocationId;
use serde::{Deserialize, Serialize};

use crate::recipe::BuildingKind;

/// A building at a location.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Building {
	pub kind: BuildingKind,
	pub level: u8,
	pub max_workers: u32,
	/// Efficiency bonus from building level (base 1.0, each level adds ~0.1).
	pub efficiency_bonus: f32,
}

impl Building {
	pub fn new(kind: impl Into<BuildingKind>, level: u8, max_workers: u32) -> Self {
		Self {
			kind: kind.into(),
			level,
			max_workers,
			efficiency_bonus: 1.0 + (level as f32 - 1.0) * 0.15,
		}
	}

	pub fn efficiency(&self) -> f32 {
		self.efficiency_bonus
	}
}

/// All buildings across all locations.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BuildingWorld {
	pub buildings: HashMap<LocationId, Vec<Building>>,
}

impl BuildingWorld {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn add_building(&mut self, loc: LocationId, building: Building) {
		self.buildings.entry(loc).or_default().push(building);
	}

	pub fn has_building(&self, loc: LocationId, kind: &str) -> bool {
		self.buildings
			.get(&loc)
			.is_some_and(|buildings| buildings.iter().any(|b| b.kind == kind))
	}

	pub fn get_building(&self, loc: LocationId, kind: &str) -> Option<&Building> {
		self.buildings
			.get(&loc)
			.and_then(|buildings| buildings.iter().find(|b| b.kind == kind))
	}

	/// Get building efficiency for a given building kind at a location.
	/// Returns 0.0 if the building doesn't exist.
	pub fn building_efficiency(&self, loc: LocationId, kind: &str) -> f32 {
		self.get_building(loc, kind)
			.map(|b| b.efficiency())
			.unwrap_or(0.0)
	}
}
