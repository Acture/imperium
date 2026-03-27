use std::sync::Arc;

use aether_vector::{DimensionRegistry, TraitVector};
use serde::{Deserialize, Serialize};

/// Default culture dimension names for a medieval setting.
pub const CULTURE_DIMENSIONS: &[&str] = &[
	"agrarian_pastoral",
	"maritime",
	"individualism",
	"hierarchy",
	"militarism",
	"openness",
	"mercantilism",
	"literacy",
	"urbanization",
];

/// Create a DimensionRegistry for the culture system.
pub fn culture_registry() -> Arc<DimensionRegistry> {
	DimensionRegistry::new(CULTURE_DIMENSIONS)
}

/// A culture's traits as a multi-dimensional vector.
///
/// Backed by aether-vector's dense `TraitVector` for performance at scale.
/// Stores a shared registry reference so callers can use string dimension names.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CultureVector {
	inner: TraitVector,
	#[serde(skip)]
	registry: Option<Arc<DimensionRegistry>>,
}

impl CultureVector {
	/// Create a zero-initialized culture vector.
	pub fn new(registry: &Arc<DimensionRegistry>) -> Self {
		Self {
			inner: TraitVector::new(registry.len()),
			registry: Some(Arc::clone(registry)),
		}
	}

	/// Create with default dimensions for a medieval setting.
	pub fn medieval_default(registry: &Arc<DimensionRegistry>) -> Self {
		let mut v = Self::new(registry);
		v.set("agrarian_pastoral", 0.5);
		v.set("maritime", 0.3);
		v.set("individualism", 0.3);
		v.set("hierarchy", 0.6);
		v.set("militarism", 0.4);
		v.set("openness", 0.4);
		v.set("mercantilism", 0.3);
		v.set("literacy", 0.3);
		v.set("urbanization", 0.3);
		v
	}

	/// Attach/restore registry (needed after deserialization).
	pub fn with_registry(mut self, registry: &Arc<DimensionRegistry>) -> Self {
		self.registry = Some(Arc::clone(registry));
		self
	}

	fn reg(&self) -> &DimensionRegistry {
		self.registry.as_ref().expect("CultureVector missing registry — call with_registry() after deserialization")
	}

	/// Set a dimension value by name (clamped to 0.0–1.0).
	pub fn set(&mut self, dim: &str, value: f32) -> &mut Self {
		let reg = self.registry.as_ref().expect("CultureVector missing registry");
		if let Some(i) = reg.idx(dim) {
			self.inner.set_by_index(i, value);
		}
		self
	}

	/// Get a dimension value by name (0.0 if not present).
	pub fn get(&self, dim: &str) -> f32 {
		let reg = self.registry.as_ref().expect("CultureVector missing registry");
		reg.idx(dim).map(|i| self.inner.get_by_index(i)).unwrap_or(0.0)
	}

	/// Fast index-based access.
	#[inline]
	pub fn get_by_index(&self, idx: usize) -> f32 {
		self.inner.get_by_index(idx)
	}

	/// Fast index-based set.
	#[inline]
	pub fn set_by_index(&mut self, idx: usize, value: f32) {
		self.inner.set_by_index(idx, value);
	}

	/// Access the underlying TraitVector.
	pub fn inner(&self) -> &TraitVector {
		&self.inner
	}

	/// Mutable access to the underlying TraitVector.
	pub fn inner_mut(&mut self) -> &mut TraitVector {
		&mut self.inner
	}

	/// Euclidean distance to another culture vector.
	pub fn distance(&self, other: &CultureVector) -> f32 {
		self.inner.distance(&other.inner)
	}

	/// Weighted midpoint. `weight` 0.0 = self, 1.0 = other.
	pub fn midpoint(&self, other: &CultureVector, weight: f32) -> CultureVector {
		CultureVector {
			inner: self.inner.midpoint(&other.inner, weight),
			registry: self.registry.clone(),
		}
	}

	/// Drift toward another vector by a small step.
	pub fn drift_toward(&mut self, target: &CultureVector, rate: f32) {
		self.inner.drift_toward(&target.inner, rate);
	}

	/// Map this vector to an HSL hue for visualization.
	pub fn to_hue(&self) -> f32 {
		let militarism = self.get("militarism");
		let mercantilism = self.get("mercantilism");
		let agrarian = self.get("agrarian_pastoral");
		(militarism * 120.0 + mercantilism * 80.0 + agrarian * 60.0 + self.get("maritime") * 100.0)
			% 360.0
	}

	/// Number of dimensions.
	pub fn dim_count(&self) -> usize {
		self.inner.dim_count()
	}
}

impl Default for CultureVector {
	fn default() -> Self {
		Self {
			inner: TraitVector::default(),
			registry: None,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn reg() -> Arc<DimensionRegistry> {
		culture_registry()
	}

	fn french() -> CultureVector {
		let r = reg();
		let mut v = CultureVector::medieval_default(&r);
		v.set("mercantilism", 0.5);
		v.set("literacy", 0.6);
		v.set("urbanization", 0.5);
		v
	}

	fn han() -> CultureVector {
		let r = reg();
		let mut v = CultureVector::medieval_default(&r);
		v.set("hierarchy", 0.9);
		v.set("literacy", 0.8);
		v.set("urbanization", 0.7);
		v.set("agrarian_pastoral", 0.2);
		v
	}

	#[test]
	fn distance_is_zero_for_identical() {
		let a = french();
		assert!((a.distance(&a) - 0.0).abs() < 0.001);
	}

	#[test]
	fn distance_is_symmetric() {
		let a = french();
		let b = han();
		assert!((a.distance(&b) - b.distance(&a)).abs() < 0.001);
	}

	#[test]
	fn different_cultures_have_positive_distance() {
		let a = french();
		let b = han();
		assert!(a.distance(&b) > 0.1, "distance should be positive: {}", a.distance(&b));
	}

	#[test]
	fn midpoint_is_between() {
		let r = reg();
		let a = french();
		let b = han();
		let mid = a.midpoint(&b, 0.5);

		for i in 0..r.len() {
			let av = a.get_by_index(i);
			let bv = b.get_by_index(i);
			let mv = mid.get_by_index(i);
			let min = av.min(bv);
			let max = av.max(bv);
			assert!(
				mv >= min - 0.001 && mv <= max + 0.001,
				"midpoint dim {} = {} not between {} and {}",
				r.name(i), mv, min, max
			);
		}
	}

	#[test]
	fn drift_toward_reduces_distance() {
		let mut a = french();
		let b = han();
		let original_dist = a.distance(&b);

		a.drift_toward(&b, 0.1);
		let new_dist = a.distance(&b);

		assert!(
			new_dist < original_dist,
			"drift should reduce distance: {} vs {}",
			new_dist, original_dist
		);
	}

	#[test]
	fn full_drift_converges() {
		let mut a = french();
		let b = han();

		for _ in 0..100 {
			a.drift_toward(&b, 0.1);
		}

		assert!(a.distance(&b) < 0.01, "should converge after many drifts");
	}
}
