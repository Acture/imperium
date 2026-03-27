use std::collections::HashMap;

use imperium_core::{AdminNodeId, CultureId, LocationId, PolityId, ReligionId};
use serde::{Deserialize, Serialize};
use slotmap::SlotMap;

use crate::geography::Geography;

/// Administrative tier definition — each country defines its own tiers.
/// e.g., France: ["Commune" (level 0), "Département" (level 1), "Région" (level 2)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminTier {
	pub name: String,
	/// 0 = lowest tier (directly manages locations), higher = more abstract.
	pub level: u8,
}

/// What an admin node contains: either locations (leaf) or child nodes (branch).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AdminChildren {
	Locations(Vec<LocationId>),
	Nodes(Vec<AdminNodeId>),
}

/// Cached aggregate data, computed from locations.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminCached {
	pub total_dev: f32,
	pub total_pop: u32,
	pub location_count: usize,
	pub dominant_culture: Option<CultureId>,
	pub dominant_religion: Option<ReligionId>,
	pub fully_controlled: bool,
	pub dirty: bool,
}

/// A node in the administrative tree.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminNode {
	pub name: String,
	pub tier_level: u8,
	pub parent: Option<AdminNodeId>,
	pub children: AdminChildren,
	pub cached: AdminCached,
}

/// A single country's complete administrative system.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminSystem {
	pub country: PolityId,
	pub tiers: Vec<AdminTier>,
	pub nodes: SlotMap<AdminNodeId, AdminNode>,
	pub root_nodes: Vec<AdminNodeId>,
	/// Index: location → leaf node containing it.
	pub location_to_node: HashMap<LocationId, AdminNodeId>,
}

impl AdminSystem {
	pub fn new(country: PolityId, tiers: Vec<AdminTier>) -> Self {
		Self {
			country,
			tiers,
			nodes: SlotMap::with_key(),
			root_nodes: Vec::new(),
			location_to_node: HashMap::new(),
		}
	}

	/// Create a new admin node.
	pub fn create_node(
		&mut self,
		name: impl Into<String>,
		tier_level: u8,
		parent: Option<AdminNodeId>,
	) -> AdminNodeId {
		let children = if tier_level == 0 {
			AdminChildren::Locations(Vec::new())
		} else {
			AdminChildren::Nodes(Vec::new())
		};

		let id = self.nodes.insert(AdminNode {
			name: name.into(),
			tier_level,
			parent,
			children,
			cached: AdminCached {
				dirty: true,
				..Default::default()
			},
		});

		if let Some(parent_id) = parent {
			if let Some(parent_node) = self.nodes.get_mut(parent_id)
				&& let AdminChildren::Nodes(ref mut kids) = parent_node.children {
					kids.push(id);
				}
		} else {
			self.root_nodes.push(id);
		}

		id
	}

	/// Assign a location to a leaf node (tier_level == 0).
	pub fn assign_location(&mut self, loc: LocationId, node: AdminNodeId) {
		// Remove from previous node if any.
		if let Some(&old_node) = self.location_to_node.get(&loc) {
			if let Some(n) = self.nodes.get_mut(old_node) {
				if let AdminChildren::Locations(ref mut locs) = n.children {
					locs.retain(|&l| l != loc);
				}
				n.cached.dirty = true;
			}
			self.mark_ancestors_dirty(old_node);
		}

		// Add to new node.
		if let Some(n) = self.nodes.get_mut(node) {
			if let AdminChildren::Locations(ref mut locs) = n.children
				&& !locs.contains(&loc) {
					locs.push(loc);
				}
			n.cached.dirty = true;
		}
		self.location_to_node.insert(loc, node);
		self.mark_ancestors_dirty(node);
	}

	/// Remove a location from the admin system entirely.
	pub fn remove_location(&mut self, loc: LocationId) {
		if let Some(node_id) = self.location_to_node.remove(&loc) {
			if let Some(n) = self.nodes.get_mut(node_id) {
				if let AdminChildren::Locations(ref mut locs) = n.children {
					locs.retain(|&l| l != loc);
				}
				n.cached.dirty = true;
			}
			self.mark_ancestors_dirty(node_id);
		}
	}

	/// Move a node to a new parent.
	pub fn reparent_node(&mut self, node: AdminNodeId, new_parent: AdminNodeId) {
		// Remove from old parent.
		let old_parent = self.nodes.get(node).and_then(|n| n.parent);
		if let Some(old_pid) = old_parent {
			if let Some(p) = self.nodes.get_mut(old_pid) {
				if let AdminChildren::Nodes(ref mut kids) = p.children {
					kids.retain(|&k| k != node);
				}
				p.cached.dirty = true;
			}
			self.mark_ancestors_dirty(old_pid);
		} else {
			self.root_nodes.retain(|&r| r != node);
		}

		// Add to new parent.
		if let Some(p) = self.nodes.get_mut(new_parent) {
			if let AdminChildren::Nodes(ref mut kids) = p.children {
				kids.push(node);
			}
			p.cached.dirty = true;
		}
		if let Some(n) = self.nodes.get_mut(node) {
			n.parent = Some(new_parent);
		}
		self.mark_ancestors_dirty(new_parent);
	}

