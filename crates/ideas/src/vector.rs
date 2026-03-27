use std::sync::Arc;

use aether_vector::{DimensionRegistry, TraitVector};
use serde::{Deserialize, Serialize};

/// Default dimension names for a medieval setting.
pub const MEDIEVAL_DIMENSIONS: &[&str] = &[
	"centralization",
	"mercantilism",
	"militarism",
	"scholasticism",
	"religious_reform",
	"expansion",
	"legalism",
	"innovation",
];

/// Create a DimensionRegistry for the medieval idea system.
pub fn medieval_registry() -> Arc<DimensionRegistry> {
	DimensionRegistry::new(MEDIEVAL_DIMENSIONS)
}

/// IdeaVector — per-pop political/economic/social beliefs.
///
/// Independent of CultureVector (culture = identity, ideas = opinions).
/// Wraps TraitVector for type safety.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IdeaVector {
	pub inner: TraitVector,
}

impl IdeaVector {
	pub fn new(dim_count: usize) -> Self {
		Self {
			inner: TraitVector::new(dim_count),
		}
	}

	/// Create with balanced medieval defaults (all at 0.3).
	pub fn medieval_default(dim_count: usize) -> Self {
		let mut v = TraitVector::new(dim_count);
		for i in 0..dim_count {
			v.set_by_index(i, 0.3);
		}
		Self { inner: v }
	}

	/// L2 norm (magnitude) — used for capacity enforcement.
	pub fn l2_norm(&self) -> f32 {
		self.inner.l2_norm()
	}

	/// Enforce capacity constraint: if L2 norm > capacity, scale down.
	/// Capacity is determined by scholar pop density.
	pub fn enforce_capacity(&mut self, capacity: f32) {
		let norm = self.l2_norm();
		if norm > capacity {
			self.inner.scale(capacity / norm);
		}
	}

	pub fn distance(&self, other: &IdeaVector) -> f32 {
		self.inner.distance(&other.inner)
	}

	pub fn drift_toward(&mut self, target: &IdeaVector, rate: f32) {
		self.inner.drift_toward(&target.inner, rate);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn capacity_enforcement() {
		let mut v = IdeaVector::new(8);
		// Set all dimensions to 0.9 → high L2 norm
		for i in 0..8 {
			v.inner.set_by_index(i, 0.9);
		}
		let original_norm = v.l2_norm();
		assert!(original_norm > 2.0);

		v.enforce_capacity(1.0);
		assert!((v.l2_norm() - 1.0).abs() < 0.01);
	}

	#[test]
	fn drift_reduces_distance() {
		let mut a = IdeaVector::new(8);
		let mut b = IdeaVector::new(8);
		for i in 0..8 {
			a.inner.set_by_index(i, 0.2);
			b.inner.set_by_index(i, 0.8);
		}

		let initial = a.distance(&b);
		a.drift_toward(&b, 0.1);
		assert!(a.distance(&b) < initial);
	}

	#[test]
	fn medieval_default_values() {
		let v = IdeaVector::medieval_default(8);
		for i in 0..8 {
			assert!((v.inner.get_by_index(i) - 0.3).abs() < 0.001);
		}
	}
}
