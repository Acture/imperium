use serde::{Deserialize, Serialize};

use crate::date::GameDate;

// Re-export generic machinery from aether-modifier.
pub use aether_modifier::{ModifierAccumulator, ModifierOp};

/// All modifier types in the game. Each maps to a specific numeric bonus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ModifierKind {
	// Economy
	TaxIncome,
	ProductionEfficiency,
	TradeEfficiency,
	GoodsProduced,

	// Military
	Manpower,
	Discipline,
	Morale,
	AttritionRate,
	SupplyLimit,
	LandForceLimit,

	// Diplomacy
	DiplomaticReputation,
	RelationBonus,

	// Admin
	AdminEfficiency,
	CoreCreationCost,

	// Tech
	TechCostAdmin,
	TechCostDiplo,
	TechCostMilitary,

	// Culture & Religion
	CultureSpreadRate,
	ReligionSpreadRate,
	Tolerance,

	// Pop
	PopGrowth,
	MigrationAttraction,

	// Disease
	MortalityRate,
	DiseaseResistance,

	// Recipe / Production
	RecipeSpreadRate,
	CraftsmanshipGrowth,

	// Ideas / 思潮
	IdeaSpreadRate,
}

/// Game-specific type aliases over the generic aether-modifier types.
pub type ModifierEffect = aether_modifier::ModifierEffect<ModifierKind>;
pub type Modifier = aether_modifier::Modifier<ModifierKind>;
pub type TimedModifier = aether_modifier::TimedModifier<ModifierKind, GameDate>;

impl std::fmt::Display for ModifierKind {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{:?}", self)
	}
}