	/// Split: extract some locations from a leaf node into a new sibling node.
	pub fn split_node(
		&mut self,
		from: AdminNodeId,
		locations_to_move: &[LocationId],
		new_name: impl Into<String>,
	) -> Option<AdminNodeId> {
		let (tier_level, parent) = {
			let node = self.nodes.get(from)?;
			(node.tier_level, node.parent)
		};

		let new_id = self.create_node(new_name, tier_level, parent);

		// Move locations.
		for &loc in locations_to_move {
			self.assign_location(loc, new_id);
		}

		Some(new_id)
	}

	/// Merge: move all children from `source` into `target`, then remove `source`.
	pub fn merge_nodes(&mut self, source: AdminNodeId, target: AdminNodeId) {
		let children = self.nodes.get(source).map(|n| n.children.clone());

		if let Some(children) = children {
			match children {
				AdminChildren::Locations(locs) => {
					for loc in locs {
						self.assign_location(loc, target);
					}
				}
				AdminChildren::Nodes(kids) => {
					for kid in kids {
						self.reparent_node(kid, target);
					}
				}
			}
		}

		// Remove source from its parent.
		let parent = self.nodes.get(source).and_then(|n| n.parent);
		if let Some(pid) = parent {
			if let Some(p) = self.nodes.get_mut(pid)
				&& let AdminChildren::Nodes(ref mut kids) = p.children {
					kids.retain(|&k| k != source);
				}
		} else {
			self.root_nodes.retain(|&r| r != source);
		}
		self.nodes.remove(source);
	}

	/// Add a new administrative tier.
	pub fn add_tier(&mut self, name: impl Into<String>, level: u8) {
		self.tiers.push(AdminTier {
			name: name.into(),
			level,
		});
		self.tiers.sort_by_key(|t| t.level);
	}

	/// Recalculate cached data for a node from its children/locations.
	pub fn recalculate_cache(&mut self, node: AdminNodeId, geo: &Geography) {
		// Collect child data first to avoid borrow issues.
		let child_data = match self.nodes.get(node).map(|n| &n.children) {
			Some(AdminChildren::Locations(locs)) => {
				let mut dev = 0.0f32;
				let mut count = 0usize;
				let mut controlled = true;
				for &loc_id in locs {
					if let Some(loc) = geo.locations.get(loc_id) {
						dev += loc.total_dev();
						count += 1;
						if loc.controller != loc.owner {
							controlled = false;
						}
					}
				}
				Some((dev, 0u32, count, controlled))
			}
			Some(AdminChildren::Nodes(kids)) => {
				let kid_ids: Vec<AdminNodeId> = kids.clone();
				// Recursively recalculate children first.
				for &kid in &kid_ids {
					if self.nodes.get(kid).is_some_and(|n| n.cached.dirty) {
						self.recalculate_cache(kid, geo);
					}
				}
				let mut dev = 0.0f32;
				let mut pop = 0u32;
				let mut count = 0usize;
				let mut controlled = true;
				for &kid in &kid_ids {
					if let Some(n) = self.nodes.get(kid) {
						dev += n.cached.total_dev;
						pop += n.cached.total_pop;
						count += n.cached.location_count;
						if !n.cached.fully_controlled {
							controlled = false;
						}
					}
				}
				Some((dev, pop, count, controlled))
			}
			None => None,
		};

		if let Some((dev, pop, count, controlled)) = child_data
			&& let Some(n) = self.nodes.get_mut(node) {
				n.cached.total_dev = dev;
				n.cached.total_pop = pop;
				n.cached.location_count = count;
				n.cached.fully_controlled = controlled;
				n.cached.dirty = false;
			}
	}

	/// Recalculate all dirty caches.
	pub fn recalculate_all_dirty(&mut self, geo: &Geography) {
		let roots: Vec<AdminNodeId> = self.root_nodes.clone();
		for root in roots {
			if self.nodes.get(root).is_some_and(|n| n.cached.dirty) {
				self.recalculate_cache(root, geo);
			}
		}
	}

	/// Mark all ancestors of a node as dirty.
	fn mark_ancestors_dirty(&mut self, node: AdminNodeId) {
		let mut current = self.nodes.get(node).and_then(|n| n.parent);
		while let Some(pid) = current {
			if let Some(p) = self.nodes.get_mut(pid) {
				p.cached.dirty = true;
				current = p.parent;
			} else {
				break;
			}
		}
	}

	/// Get all locations managed by this admin system.
	pub fn all_locations(&self) -> Vec<LocationId> {
		self.location_to_node.keys().copied().collect()
	}

	/// Get the full path from a node to the root (node names).
	pub fn node_path(&self, node: AdminNodeId) -> Vec<String> {
		let mut path = Vec::new();
		let mut current = Some(node);
		while let Some(nid) = current {
			if let Some(n) = self.nodes.get(nid) {
				path.push(n.name.clone());
				current = n.parent;
			} else {
				break;
			}
		}
		path.reverse();
		path
	}

