use std::collections::HashMap;

use imperium_core::{LocationId, RecipeId};
use serde::{Deserialize, Serialize};

/// Per-location recipe mastery: how well this location knows a recipe.
///
/// 0.0 = unknown/lost, 0.3 = can attempt (inefficient), 0.6+ = full mastery.
/// Mastery decays without active artisan practice → recipes can be lost.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecipeMasteryMap {
	/// (location, recipe) → mastery level 0.0–1.0
	pub mastery: HashMap<(LocationId, RecipeId), f32>,
}

/// Thresholds for recipe mastery levels.
pub const PRACTICE_THRESHOLD: f32 = 0.3;
pub const FULL_MASTERY_THRESHOLD: f32 = 0.6;

/// Configuration for how a recipe spreads between locations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecipeSpreadConfig {
	/// Base rate at which mastery spreads (higher = faster spread).
	pub spread_rate: f32,
	/// Monthly decay rate when no artisans are practicing.
	pub decay_rate: f32,
	/// Recipe complexity — higher = slower spread, faster decay.
	pub complexity: f32,
}

impl Default for RecipeSpreadConfig {
	fn default() -> Self {
		Self {
			spread_rate: 0.02,
			decay_rate: 0.005,
			complexity: 1.0,
		}
	}
}

impl RecipeMasteryMap {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn get(&self, loc: LocationId, recipe: RecipeId) -> f32 {
		self.mastery.get(&(loc, recipe)).copied().unwrap_or(0.0)
	}

	pub fn set(&mut self, loc: LocationId, recipe: RecipeId, val: f32) {
		self.mastery.insert((loc, recipe), val.clamp(0.0, 1.0));
	}

	/// Can this location attempt production of this recipe?
	pub fn can_produce(&self, loc: LocationId, recipe: RecipeId) -> bool {
		self.get(loc, recipe) >= PRACTICE_THRESHOLD
	}

	/// Production efficiency multiplier based on mastery.
	/// Below PRACTICE_THRESHOLD: 0.0 (can't produce)
	/// PRACTICE_THRESHOLD to FULL_MASTERY: linear 0.5→1.0
	/// Above FULL_MASTERY: 1.0
	pub fn efficiency(&self, loc: LocationId, recipe: RecipeId) -> f32 {
		let m = self.get(loc, recipe);
		if m < PRACTICE_THRESHOLD {
			0.0
		} else if m < FULL_MASTERY_THRESHOLD {
			let t = (m - PRACTICE_THRESHOLD) / (FULL_MASTERY_THRESHOLD - PRACTICE_THRESHOLD);
			0.5 + t * 0.5
		} else {
			1.0
		}
	}

	/// Monthly spread: mastery diffuses from high locations to low via overlay edges.
	///
	/// `active_edges`: pairs of (from, to) locations with active artisan/merchant connections.
	/// `edge_bandwidth`: bandwidth for each edge (from overlay network).
	/// `config`: per-recipe spread parameters.
	/// `is_practicing`: whether a location is actively producing the recipe.
	pub fn monthly_spread(
		&mut self,
		recipe: RecipeId,
		active_edges: &[(LocationId, LocationId, f32)], // (from, to, bandwidth)
		config: &RecipeSpreadConfig,
		is_practicing: &dyn Fn(LocationId, RecipeId) -> bool,
	) -> Vec<RecipeSpreadEvent> {
		let mut events = Vec::new();

		// Snapshot pre-spread values for event detection.
		let pre_values: HashMap<LocationId, f32> = self
			.mastery
			.iter()
			.filter(|((_, r), _)| *r == recipe)
			.map(|((l, _), &v)| (*l, v))
			.collect();

		// Phase 1: Cross-location spread via edges.
		let mut deltas: Vec<(LocationId, f32)> = Vec::new();
		for &(from, to, bandwidth) in active_edges {
			let from_val = self.get(from, recipe);
			let to_val = self.get(to, recipe);
			let diff = from_val - to_val;
			if diff > 0.0 {
				let delta = diff * config.spread_rate * bandwidth / config.complexity;
				deltas.push((to, delta));
			}
		}

		for (loc, delta) in deltas {
			let old = self.get(loc, recipe);
			self.set(loc, recipe, old + delta);
		}

		// Phase 2: Local update — practice boosts, no-practice decays.
		let locs: Vec<LocationId> = self
			.mastery
			.keys()
			.filter(|(_, r)| *r == recipe)
			.map(|(l, _)| *l)
			.collect();

		for loc in locs {
			let current = self.get(loc, recipe);
			let practicing = is_practicing(loc, recipe);
			let new = if practicing {
				(current + 0.005).min(1.0) // slow consolidation
			} else {
				(current - config.decay_rate / config.complexity).max(0.0)
			};
			self.set(loc, recipe, new);
		}

		// Phase 3: Detect threshold crossings (compare pre-spread → final).
		for (&loc, &pre) in &pre_values {
			let post = self.get(loc, recipe);
			if pre < PRACTICE_THRESHOLD && post >= PRACTICE_THRESHOLD {
				events.push(RecipeSpreadEvent::Discovered(loc, recipe));
			} else if pre >= PRACTICE_THRESHOLD && post < PRACTICE_THRESHOLD {
				events.push(RecipeSpreadEvent::Lost(loc, recipe));
			}
		}
		// Also check locations that weren't in pre_values but got spread to.
		for &(_, to, _) in active_edges {
			if !pre_values.contains_key(&to) {
				let post = self.get(to, recipe);
				if post >= PRACTICE_THRESHOLD {
					events.push(RecipeSpreadEvent::Discovered(to, recipe));
				}
			}
		}

		events
	}

