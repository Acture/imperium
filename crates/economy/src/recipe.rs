use std::collections::HashMap;

use imperium_core::{GoodId, RecipeId};
use imperium_pop::JobType;
use serde::{Deserialize, Serialize};
use slotmap::SlotMap;

/// Building kind — String-based for extensibility (mods can add new building types).
pub type BuildingKind = String;

/// How a building relates to a recipe.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BuildingRequirement {
	/// Must have this building to produce at all (smelter → iron).
	Required(BuildingKind),
	/// Can produce without, but building greatly improves efficiency.
	/// (kind, efficiency_without, efficiency_with)
	Enhancing(BuildingKind, f32, f32),
	/// No building needed (farming, gathering).
	None,
}

/// One alternative input material within an input group.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputOption {
	pub good: GoodId,
	/// How much of this good is needed per unit of output.
	pub quantity: f32,
	/// Efficiency when using this alternative (1.0 = standard, 0.5 = half as good).
	pub efficiency: f32,
}

/// A group of alternative inputs — any one option satisfies the requirement.
/// e.g., weapons need [iron OR copper] + [wood]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputGroup {
	pub alternatives: Vec<InputOption>,
}

impl InputGroup {
	pub fn single(good: GoodId, quantity: f32) -> Self {
		Self {
			alternatives: vec![InputOption {
				good,
				quantity,
				efficiency: 1.0,
			}],
		}
	}

	pub fn either(a: (GoodId, f32, f32), b: (GoodId, f32, f32)) -> Self {
		Self {
			alternatives: vec![
				InputOption { good: a.0, quantity: a.1, efficiency: a.2 },
				InputOption { good: b.0, quantity: b.1, efficiency: b.2 },
			],
		}
	}
}

/// A production recipe: inputs → outputs, with constraints.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recipe {
	pub name: String,
	/// Input groups (all must be satisfied, but within each group, alternatives exist).
	pub input_groups: Vec<InputGroup>,
	/// Outputs (can include byproducts).
	pub outputs: Vec<(GoodId, f32)>,
	/// What pop job type performs this recipe.
	pub required_job: JobType,
	/// Building requirement.
	pub building_req: BuildingRequirement,
	/// Labor needed per unit of output.
	pub labor_per_unit: f32,
}

/// Registry of all recipes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecipeRegistry {
	pub recipes: SlotMap<RecipeId, Recipe>,
}

impl RecipeRegistry {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn register(&mut self, recipe: Recipe) -> RecipeId {
		self.recipes.insert(recipe)
	}

	pub fn get(&self, id: RecipeId) -> Option<&Recipe> {
		self.recipes.get(id)
	}
}

/// Resolve which input option to use for a group, given available goods.
/// Returns the best available alternative (highest efficiency among those in stock).
pub fn resolve_input(
	group: &InputGroup,
	available: &HashMap<GoodId, f32>,
) -> Option<(GoodId, f32, f32)> {
	group
		.alternatives
		.iter()
		.filter(|opt| available.get(&opt.good).copied().unwrap_or(0.0) >= opt.quantity * 0.1)
		.max_by(|a, b| a.efficiency.partial_cmp(&b.efficiency).unwrap_or(std::cmp::Ordering::Equal))
		.map(|opt| (opt.good, opt.quantity, opt.efficiency))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn resolve_best_alternative() {
		let mut goods: SlotMap<GoodId, ()> = SlotMap::with_key();
		let iron = goods.insert(());
		let copper = goods.insert(());

		let group = InputGroup::either(
			(iron, 2.0, 1.0),   // iron: full efficiency
			(copper, 3.0, 0.7), // copper: 70% efficiency, needs more
		);

		// Both available → pick iron (higher efficiency).
		let mut available = HashMap::new();
		available.insert(iron, 10.0);
		available.insert(copper, 10.0);

		let (good, _, eff) = resolve_input(&group, &available).unwrap();
		assert_eq!(good, iron);
		assert!((eff - 1.0).abs() < 0.01);

		// Only copper available.
		available.remove(&iron);
		let (good, _, eff) = resolve_input(&group, &available).unwrap();
		assert_eq!(good, copper);
		assert!((eff - 0.7).abs() < 0.01);

		// Neither available.
		available.clear();
		assert!(resolve_input(&group, &available).is_none());
	}
}
