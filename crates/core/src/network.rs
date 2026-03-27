//! Overlay Network — secondary networks formed by agents (people/entities)
//! moving on top of the geographic adjacency graph.
//!
//! The geographic network is Layer 0 (physical roads/sea lanes).
//! Overlay networks are Layer 1+ — formed by specific agent types
//! (merchants, scholars, spies, missionaries, etc.) present at locations.
//!
//! A location with no merchants has no trade information edge,
//! even if geographically adjacent to a trade hub.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::ids::LocationId;

/// Properties of an overlay edge between two locations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeProperties {
	/// How much information can flow per tick. Proportional to agent count.
	pub bandwidth: f32,
	/// How noisy the channel is. 0.0 = perfect, 1.0 = pure noise.
	/// Affected by: cultural distance, terrain, security.
	pub noise: f32,
}

/// A single edge in an overlay network.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayEdge {
	pub from: LocationId,
	pub to: LocationId,
	pub properties: EdgeProperties,
}

/// A channel defines how a specific type of agent creates overlay edges.
///
/// Implement this trait to create custom information channels.
/// The overlay network will call `compute_edge` for each pair of
/// adjacent locations to determine if an edge exists and its properties.
pub trait Channel {
	/// Human-readable name (e.g., "Merchant Network", "Scholar Network").
	fn name(&self) -> &str;

	/// Compute edge properties between two adjacent locations.
	/// Returns `None` if no edge exists (no agents of this type present).
	///
	/// `context` provides read-only access to game state needed for the computation.
	fn compute_edge(
		&self,
		from: LocationId,
		to: LocationId,
		context: &dyn ChannelContext,
	) -> Option<EdgeProperties>;
}

/// Read-only context passed to Channel::compute_edge.
/// Channels query this to check for agent presence, cultural distances, etc.
///
/// This is a trait so that different game states can provide context
/// without the Channel needing to know about the full GameState.
pub trait ChannelContext {
	/// How many agents of a given job type are at this location?
	fn agent_count(&self, loc: LocationId, job: &str) -> f32;
	/// Cultural distance between two locations (0.0 = same, 1.0 = max different).
	fn cultural_distance(&self, a: LocationId, b: LocationId) -> f32;
	/// Infrastructure quality of the edge (0.0 = no road, 1.0 = paved highway).
	fn infrastructure(&self, from: LocationId, to: LocationId) -> f32;
	/// Is this edge safe? (0.0 = war zone, 1.0 = perfectly safe).
	fn safety(&self, from: LocationId, to: LocationId) -> f32;
}

/// An overlay network: the set of edges formed by one channel type.
///
/// Rebuilt periodically (e.g., monthly) from the channel definition,
/// not every tick — edge topology changes slowly.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OverlayNet {
	/// Edges indexed by source location for fast lookup.
	pub edges_from: HashMap<LocationId, SmallVec<[OverlayEdge; 4]>>,
	/// All locations that participate in this network.
	pub active_locations: Vec<LocationId>,
}

impl OverlayNet {
	pub fn new() -> Self {
		Self::default()
	}

	/// Rebuild the overlay network from a channel definition and geographic adjacency.
	pub fn rebuild(
		&mut self,
		channel: &dyn Channel,
		geo_adjacency: &HashMap<LocationId, SmallVec<[LocationId; 6]>>,
		context: &dyn ChannelContext,
	) {
		self.edges_from.clear();
		self.active_locations.clear();

		let mut active_set = std::collections::HashSet::new();

		for (&loc, neighbors) in geo_adjacency {
			for &neighbor in neighbors {
				if let Some(props) = channel.compute_edge(loc, neighbor, context) {
					let edge = OverlayEdge {
						from: loc,
						to: neighbor,
						properties: props,
					};
					self.edges_from.entry(loc).or_default().push(edge);
					active_set.insert(loc);
					active_set.insert(neighbor);
				}
			}
		}

		self.active_locations = active_set.into_iter().collect();
	}

	/// Get all outgoing edges from a location.
	pub fn edges_from(&self, loc: LocationId) -> &[OverlayEdge] {
		self.edges_from
			.get(&loc)
			.map(|v| v.as_slice())
			.unwrap_or(&[])
	}

	/// Check if a location participates in this network.
	pub fn is_active(&self, loc: LocationId) -> bool {
		self.edges_from.contains_key(&loc)
	}

