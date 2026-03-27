use std::collections::HashMap;

use imperium_core::{CultureGroupId, GoodId, LocationId};
use imperium_pop::{JobType, PopIdx, PopStorage};
use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::goods::GoodCategory;
use crate::local::EconomyWorld;

// ═══════════════════════════════════════════════════
// Layer 1: Price Intelligence Network
// ═══════════════════════════════════════════════════

/// A location's belief about a good's price at another location.
/// May be inaccurate — information has delay and noise.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PriceRumor {
	pub good: GoodId,
	pub target: LocationId,
	/// What this location believes the price is (may differ from reality).
	pub believed_price: f32,
	/// How confident this information is. 0.0 = guess, 1.0 = just confirmed.
	pub confidence: f32,
	/// How old this info is (days). Older = less reliable.
	pub age_days: u32,
}

/// All price intelligence at one location.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocationIntel {
	/// Rumors about other locations' prices.
	/// Key: (good, target_location)
	pub rumors: HashMap<(GoodId, LocationId), PriceRumor>,
}

/// The global price intelligence network.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PriceIntelNetwork {
	pub intel: HashMap<LocationId, LocationIntel>,
}

/// Confidence decay per day.
const CONFIDENCE_DECAY: f32 = 0.03;
/// Base noise range when observing neighbor prices (±fraction).
const BASE_NOISE: f32 = 0.15;
/// Days after which a rumor is considered worthless.
const MAX_RUMOR_AGE: u32 = 60;

impl PriceIntelNetwork {
	pub fn new() -> Self {
		Self::default()
	}

	/// Daily: each location observes its neighbors' actual prices, but with noise.
	pub fn daily_observe_neighbors(
		&mut self,
		adjacency: &HashMap<LocationId, smallvec::SmallVec<[LocationId; 6]>>,
		economies: &EconomyWorld,
		rng: &mut impl Rng,
	) {
		// Collect observations first to avoid borrow conflict.
		let mut observations: Vec<(LocationId, GoodId, LocationId, f32)> = Vec::new();

		for (&loc, neighbors) in adjacency {
			for &neighbor in neighbors {
				if let Some(neighbor_econ) = economies.local.get(&neighbor) {
					for (&good, &actual_price) in &neighbor_econ.price {
						let noise = 1.0 + rng.random_range(-BASE_NOISE..BASE_NOISE);
						let observed = actual_price * noise;
						observations.push((loc, good, neighbor, observed));
					}
				}
			}
		}

		for (loc, good, target, observed_price) in observations {
			let intel = self.intel.entry(loc).or_default();
			let key = (good, target);
			let existing = intel.rumors.get(&key);

			// Only update if new info is fresher or more confident.
			let should_update = existing
				.map(|r| r.age_days > 0 || r.confidence < 0.8)
				.unwrap_or(true);

			if should_update {
				intel.rumors.insert(
					key,
					PriceRumor {
						good,
						target,
						believed_price: observed_price,
						confidence: 0.8, // direct observation is fairly reliable
						age_days: 0,
					},
				);
			}
		}
	}

	/// Daily: age all rumors and decay confidence.
	pub fn daily_age_rumors(&mut self) {
		for intel in self.intel.values_mut() {
			intel.rumors.retain(|_, rumor| {
				rumor.age_days += 1;
				rumor.confidence = (rumor.confidence - CONFIDENCE_DECAY).max(0.0);
				rumor.age_days < MAX_RUMOR_AGE && rumor.confidence > 0.01
			});
		}
	}

	/// When a merchant arrives at a location, they bring rumors from their origin.
	pub fn merchant_report(
		&mut self,
		at: LocationId,
		rumors: Vec<PriceRumor>,
	) {
		let intel = self.intel.entry(at).or_default();
		for rumor in rumors {
			let key = (rumor.good, rumor.target);
			let should_update = intel
				.rumors
				.get(&key)
				.map(|existing| rumor.confidence > existing.confidence)
				.unwrap_or(true);

			if should_update {
				intel.rumors.insert(key, rumor);
			}
		}
	}
}

// ═══════════════════════════════════════════════════
// Layer 2: Merchant Decision Engine
// ═══════════════════════════════════════════════════

/// Merchant behavioral traits — derived from pop's culture.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MerchantTraits {
	/// 0.0 = ultra-conservative (only safe trades), 1.0 = risk-taker.
	pub risk_appetite: f32,
	/// Preference for good categories (multiplier on perceived profit).
	pub good_preference: HashMap<GoodCategory, f32>,
	/// Familiarity with cultural markets (lower noise, lower cost).
	pub cultural_familiarity: HashMap<CultureGroupId, f32>,
	/// Accuracy modifier for price intel. Higher = less noise.
	pub intel_accuracy: f32,
}

