use imperium_core::PolityId;
use serde::{Deserialize, Serialize};

use crate::admin::{AdminTier, AdminWorld};
use crate::geography::Geography;

/// Top-level world: combines geography and administration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct World {
	pub geo: Geography,
	pub admin: AdminWorld,
}

impl World {
	pub fn new() -> Self {
		Self {
			geo: Geography::new(),
			admin: AdminWorld::new(),
		}
	}

	/// Register a country's administrative system with its tier definitions.
	pub fn register_admin_system(&mut self, country: PolityId, tiers: Vec<AdminTier>) {
		self.admin.create_system(country, tiers);
	}

	/// Recalculate all dirty admin caches.
	pub fn recalculate_caches(&mut self) {
		self.admin.recalculate_all_dirty(&self.geo);
	}
}

impl Default for World {
	fn default() -> Self {
		Self::new()
	}
}