	/// Total number of edges in the network.
	pub fn edge_count(&self) -> usize {
		self.edges_from.values().map(|v| v.len()).sum()
	}
}

/// Registry of all overlay networks, keyed by channel name.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OverlayNetworks {
	pub networks: HashMap<String, OverlayNet>,
}

impl OverlayNetworks {
	pub fn new() -> Self {
		Self::default()
	}

	/// Rebuild a specific channel's overlay network.
	pub fn rebuild_channel(
		&mut self,
		channel: &dyn Channel,
		geo_adjacency: &HashMap<LocationId, SmallVec<[LocationId; 6]>>,
		context: &dyn ChannelContext,
	) {
		let net = self
			.networks
			.entry(channel.name().to_string())
			.or_default();
		net.rebuild(channel, geo_adjacency, context);
	}

	/// Get a specific overlay network by channel name.
	pub fn get(&self, channel_name: &str) -> Option<&OverlayNet> {
		self.networks.get(channel_name)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use smallvec::smallvec;

	/// A simple test channel: creates an edge if both locations have agents.
	struct TestChannel;

	impl Channel for TestChannel {
		fn name(&self) -> &str {
			"test"
		}

		fn compute_edge(
			&self,
			from: LocationId,
			to: LocationId,
			context: &dyn ChannelContext,
		) -> Option<EdgeProperties> {
			let from_agents = context.agent_count(from, "merchant");
			let to_agents = context.agent_count(to, "merchant");

			if from_agents > 0.0 && to_agents > 0.0 {
				Some(EdgeProperties {
					bandwidth: (from_agents + to_agents) * 0.5,
					noise: 0.1,
				})
			} else {
				None
			}
		}
	}

	struct TestContext {
		agents: HashMap<LocationId, f32>,
	}

	impl ChannelContext for TestContext {
		fn agent_count(&self, loc: LocationId, _job: &str) -> f32 {
			self.agents.get(&loc).copied().unwrap_or(0.0)
		}
		fn cultural_distance(&self, _a: LocationId, _b: LocationId) -> f32 {
			0.0
		}
		fn infrastructure(&self, _from: LocationId, _to: LocationId) -> f32 {
			1.0
		}
		fn safety(&self, _from: LocationId, _to: LocationId) -> f32 {
			1.0
		}
	}

	#[test]
	fn overlay_only_where_agents_exist() {
		use slotmap::SlotMap;

		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(()); // has merchants
		let b = locs.insert(()); // has merchants
		let c = locs.insert(()); // NO merchants

		let mut adj: HashMap<LocationId, SmallVec<[LocationId; 6]>> = HashMap::new();
		adj.insert(a, smallvec![b, c]);
		adj.insert(b, smallvec![a, c]);
		adj.insert(c, smallvec![a, b]);

		let mut agents = HashMap::new();
		agents.insert(a, 10.0);
		agents.insert(b, 5.0);
		// c has no agents

		let context = TestContext { agents };
		let channel = TestChannel;

		let mut net = OverlayNet::new();
		net.rebuild(&channel, &adj, &context);

		// A↔B should have edges (both have agents).
		assert!(!net.edges_from(a).is_empty());
		assert!(net.edges_from(a).iter().any(|e| e.to == b));

		// A→C and B→C should NOT have edges (C has no agents).
		assert!(!net.edges_from(a).iter().any(|e| e.to == c));
		assert!(!net.edges_from(b).iter().any(|e| e.to == c));

		// C should have no outgoing edges.
		assert!(net.edges_from(c).is_empty());
	}

	#[test]
	fn bandwidth_scales_with_agents() {
		use slotmap::SlotMap;

		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(());
		let b = locs.insert(());

		let mut adj: HashMap<LocationId, SmallVec<[LocationId; 6]>> = HashMap::new();
		adj.insert(a, smallvec![b]);
		adj.insert(b, smallvec![a]);

		let mut agents = HashMap::new();
		agents.insert(a, 100.0);
		agents.insert(b, 50.0);

		let context = TestContext { agents };
		let channel = TestChannel;

		let mut net = OverlayNet::new();
		net.rebuild(&channel, &adj, &context);

		let edge = &net.edges_from(a)[0];
		assert!((edge.properties.bandwidth - 75.0).abs() < 0.01);
	}
}
