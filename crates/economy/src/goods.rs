use imperium_core::GoodId;
use serde::{Deserialize, Serialize};
use slotmap::SlotMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GoodCategory {
	/// Raw resources: grain, wood, iron ore, wool.
	Raw,
	/// Processed goods: cloth, tools, wine, paper.
	Manufactured,
	/// High-value goods: silk, spices, jewelry, dyes.
	Luxury,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Good {
	pub name: String,
	pub category: GoodCategory,
	pub base_price: f32,
	/// How quickly price responds to supply/demand imbalance.
	pub price_elasticity: f32,
}

/// Registry of all goods in the game.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GoodRegistry {
	pub goods: SlotMap<GoodId, Good>,
}

impl GoodRegistry {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn register(&mut self, name: impl Into<String>, category: GoodCategory, base_price: f32) -> GoodId {
		self.goods.insert(Good {
			name: name.into(),
			category,
			base_price,
			price_elasticity: 0.1,
		})
	}

	pub fn get(&self, id: GoodId) -> Option<&Good> {
		self.goods.get(id)
	}
}

/// Standard goods for a medieval/early modern setting.
pub struct StandardGoods {
	pub grain: GoodId,
	pub wood: GoodId,
	pub iron: GoodId,
	pub wool: GoodId,
	pub cloth: GoodId,
	pub tools: GoodId,
	pub wine: GoodId,
	pub silk: GoodId,
	pub spices: GoodId,
	pub salt: GoodId,
}

impl StandardGoods {
	pub fn register(registry: &mut GoodRegistry) -> Self {
		Self {
			grain: registry.register("Grain", GoodCategory::Raw, 1.0),
			wood: registry.register("Wood", GoodCategory::Raw, 1.5),
			iron: registry.register("Iron Ore", GoodCategory::Raw, 3.0),
			wool: registry.register("Wool", GoodCategory::Raw, 2.0),
			cloth: registry.register("Cloth", GoodCategory::Manufactured, 4.0),
			tools: registry.register("Tools", GoodCategory::Manufactured, 5.0),
			wine: registry.register("Wine", GoodCategory::Manufactured, 3.5),
			silk: registry.register("Silk", GoodCategory::Luxury, 10.0),
			spices: registry.register("Spices", GoodCategory::Luxury, 12.0),
			salt: registry.register("Salt", GoodCategory::Raw, 2.5),
		}
	}
}