impl Default for MerchantTraits {
	fn default() -> Self {
		Self {
			risk_appetite: 0.5,
			good_preference: HashMap::new(),
			intel_accuracy: 1.0,
			cultural_familiarity: HashMap::new(),
		}
	}
}

/// A single trade decision: ship goods from A to B.
#[derive(Debug, Clone)]
pub struct TradeDecision {
	pub from: LocationId,
	pub to: LocationId,
	pub good: GoodId,
	pub quantity: f32,
}

/// Compute trade decisions for all locations with Merchant pops.
pub fn compute_merchant_decisions(
	intel_network: &PriceIntelNetwork,
	economies: &EconomyWorld,
	pops: &PopStorage,
	adjacency: &HashMap<LocationId, smallvec::SmallVec<[LocationId; 6]>>,
	good_categories: &HashMap<GoodId, GoodCategory>,
	_merchant_traits: &HashMap<LocationId, MerchantTraits>,
	transport_costs: &HashMap<(LocationId, LocationId), f32>,
	rng: &mut impl Rng,
) -> Vec<TradeDecision> {
	let mut decisions = Vec::new();

	// For each location that has Merchant pops...
	for (&loc, local_pops) in &pops.by_location {
		let merchant_capacity: f32 = local_pops
			.iter()
			.filter(|&&PopIdx(i)| pops.job[i as usize] == JobType::Merchant)
			.map(|&PopIdx(i)| pops.size[i as usize] as f32 * 0.01)
			.sum();

		if merchant_capacity < 0.1 {
			continue; // No meaningful merchant presence.
		}

		let traits = _merchant_traits
			.get(&loc)
			.cloned()
			.unwrap_or_default();

		let Some(intel) = intel_network.intel.get(&loc) else {
			continue;
		};

		let Some(local_econ) = economies.local.get(&loc) else {
			continue;
		};

		let neighbors = adjacency.get(&loc).map(|v| v.as_slice()).unwrap_or(&[]);

		// Evaluate each good × neighbor combination.
		let mut opportunities: Vec<(f32, GoodId, LocationId, f32)> = Vec::new();

		for &neighbor in neighbors {
			for (&good, &local_price) in &local_econ.price {
				let key = (good, neighbor);
				let Some(rumor) = intel.rumors.get(&key) else {
					continue;
				};

				let transport_cost = transport_costs
					.get(&(loc, neighbor))
					.copied()
					.unwrap_or(1.0);

				let expected_profit =
					rumor.believed_price - local_price - transport_cost;

				if expected_profit <= 0.0 {
					continue;
				}

				// Weight by confidence and risk appetite.
				let min_confidence = 1.0 - traits.risk_appetite;
				if rumor.confidence < min_confidence {
					continue;
				}

				// Cultural preference bonus.
				let category = good_categories.get(&good).copied();
				let pref_mult = category
					.and_then(|cat| traits.good_preference.get(&cat))
					.copied()
					.unwrap_or(1.0);

				let score = expected_profit * rumor.confidence * pref_mult;

				// Available surplus at this location.
				let produced = local_econ.production.get(&good).copied().unwrap_or(0.0);
				let demanded = local_econ.demand.get(&good).copied().unwrap_or(0.0);
				let surplus = (produced - demanded).max(0.0);

				if surplus > 0.1 {
					opportunities.push((score, good, neighbor, surplus));
				}
			}
		}

		// Sort by score descending.
		opportunities.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

		// Allocate merchant capacity to best opportunities.
		let mut remaining_capacity = merchant_capacity;
		for (_, good, neighbor, surplus) in opportunities {
			if remaining_capacity <= 0.1 {
				break;
			}

			// Add some randomness to quantity (merchants don't always send optimal amounts).
			let base_qty = surplus.min(remaining_capacity);
			let qty = base_qty * rng.random_range(0.5..1.0);

			if qty > 0.1 {
				decisions.push(TradeDecision {
					from: loc,
					to: neighbor,
					good,
					quantity: qty,
				});
				remaining_capacity -= qty;
			}
		}
	}

	decisions
}

// ═══════════════════════════════════════════════════
// Layer 3: Physical Transit System
// ═══════════════════════════════════════════════════

/// A batch of goods being physically transported between locations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoodsShipment {
	pub good: GoodId,
	pub quantity: f32,
	pub from: LocationId,
	pub to: LocationId,
	/// Days remaining until delivery.
	pub remaining_days: u8,
	/// Fraction of goods lost per day in transit (terrain, weather, bandits).
	pub spoilage_rate: f32,
}

