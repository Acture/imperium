use std::collections::HashMap;

use imperium_core::{LocationId, RecipeId};
use serde::{Deserialize, Serialize};

/// Craftsmanship level for a specific recipe at a specific location.
///
/// This represents centuries of accumulated expertise —
/// Damascus steel, Jingdezhen porcelain, Florentine textiles.
/// It's distinct from technology (which is national and binary "can/can't"):
/// craftsmanship is local and continuous ("how well").
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CraftsmanshipLevel {
	/// Current mastery. 0.0 = novice, 1.0 = legendary.
	/// Affects product quality → selling price × (1 + mastery).
	pub mastery: f32,
	/// How deep the tradition is. Proportional to Artisan pop continuity.
	/// If artisans leave/die, tradition_depth drops → mastery decays.
	pub tradition_depth: f32,
	/// Total production days accumulated (drives mastery growth).
	pub total_production_days: u32,
}

impl CraftsmanshipLevel {
	pub fn new() -> Self {
		Self {
			mastery: 0.0,
			tradition_depth: 0.0,
			total_production_days: 0,
		}
	}

	/// Record a day of production. Mastery grows logarithmically.
	pub fn daily_practice(&mut self, labor_units: f32) {
		self.total_production_days += 1;
		// Logarithmic growth: fast at first, asymptotic toward 1.0.
		let days = self.total_production_days as f32;
		let target = 1.0 - 1.0 / (1.0 + days * 0.002);
		// Smoothing rate — higher early on, lower as mastery increases.
		let rate = 0.01 * (1.0 - self.mastery * 0.8);
		self.mastery += (target - self.mastery) * rate;

		// Tradition deepens with labor.
		self.tradition_depth += labor_units * 0.0001;
		self.tradition_depth = self.tradition_depth.min(1.0);
	}

	/// Monthly decay check: if tradition is thin, mastery erodes.
	pub fn monthly_decay(&mut self, artisan_pop_at_location: u32) {
		// Tradition needs ongoing artisan presence to maintain.
		let artisan_factor = (artisan_pop_at_location as f32 / 1000.0).min(1.0);
		self.tradition_depth += (artisan_factor - self.tradition_depth) * 0.05;

		// If tradition is too thin, mastery starts to decay.
		if self.tradition_depth < 0.2 {
			let decay_rate = (0.2 - self.tradition_depth) * 0.01;
			self.mastery = (self.mastery - decay_rate).max(0.0);
		}
	}

	/// Quality multiplier for selling price.
	pub fn quality_multiplier(&self) -> f32 {
		1.0 + self.mastery
	}
}

impl Default for CraftsmanshipLevel {
	fn default() -> Self {
		Self::new()
	}
}

/// Global craftsmanship state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CraftsmanshipWorld {
	pub levels: HashMap<(LocationId, RecipeId), CraftsmanshipLevel>,
}

impl CraftsmanshipWorld {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn get_mastery(&self, loc: LocationId, recipe: RecipeId) -> f32 {
		self.levels
			.get(&(loc, recipe))
			.map(|c| c.mastery)
			.unwrap_or(0.0)
	}

	pub fn get_quality_mult(&self, loc: LocationId, recipe: RecipeId) -> f32 {
		self.levels
			.get(&(loc, recipe))
			.map(|c| c.quality_multiplier())
			.unwrap_or(1.0)
	}

	pub fn daily_practice(&mut self, loc: LocationId, recipe: RecipeId, labor: f32) {
		let level = self.levels.entry((loc, recipe)).or_default();
		level.daily_practice(labor);
	}

	pub fn monthly_decay_all(&mut self, artisan_pop_fn: impl Fn(LocationId) -> u32) {
		for (&(loc, _), level) in &mut self.levels {
			let artisan_pop = artisan_pop_fn(loc);
			level.monthly_decay(artisan_pop);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn mastery_grows_with_practice() {
		let mut level = CraftsmanshipLevel::new();
		assert!((level.mastery - 0.0).abs() < 0.001);

		// Simulate 1000 days of practice.
		for _ in 0..1000 {
			level.daily_practice(10.0);
		}

		assert!(level.mastery > 0.1, "mastery should grow, got {}", level.mastery);
		assert!(level.mastery < 0.8, "mastery shouldn't max out quickly");
	}

	#[test]
	fn mastery_growth_is_logarithmic() {
		let mut level = CraftsmanshipLevel::new();

		// First 500 days.
		for _ in 0..500 {
			level.daily_practice(10.0);
		}
		let mastery_at_500 = level.mastery;

		// Next 500 days.
		for _ in 0..500 {
			level.daily_practice(10.0);
		}
		let growth_first_half = mastery_at_500;
		let growth_second_half = level.mastery - mastery_at_500;

		assert!(
			growth_first_half > growth_second_half,
			"growth should slow down: first={growth_first_half}, second={growth_second_half}"
		);
	}

	#[test]
	fn mastery_decays_without_artisans() {
		let mut level = CraftsmanshipLevel::new();

		// Build up mastery.
		for _ in 0..2000 {
			level.daily_practice(10.0);
		}
		let peak_mastery = level.mastery;

		// No artisans for many months.
		for _ in 0..60 {
			level.monthly_decay(0);
		}

		assert!(
			level.mastery < peak_mastery,
			"mastery should decay without artisans"
		);
	}

	#[test]
	fn mastery_stable_with_artisans() {
		let mut level = CraftsmanshipLevel::new();

		for _ in 0..2000 {
			level.daily_practice(10.0);
		}
		let peak_mastery = level.mastery;

		// Plenty of artisans present.
		for _ in 0..24 {
			level.monthly_decay(5000);
		}

		// Should remain stable (tradition_depth stays high).
		assert!(
			(level.mastery - peak_mastery).abs() < 0.01,
			"mastery should be stable with artisans"
		);
	}
}
