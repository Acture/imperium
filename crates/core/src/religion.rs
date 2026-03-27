use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use slotmap::SlotMap;

use crate::ids::{ReligionGroupId, ReligionId, TitleId};

/// Discrete doctrine positions that define a religion's identity.
///
/// Tags are boolean positions (trinitarian yes/no, papal supremacy yes/no).
/// Params are continuous values (orthodoxy 0–1, militancy 0–1).
///
/// Compatibility between religions is measured by doctrine distance:
/// low distance = schismatic (similar but split), high distance = heathen.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Doctrine {
	/// Boolean doctrine positions (e.g. "trinitarian" → true).
	pub tags: HashMap<String, bool>,
	/// Continuous doctrine parameters (e.g. "orthodoxy" → 0.8).
	pub params: HashMap<String, f32>,
}

impl Doctrine {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn with_tag(mut self, name: impl Into<String>, value: bool) -> Self {
		self.tags.insert(name.into(), value);
		self
	}

	pub fn with_param(mut self, name: impl Into<String>, value: f32) -> Self {
		self.params.insert(name.into(), value);
		self
	}

	/// Count of differing boolean tags between two doctrines.
	/// Tags present in one but not the other count as different.
	pub fn tag_distance(&self, other: &Doctrine) -> u32 {
		let all_tags: std::collections::HashSet<&str> = self
			.tags
			.keys()
			.chain(other.tags.keys())
			.map(|s| s.as_str())
			.collect();

		all_tags
			.iter()
			.filter(|&&tag| {
				let a = self.tags.get(tag).copied().unwrap_or(false);
				let b = other.tags.get(tag).copied().unwrap_or(false);
				a != b
			})
			.count() as u32
	}

	/// Are two doctrines heretical to each other (distance above threshold)?
	pub fn is_heretical(&self, other: &Doctrine, threshold: u32) -> bool {
		self.tag_distance(other) >= threshold
	}

	/// Create a split doctrine: copy self, flip specified tags.
	pub fn split_with(&self, changes: &[(String, bool)]) -> Doctrine {
		let mut new = self.clone();
		for (tag, value) in changes {
			new.tags.insert(tag.clone(), *value);
		}
		new
	}
}

/// A religion (or denomination/sect).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Religion {
	pub name: String,
	pub group: ReligionGroupId,
	pub doctrine: Doctrine,
	/// What this religion split from (None = original).
	pub parent: Option<ReligionId>,
	/// The head religious title (e.g. Papacy, Caliphate).
	/// Uses the same Title system as secular governance — tagged "religious".
	pub head_title: Option<TitleId>,
}

/// A religion group (e.g. "Christianity", "Islam", "Buddhism").
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReligionGroup {
	pub name: String,
}

/// Manages all religions and groups.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReligionWorld {
	pub religions: SlotMap<ReligionId, Religion>,
	pub groups: SlotMap<ReligionGroupId, ReligionGroup>,
}

impl ReligionWorld {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn create_group(&mut self, name: impl Into<String>) -> ReligionGroupId {
		self.groups.insert(ReligionGroup { name: name.into() })
	}

	pub fn create_religion(
		&mut self,
		name: impl Into<String>,
		group: ReligionGroupId,
		doctrine: Doctrine,
	) -> ReligionId {
		self.religions.insert(Religion {
			name: name.into(),
			group,
			doctrine,
			parent: None,
			head_title: None,
		})
	}

	/// Split a new religion from an existing one with changed doctrines.
	pub fn split_religion(
		&mut self,
		parent: ReligionId,
		new_name: impl Into<String>,
		doctrine_changes: &[(String, bool)],
	) -> Option<ReligionId> {
		let parent_rel = self.religions.get(parent)?;
		let new_doctrine = parent_rel.doctrine.split_with(doctrine_changes);
		let group = parent_rel.group;

		let id = self.religions.insert(Religion {
			name: new_name.into(),
			group,
			doctrine: new_doctrine,
			parent: Some(parent),
			head_title: None,
		});

		Some(id)
	}

	/// Get doctrine distance between two religions.
	pub fn doctrine_distance(&self, a: ReligionId, b: ReligionId) -> u32 {
		match (self.religions.get(a), self.religions.get(b)) {
			(Some(ra), Some(rb)) => ra.doctrine.tag_distance(&rb.doctrine),
			_ => u32::MAX,
		}
	}

	/// Are two religions in the same group?
	pub fn same_group(&self, a: ReligionId, b: ReligionId) -> bool {
		match (self.religions.get(a), self.religions.get(b)) {
			(Some(ra), Some(rb)) => ra.group == rb.group,
			_ => false,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn christian_doctrine() -> Doctrine {
		Doctrine::new()
			.with_tag("trinitarian", true)
			.with_tag("papal_supremacy", true)
			.with_tag("iconoclasm", false)
			.with_tag("clerical_celibacy", true)
			.with_param("orthodoxy", 0.7)
			.with_param("militancy", 0.3)
	}

	#[test]
	fn doctrine_distance_zero_for_identical() {
		let d = christian_doctrine();
		assert_eq!(d.tag_distance(&d), 0);
	}

	#[test]
	fn doctrine_distance_counts_differences() {
		let catholic = christian_doctrine();
		let orthodox = Doctrine::new()
			.with_tag("trinitarian", true)
			.with_tag("papal_supremacy", false)  // different
			.with_tag("iconoclasm", true)        // different
			.with_tag("clerical_celibacy", false); // different

		assert_eq!(catholic.tag_distance(&orthodox), 3);
	}

	#[test]
	fn heretical_threshold() {
		let catholic = christian_doctrine();
		let orthodox = catholic.split_with(&[
			("papal_supremacy".into(), false),
			("iconoclasm".into(), true),
		]);

		assert!(!catholic.is_heretical(&orthodox, 3)); // distance 2 < threshold 3
		assert!(catholic.is_heretical(&orthodox, 2));   // distance 2 >= threshold 2
	}

	#[test]
	fn split_religion() {
		let mut world = ReligionWorld::new();
		let christianity = world.create_group("Christianity");

		let catholic = world.create_religion("Catholic", christianity, christian_doctrine());
		let protestant = world.split_religion(
			catholic,
			"Protestant",
			&[
				("papal_supremacy".into(), false),
				("clerical_celibacy".into(), false),
			],
		);

		assert!(protestant.is_some());
		let prot_id = protestant.unwrap();

		// Same group.
		assert!(world.same_group(catholic, prot_id));

		// Distance = 2 (papal_supremacy + clerical_celibacy).
		assert_eq!(world.doctrine_distance(catholic, prot_id), 2);

		// Parent link.
		assert_eq!(world.religions[prot_id].parent, Some(catholic));
	}

	#[test]
	fn different_religion_groups() {
		let mut world = ReligionWorld::new();
		let christianity = world.create_group("Christianity");
		let islam = world.create_group("Islam");

		let catholic = world.create_religion("Catholic", christianity, Doctrine::new());
		let sunni = world.create_religion("Sunni", islam, Doctrine::new());

		assert!(!world.same_group(catholic, sunni));
	}
}