/// Manages all goods currently in transit.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TransitSystem {
	pub shipments: Vec<GoodsShipment>,
}

impl TransitSystem {
	pub fn new() -> Self {
		Self::default()
	}

	/// Create shipments from trade decisions.
	pub fn dispatch(
		&mut self,
		decisions: &[TradeDecision],
		transit_times: &HashMap<(LocationId, LocationId), u8>,
		spoilage_rates: &HashMap<(LocationId, LocationId), f32>,
		economies: &mut EconomyWorld,
	) {
		for decision in decisions {
			let transit_time = transit_times
				.get(&(decision.from, decision.to))
				.copied()
				.unwrap_or(1);

			let spoilage = spoilage_rates
				.get(&(decision.from, decision.to))
				.copied()
				.unwrap_or(0.02);

			// Remove goods from source location's production surplus.
			if let Some(econ) = economies.local.get_mut(&decision.from) {
				let available = econ.production.get(&decision.good).copied().unwrap_or(0.0);
				let actual_qty = decision.quantity.min(available);
				if actual_qty > 0.01 {
					*econ.production.entry(decision.good).or_default() -= actual_qty;

					self.shipments.push(GoodsShipment {
						good: decision.good,
						quantity: actual_qty,
						from: decision.from,
						to: decision.to,
						remaining_days: transit_time,
						spoilage_rate: spoilage,
					});
				}
			}
		}
	}

	/// Daily: advance all shipments, deliver arrived ones.
	pub fn daily_advance(&mut self, economies: &mut EconomyWorld) {
		let mut delivered = Vec::new();

		for (i, shipment) in self.shipments.iter_mut().enumerate() {
			// Apply spoilage.
			shipment.quantity *= 1.0 - shipment.spoilage_rate;

			if shipment.remaining_days <= 1 {
				delivered.push(i);
			} else {
				shipment.remaining_days -= 1;
			}
		}

		// Deliver arrived shipments (reverse order to preserve indices).
		for &i in delivered.iter().rev() {
			let shipment = self.shipments.swap_remove(i);
			if shipment.quantity > 0.01 {
				let econ = economies.get_or_create(shipment.to);
				*econ.production.entry(shipment.good).or_default() += shipment.quantity;
			}
		}
	}

	/// Intercept shipments along a specific edge (war, bandits).
	pub fn intercept(
		&mut self,
		from: LocationId,
		to: LocationId,
		capture_fraction: f32,
	) -> f32 {
		let mut captured_value = 0.0;
		for shipment in &mut self.shipments {
			if shipment.from == from && shipment.to == to {
				let captured = shipment.quantity * capture_fraction;
				shipment.quantity -= captured;
				captured_value += captured;
			}
		}
		captured_value
	}

	/// Total goods currently in transit.
	pub fn total_in_transit(&self) -> f32 {
		self.shipments.iter().map(|s| s.quantity).sum()
	}

	/// Number of active shipments.
	pub fn shipment_count(&self) -> usize {
		self.shipments.len()
	}
}

// ═══════════════════════════════════════════════════
// MerchantChannel — implements Channel trait
// ═══════════════════════════════════════════════════

use imperium_core::network::{Channel, ChannelContext, EdgeProperties};

/// Merchant overlay network channel.
/// Creates edges between locations where both have Merchant pops.
pub struct MerchantChannel;

impl Channel for MerchantChannel {
	fn name(&self) -> &str {
		"merchant"
	}

	fn compute_edge(
		&self,
		from: LocationId,
		to: LocationId,
		context: &dyn ChannelContext,
	) -> Option<EdgeProperties> {
		let from_merchants = context.agent_count(from, "merchant");
		let to_merchants = context.agent_count(to, "merchant");

		if from_merchants < 1.0 || to_merchants < 1.0 {
			return None;
		}

		let infra = context.infrastructure(from, to);
		let safety = context.safety(from, to);
		let cultural_dist = context.cultural_distance(from, to);

		// Bandwidth scales with merchant pop + infrastructure.
		let bandwidth = (from_merchants + to_merchants) * 0.5 * infra.max(0.1);

		// Noise increases with cultural distance, decreases with infrastructure.
		let noise = (0.1 + cultural_dist * 0.3) * (1.0 / infra.max(0.2)) * (1.0 / safety.max(0.3));
		let noise = noise.min(0.9);

		Some(EdgeProperties { bandwidth, noise })
	}
}

/// Top-level trade world combining all three layers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TradeWorld {
	pub intel: PriceIntelNetwork,
	pub transit: TransitSystem,
}