	/// Get tier name for a given level.
	pub fn tier_name(&self, level: u8) -> Option<&str> {
		self.tiers
			.iter()
			.find(|t| t.level == level)
			.map(|t| t.name.as_str())
	}
}

/// Global administrative state: one AdminSystem per country.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminWorld {
	pub systems: HashMap<PolityId, AdminSystem>,
}

impl AdminWorld {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn create_system(&mut self, country: PolityId, tiers: Vec<AdminTier>) {
		self.systems
			.insert(country, AdminSystem::new(country, tiers));
	}

	pub fn get(&self, country: PolityId) -> Option<&AdminSystem> {
		self.systems.get(&country)
	}

	pub fn get_mut(&mut self, country: PolityId) -> Option<&mut AdminSystem> {
		self.systems.get_mut(&country)
	}

	/// Recalculate all dirty caches across all countries.
	pub fn recalculate_all_dirty(&mut self, geo: &Geography) {
		for system in self.systems.values_mut() {
			system.recalculate_all_dirty(geo);
		}
	}

	/// Transfer a location from one country's admin to another's.
	/// Removes from source, adds to a leaf node in target (or creates one).
	pub fn transfer_location(
		&mut self,
		loc: LocationId,
		from: PolityId,
		_to: PolityId,
	) {
		if let Some(sys) = self.systems.get_mut(&from) {
			sys.remove_location(loc);
		}
		// Caller is responsible for assigning to a specific node in the target system.
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::geography::{Location, Terrain};

	fn setup() -> (Geography, AdminSystem, PolityId, Vec<LocationId>) {
		let mut countries: SlotMap<PolityId, ()> = SlotMap::with_key();
		let france = countries.insert(());

		let mut geo = Geography::new();
		let locs: Vec<LocationId> = (0..6)
			.map(|i| {
				geo.create_location(
					Location::new(Terrain::Plains, (i as f32, 0.0))
						.with_owner(france)
						.with_dev(2.0, 3.0, 1.0),
				)
			})
			.collect();

		// France: Commune (level 0) → Département (level 1)
		let tiers = vec![
			AdminTier {
				name: "Commune".into(),
				level: 0,
			},
			AdminTier {
				name: "Département".into(),
				level: 1,
			},
		];
		let admin = AdminSystem::new(france, tiers);

		(geo, admin, france, locs)
	}

	#[test]
	fn create_and_assign() {
		let (geo, mut admin, _, locs) = setup();

		let dept = admin.create_node("Île-de-France", 1, None);
		let paris = admin.create_node("Paris", 0, Some(dept));
		let versailles = admin.create_node("Versailles", 0, Some(dept));

		admin.assign_location(locs[0], paris);
		admin.assign_location(locs[1], paris);
		admin.assign_location(locs[2], versailles);

		assert_eq!(admin.location_to_node[&locs[0]], paris);
		assert_eq!(admin.location_to_node[&locs[1]], paris);
		assert_eq!(admin.location_to_node[&locs[2]], versailles);

		admin.recalculate_cache(dept, &geo);
		let cached = &admin.nodes[dept].cached;
		assert_eq!(cached.location_count, 3);
		assert!((cached.total_dev - 18.0).abs() < 0.001); // 3 locs * (2+3+1)
	}

	#[test]
	fn split_node() {
		let (geo, mut admin, _, locs) = setup();

		let dept = admin.create_node("Île-de-France", 1, None);
		let paris = admin.create_node("Paris", 0, Some(dept));

		for &loc in &locs[0..4] {
			admin.assign_location(loc, paris);
		}

		// Split: move locs 2,3 into new "Banlieue" commune.
		let banlieue = admin
			.split_node(paris, &[locs[2], locs[3]], "Banlieue")
			.unwrap();

		// Paris should have 2, Banlieue should have 2.
		if let AdminChildren::Locations(ref l) = admin.nodes[paris].children {
			assert_eq!(l.len(), 2);
		}
		if let AdminChildren::Locations(ref l) = admin.nodes[banlieue].children {
			assert_eq!(l.len(), 2);
		}

		admin.recalculate_cache(dept, &geo);
		assert_eq!(admin.nodes[dept].cached.location_count, 4);
	}

	#[test]
	fn merge_nodes() {
		let (_geo, mut admin, _, locs) = setup();

		let dept = admin.create_node("Île-de-France", 1, None);
		let paris = admin.create_node("Paris", 0, Some(dept));
		let lyon = admin.create_node("Lyon", 0, Some(dept));

		admin.assign_location(locs[0], paris);
		admin.assign_location(locs[1], lyon);

		admin.merge_nodes(lyon, paris);

		// Paris now has both locations.
		if let AdminChildren::Locations(ref l) = admin.nodes[paris].children {
			assert_eq!(l.len(), 2);
		}
		// Lyon is deleted.
		assert!(admin.nodes.get(lyon).is_none());
	}

	#[test]
	fn node_path() {
		let (_, mut admin, _, _) = setup();

		let region = admin.create_node("France", 1, None);
		let dept = admin.create_node("Île-de-France", 0, Some(region));

		let path = admin.node_path(dept);
		assert_eq!(path, vec!["France", "Île-de-France"]);
	}
}
