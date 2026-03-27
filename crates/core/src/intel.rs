//! Generic information layer — rumors of type T that flow through overlay networks.
//!
//! `IntelLayer<T>` is parameterized by the information payload type.
//! Price info, tech knowledge, military intel, map data — all use the same
//! propagation machinery, just with different T.

use std::collections::HashMap;

use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::ids::LocationId;
use crate::network::OverlayNet;

/// A piece of information that a location believes about another location.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rumor<T: Clone> {
	/// The information payload.
	pub data: T,
	/// Which location this information is about.
	pub about: LocationId,
	/// Confidence in the information. 0.0 = guess, 1.0 = certain.
	pub confidence: f32,
	/// How old this info is (days).
	pub age_days: u32,
}

/// Per-location intelligence: what this location knows about the world.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocationKnowledge<T: Clone + Default> {
	/// Key: the location this rumor is about.
	pub rumors: HashMap<LocationId, Rumor<T>>,
}

/// A complete intelligence layer for one type of information.
///
/// Example instantiations:
/// - `IntelLayer<PriceInfo>` — what each location knows about prices elsewhere
/// - `IntelLayer<TechInfo>` — what each location knows about technologies elsewhere
/// - `IntelLayer<MapInfo>` — what each location knows about geography elsewhere
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IntelLayer<T: Clone + Default> {
	pub knowledge: HashMap<LocationId, LocationKnowledge<T>>,
	/// Confidence decay per day (tunable per info type).
	pub decay_rate: f32,
	/// Max age before a rumor is pruned.
	pub max_age: u32,
}

impl<T: Clone + Default> IntelLayer<T> {
	pub fn new(decay_rate: f32, max_age: u32) -> Self {
		Self {
			knowledge: HashMap::new(),
			decay_rate,
			max_age,
		}
	}

	/// Set a location's own ground truth (always confidence 1.0, age 0).
	pub fn set_local_truth(&mut self, loc: LocationId, data: T) {
		let knowledge = self.knowledge.entry(loc).or_default();
		knowledge.rumors.insert(
			loc,
			Rumor {
				data,
				about: loc,
				confidence: 1.0,
				age_days: 0,
			},
		);
	}

	/// Propagate information along overlay network edges.
	///
	/// For each edge A→B in the overlay:
	/// - A shares its rumors with B
	/// - Information degrades based on edge noise
	/// - B only accepts if the incoming rumor is fresher/more confident
	pub fn propagate(&mut self, overlay: &OverlayNet, rng: &mut impl Rng) {
		// Collect all propagations first to avoid borrow issues.
		let mut incoming: Vec<(LocationId, LocationId, Rumor<T>)> = Vec::new();

		for edges in overlay.edges_from.values() {
			for edge in edges {
				let Some(source_knowledge) = self.knowledge.get(&edge.from) else {
					continue;
				};

				for rumor in source_knowledge.rumors.values() {
					// Don't propagate back to the location the rumor is about
					// if they're adjacent (they already know their own truth).
					if rumor.about == edge.to {
						continue;
					}

					// Degrade confidence based on edge noise.
					let noise_factor = 1.0 - edge.properties.noise;
					let propagated_confidence =
						rumor.confidence * noise_factor * (edge.properties.bandwidth.min(1.0));

					if propagated_confidence < 0.05 {
						continue; // Too degraded to be useful.
					}

					// Add random noise to the age (information delay).
					let extra_age = if edge.properties.noise > 0.0 {
						rng.random_range(0..=2)
					} else {
						0
					};

					incoming.push((
						edge.to,
						rumor.about,
						Rumor {
							data: rumor.data.clone(),
							about: rumor.about,
							confidence: propagated_confidence,
							age_days: rumor.age_days + 1 + extra_age,
						},
					));
				}
			}
		}

		// Apply incoming rumors.
		for (receiver, about, rumor) in incoming {
			let knowledge = self.knowledge.entry(receiver).or_default();

			let should_accept = knowledge
				.rumors
				.get(&about)
				.map(|existing| {
					// Accept if newer or more confident.
					rumor.age_days < existing.age_days
						|| (rumor.age_days == existing.age_days
							&& rumor.confidence > existing.confidence)
				})
				.unwrap_or(true);

			if should_accept {
				knowledge.rumors.insert(about, rumor);
			}
		}
	}