impl TradeWorld {
	pub fn new() -> Self {
		Self::default()
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use slotmap::SlotMap;
	use smallvec::smallvec;

	fn make_ids() -> (LocationId, LocationId, LocationId, GoodId) {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(());
		let b = locs.insert(());
		let c = locs.insert(());
		let mut goods: SlotMap<GoodId, ()> = SlotMap::with_key();
		let grain = goods.insert(());
		(a, b, c, grain)
	}

	#[test]
	fn rumor_aging_and_decay() {
		let (a, b, _, grain) = make_ids();
		let mut network = PriceIntelNetwork::new();

		let intel = network.intel.entry(a).or_default();
		intel.rumors.insert(
			(grain, b),
			PriceRumor {
				good: grain,
				target: b,
				believed_price: 5.0,
				confidence: 1.0,
				age_days: 0,
			},
		);

		// Age for 20 days.
		for _ in 0..20 {
			network.daily_age_rumors();
		}

		let rumor = &network.intel[&a].rumors[&(grain, b)];
		assert_eq!(rumor.age_days, 20);
		assert!(rumor.confidence < 0.5, "confidence should have decayed");
	}

	#[test]
	fn rumor_expires_after_max_age() {
		let (a, b, _, grain) = make_ids();
		let mut network = PriceIntelNetwork::new();

		let intel = network.intel.entry(a).or_default();
		intel.rumors.insert(
			(grain, b),
			PriceRumor {
				good: grain,
				target: b,
				believed_price: 5.0,
				confidence: 1.0,
				age_days: 0,
			},
		);

		for _ in 0..MAX_RUMOR_AGE + 5 {
			network.daily_age_rumors();
		}

		assert!(
			network.intel[&a].rumors.is_empty(),
			"old rumors should be pruned"
		);
	}

	#[test]
	fn shipment_delivery() {
		let (a, b, _, grain) = make_ids();
		let mut transit = TransitSystem::new();
		let mut economies = EconomyWorld::new();

		// Initialize source economy.
		let econ_a = economies.get_or_create(a);
		econ_a.production.insert(grain, 10.0);

		let decisions = vec![TradeDecision {
			from: a,
			to: b,
			good: grain,
			quantity: 5.0,
		}];

		let mut transit_times = HashMap::new();
		transit_times.insert((a, b), 3u8);

		let spoilage = HashMap::new();
		transit.dispatch(&decisions, &transit_times, &spoilage, &mut economies);

		assert_eq!(transit.shipment_count(), 1);
		// Source should have reduced production.
		assert!((economies.local[&a].production[&grain] - 5.0).abs() < 0.1);

		// Advance 3 days.
		for _ in 0..3 {
			transit.daily_advance(&mut economies);
		}

		assert_eq!(transit.shipment_count(), 0);
		// Destination should have received goods (minus some spoilage).
		assert!(economies.local[&b].production[&grain] > 4.0);
	}

	#[test]
	fn shipment_spoilage() {
		let (a, b, _, grain) = make_ids();
		let mut transit = TransitSystem::new();
		let mut economies = EconomyWorld::new();

		let econ_a = economies.get_or_create(a);
		econ_a.production.insert(grain, 10.0);

		let decisions = vec![TradeDecision {
			from: a,
			to: b,
			good: grain,
			quantity: 10.0,
		}];

		let mut transit_times = HashMap::new();
		transit_times.insert((a, b), 5u8);

		let mut spoilage_rates = HashMap::new();
		spoilage_rates.insert((a, b), 0.10); // 10% per day

		transit.dispatch(&decisions, &transit_times, &spoilage_rates, &mut economies);

		for _ in 0..5 {
			transit.daily_advance(&mut economies);
		}

		// 10 * (0.9)^5 ≈ 5.9
		let delivered = economies.local[&b].production[&grain];
		assert!(
			delivered > 5.0 && delivered < 7.0,
			"expected ~5.9, got {delivered}"
		);
	}

	#[test]
	fn interception_captures_goods() {
		let (a, b, _, grain) = make_ids();
		let mut transit = TransitSystem::new();
		let mut economies = EconomyWorld::new();

		let econ_a = economies.get_or_create(a);
		econ_a.production.insert(grain, 10.0);

		let decisions = vec![TradeDecision {
			from: a,
			to: b,
			good: grain,
			quantity: 10.0,
		}];

		let mut transit_times = HashMap::new();
		transit_times.insert((a, b), 3u8);

		transit.dispatch(&decisions, &transit_times, &HashMap::new(), &mut economies);

		// Intercept 50%.
		let captured = transit.intercept(a, b, 0.5);
		assert!(captured > 4.0);

		// Remaining in transit should be ~half.
		assert!(transit.shipments[0].quantity < 6.0);
	}
}