	/// Receiving a traded good gives a tiny mastery boost (evidence of the recipe).
	pub fn trade_evidence(&mut self, loc: LocationId, recipe: RecipeId, quantity: f32) {
		let boost = (quantity * 0.0001).min(0.01);
		let current = self.get(loc, recipe);
		if current < FULL_MASTERY_THRESHOLD {
			self.set(loc, recipe, current + boost);
		}
	}
}

/// Events generated by recipe spread.
#[derive(Debug, Clone, PartialEq)]
pub enum RecipeSpreadEvent {
	/// Location has reached practice threshold — can now produce this recipe.
	Discovered(LocationId, RecipeId),
	/// Location has fallen below practice threshold — recipe lost.
	Lost(LocationId, RecipeId),
}

#[cfg(test)]
mod tests {
	use super::*;
	use slotmap::SlotMap;

	fn setup() -> (LocationId, LocationId, RecipeId) {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(());
		let b = locs.insert(());
		let mut recipes: SlotMap<RecipeId, ()> = SlotMap::with_key();
		let r = recipes.insert(());
		(a, b, r)
	}

	#[test]
	fn mastery_spreads_along_edge() {
		let (a, b, r) = setup();
		let mut map = RecipeMasteryMap::new();
		map.set(a, r, 1.0);
		map.set(b, r, 0.0);

		let edges = vec![(a, b, 1.0)];
		let config = RecipeSpreadConfig::default();

		map.monthly_spread(r, &edges, &config, &|_, _| true);

		assert!(map.get(b, r) > 0.0, "mastery should spread from a to b");
	}

	#[test]
	fn mastery_decays_without_practice() {
		let (a, _b, r) = setup();
		let mut map = RecipeMasteryMap::new();
		map.set(a, r, 0.5);

		let config = RecipeSpreadConfig::default();

		for _ in 0..100 {
			map.monthly_spread(r, &[], &config, &|_, _| false);
		}

		assert!(map.get(a, r) < 0.1, "mastery should decay without practice");
	}

	#[test]
	fn recipe_lost_event() {
		let (a, _b, r) = setup();
		let mut map = RecipeMasteryMap::new();
		map.set(a, r, PRACTICE_THRESHOLD + 0.001);

		let config = RecipeSpreadConfig {
			decay_rate: 0.1,
			..Default::default()
		};

		let events = map.monthly_spread(r, &[], &config, &|_, _| false);
		assert!(events.contains(&RecipeSpreadEvent::Lost(a, r)));
	}

	#[test]
	fn recipe_discovered_event() {
		let (a, b, r) = setup();
		let mut map = RecipeMasteryMap::new();
		map.set(a, r, 1.0);
		map.set(b, r, PRACTICE_THRESHOLD - 0.01);

		let edges = vec![(a, b, 1.0)];
		let config = RecipeSpreadConfig {
			spread_rate: 0.5,
			..Default::default()
		};

		let events = map.monthly_spread(r, &edges, &config, &|_, _| true);
		assert!(events.contains(&RecipeSpreadEvent::Discovered(b, r)));
	}

	#[test]
	fn efficiency_scaling() {
		let (a, _b, r) = setup();
		let mut map = RecipeMasteryMap::new();

		map.set(a, r, 0.1);
		assert_eq!(map.efficiency(a, r), 0.0); // below threshold

		map.set(a, r, 0.3);
		assert!((map.efficiency(a, r) - 0.5).abs() < 0.01); // at practice threshold

		map.set(a, r, 0.6);
		assert!((map.efficiency(a, r) - 1.0).abs() < 0.01); // full mastery

		map.set(a, r, 0.9);
		assert!((map.efficiency(a, r) - 1.0).abs() < 0.01); // above full
	}

	#[test]
	fn trade_evidence_boosts_mastery() {
		let (a, _b, r) = setup();
		let mut map = RecipeMasteryMap::new();
		map.set(a, r, 0.0);

		map.trade_evidence(a, r, 100.0);
		assert!(map.get(a, r) > 0.0);
	}
}