	/// Age all rumors and prune expired ones.
	pub fn daily_age(&mut self) {
		for (&observer, knowledge) in &mut self.knowledge {
			knowledge.rumors.retain(|_, rumor| {
				// Don't age self-knowledge (ground truth).
				if rumor.about == observer {
					return true;
				}
				rumor.age_days += 1;
				rumor.confidence = (rumor.confidence - self.decay_rate).max(0.0);
				rumor.age_days < self.max_age && rumor.confidence > 0.01
			});
		}
	}

	/// Get what a location believes about another location.
	pub fn get_rumor(&self, observer: LocationId, about: LocationId) -> Option<&Rumor<T>> {
		self.knowledge
			.get(&observer)
			.and_then(|k| k.rumors.get(&about))
	}

	/// Get all rumors known by a location, if any.
	pub fn known_by(&self, loc: LocationId) -> Option<&HashMap<LocationId, Rumor<T>>> {
		self.knowledge.get(&loc).map(|k| &k.rumors)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::network::*;
	use slotmap::SlotMap;
	use smallvec::smallvec;

	#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
	struct PriceInfo {
		grain_price: f32,
	}

	fn build_chain() -> (
		LocationId,
		LocationId,
		LocationId,
		OverlayNet,
	) {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(());
		let b = locs.insert(());
		let c = locs.insert(());

		// Manual overlay: A → B → C (chain, not A→C direct)
		let mut net = OverlayNet::new();
		net.edges_from.insert(
			a,
			smallvec![OverlayEdge {
				from: a,
				to: b,
				properties: EdgeProperties {
					bandwidth: 1.0,
					noise: 0.1,
				},
			}],
		);
		net.edges_from.insert(
			b,
			smallvec![OverlayEdge {
				from: b,
				to: c,
				properties: EdgeProperties {
					bandwidth: 1.0,
					noise: 0.1,
				},
			}],
		);

		(a, b, c, net)
	}

	#[test]
	fn info_propagates_along_chain() {
		let (a, b, c, net) = build_chain();
		let mut intel: IntelLayer<PriceInfo> = IntelLayer::new(0.02, 60);
		let mut rng = rand::rng();

		// A knows its own price.
		intel.set_local_truth(a, PriceInfo { grain_price: 3.0 });

		// Tick 1: A→B
		intel.propagate(&net, &mut rng);
		assert!(intel.get_rumor(b, a).is_some(), "B should know about A after 1 tick");
		assert!(intel.get_rumor(c, a).is_none(), "C should NOT know about A yet");

		// Tick 2: B→C (B passes along what it learned from A)
		intel.propagate(&net, &mut rng);
		assert!(intel.get_rumor(c, a).is_some(), "C should know about A after 2 ticks");

		// C's confidence should be lower than B's (passed through 2 noisy edges).
		let b_conf = intel.get_rumor(b, a).unwrap().confidence;
		let c_conf = intel.get_rumor(c, a).unwrap().confidence;
		assert!(c_conf < b_conf, "confidence should degrade through chain");
	}

	#[test]
	fn rumors_expire() {
		let (a, b, _, net) = build_chain();
		let mut intel: IntelLayer<PriceInfo> = IntelLayer::new(0.05, 30);
		let mut rng = rand::rng();

		intel.set_local_truth(a, PriceInfo { grain_price: 3.0 });
		intel.propagate(&net, &mut rng);

		// Age until expired.
		for _ in 0..35 {
			intel.daily_age();
		}

		assert!(
			intel.get_rumor(b, a).is_none(),
			"rumor should expire after max_age"
		);
		// Self-knowledge should survive.
		assert!(intel.get_rumor(a, a).is_some(), "self-knowledge should persist");
	}

	#[test]
	fn noisy_edge_degrades_confidence() {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(());
		let b = locs.insert(());

		let mut net = OverlayNet::new();
		net.edges_from.insert(
			a,
			smallvec![OverlayEdge {
				from: a,
				to: b,
				properties: EdgeProperties {
					bandwidth: 1.0,
					noise: 0.5, // very noisy
				},
			}],
		);

		let mut intel: IntelLayer<PriceInfo> = IntelLayer::new(0.02, 60);
		let mut rng = rand::rng();

		intel.set_local_truth(a, PriceInfo { grain_price: 10.0 });
		intel.propagate(&net, &mut rng);

		let conf = intel.get_rumor(b, a).unwrap().confidence;
		assert!(conf < 0.6, "high noise should significantly reduce confidence, got {conf}");
	}
}
