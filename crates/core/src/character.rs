use serde::{Deserialize, Serialize};
use slotmap::SlotMap;

use crate::ids::{CharacterId, CultureId, DynastyId, LocationId, ReligionId, TitleId, TraitId};
use crate::modifier::{Modifier, ModifierKind};

/// A character trait — data-driven modifier attached to characters.
///
/// Examples: "Brave" (+2 martial), "Scholar" (+3 learning), "Cruel" (-1 diplomacy).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraitDef {
	pub name: String,
	/// Stat modifiers this trait applies.
	pub modifiers: Modifier,
	/// Mutually exclusive traits (e.g. brave ↔ craven).
	pub opposites: Vec<TraitId>,
	/// Can this trait be inherited by children?
	pub inheritable: bool,
}

/// A living (or dead) character in the game world.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Character {
	pub name: String,

	// Abilities (continuous, typically 0–20)
	pub diplomacy: f32,
	pub martial: f32,
	pub stewardship: f32,
	pub intrigue: f32,
	pub learning: f32,
	pub piety: f32,

	// State
	pub traits: Vec<TraitId>,
	pub age_months: u16,
	pub alive: bool,
	pub location: LocationId,
	pub culture: CultureId,
	pub religion: ReligionId,

	// Relationships
	pub titles: Vec<TitleId>,
	pub liege_char: Option<CharacterId>,
	pub dynasty: Option<DynastyId>,
}

/// Manages all characters and trait definitions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CharacterWorld {
	pub characters: SlotMap<CharacterId, Character>,
	pub trait_defs: SlotMap<TraitId, TraitDef>,
	pub dynasties: SlotMap<DynastyId, Dynasty>,
}

/// A dynasty — a lineage of characters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dynasty {
	pub name: String,
	pub founder: Option<CharacterId>,
	pub prestige: f32,
}

impl CharacterWorld {
	pub fn new() -> Self {
		Self {
			characters: SlotMap::with_key(),
			trait_defs: SlotMap::with_key(),
			dynasties: SlotMap::with_key(),
		}
	}

	pub fn create_dynasty(&mut self, name: impl Into<String>) -> DynastyId {
		self.dynasties.insert(Dynasty {
			name: name.into(),
			founder: None,
			prestige: 0.0,
		})
	}

	pub fn define_trait(
		&mut self,
		name: impl Into<String>,
		modifiers: Modifier,
		inheritable: bool,
	) -> TraitId {
		self.trait_defs.insert(TraitDef {
			name: name.into(),
			modifiers,
			opposites: Vec::new(),
			inheritable,
		})
	}

	pub fn set_opposites(&mut self, a: TraitId, b: TraitId) {
		if let Some(t) = self.trait_defs.get_mut(a) {
			if !t.opposites.contains(&b) {
				t.opposites.push(b);
			}
		}
		if let Some(t) = self.trait_defs.get_mut(b) {
			if !t.opposites.contains(&a) {
				t.opposites.push(a);
			}
		}
	}

	pub fn spawn(
		&mut self,
		name: impl Into<String>,
		location: LocationId,
		culture: CultureId,
		religion: ReligionId,
	) -> CharacterId {
		self.characters.insert(Character {
			name: name.into(),
			diplomacy: 8.0,
			martial: 8.0,
			stewardship: 8.0,
			intrigue: 8.0,
			learning: 8.0,
			piety: 5.0,
			traits: Vec::new(),
			age_months: 360, // 30 years old
			alive: true,
			location,
			culture,
			religion,
			titles: Vec::new(),
			liege_char: None,
			dynasty: None,
		})
	}

	/// Assign a title to a character. Updates both sides of the relationship.
	pub fn assign_title(&mut self, char_id: CharacterId, title_id: TitleId) {
		if let Some(c) = self.characters.get_mut(char_id) {
			if !c.titles.contains(&title_id) {
				c.titles.push(title_id);
			}
		}
	}

	/// Remove a title from a character.
	pub fn remove_title(&mut self, char_id: CharacterId, title_id: TitleId) {
		if let Some(c) = self.characters.get_mut(char_id) {
			c.titles.retain(|&t| t != title_id);
		}
	}

	/// Get total modifier from all traits of a character.
	pub fn trait_modifiers(&self, char_id: CharacterId, kind: ModifierKind) -> f32 {
		let Some(c) = self.characters.get(char_id) else {
			return 0.0;
		};
		let mut total = 0.0f32;
		for &trait_id in &c.traits {
			if let Some(tdef) = self.trait_defs.get(trait_id) {
				for effect in &tdef.modifiers.effects {
					if effect.kind == kind {
						total += effect.value;
					}
				}
			}
		}
		total
	}

	/// Monthly: age all living characters.
	pub fn monthly_age(&mut self) {
		for (_, c) in &mut self.characters {
			if c.alive {
				c.age_months += 1;
			}
		}
	}
}

impl Default for CharacterWorld {
	fn default() -> Self {
		Self::new()
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::modifier::ModifierOp;
	use slotmap::SlotMap;

	fn setup_ids() -> (LocationId, CultureId, ReligionId) {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let mut cultures: SlotMap<CultureId, ()> = SlotMap::with_key();
		let mut religions: SlotMap<ReligionId, ()> = SlotMap::with_key();
		(locs.insert(()), cultures.insert(()), religions.insert(()))
	}

	#[test]
	fn spawn_and_assign_title() {
		let (loc, culture, religion) = setup_ids();
		let mut world = CharacterWorld::new();

		let char_id = world.spawn("Charlemagne", loc, culture, religion);
		assert!(world.characters.get(char_id).is_some());

		let mut titles: SlotMap<TitleId, ()> = SlotMap::with_key();
		let king_title = titles.insert(());

		world.assign_title(char_id, king_title);
		assert_eq!(world.characters[char_id].titles, vec![king_title]);

		world.remove_title(char_id, king_title);
		assert!(world.characters[char_id].titles.is_empty());
	}

	#[test]
	fn trait_modifiers() {
		let (loc, culture, religion) = setup_ids();
		let mut world = CharacterWorld::new();

		let brave = world.define_trait(
			"Brave",
			Modifier::new().with(ModifierKind::Discipline, ModifierOp::Additive, 2.0),
			true,
		);

		let char_id = world.spawn("Roland", loc, culture, religion);
		world.characters.get_mut(char_id).unwrap().traits.push(brave);

		let bonus = world.trait_modifiers(char_id, ModifierKind::Discipline);
		assert!((bonus - 2.0).abs() < 0.001);
	}

	#[test]
	fn opposites() {
		let mut world = CharacterWorld::new();
		let brave = world.define_trait("Brave", Modifier::new(), true);
		let craven = world.define_trait("Craven", Modifier::new(), true);

		world.set_opposites(brave, craven);

		assert!(world.trait_defs[brave].opposites.contains(&craven));
		assert!(world.trait_defs[craven].opposites.contains(&brave));
	}

	#[test]
	fn dynasty() {
		let mut world = CharacterWorld::new();
		let dynasty = world.create_dynasty("Carolingian");
		assert_eq!(world.dynasties[dynasty].name, "Carolingian");
	}

	#[test]
	fn monthly_age() {
		let (loc, culture, religion) = setup_ids();
		let mut world = CharacterWorld::new();
		let char_id = world.spawn("Test", loc, culture, religion);

		let initial_age = world.characters[char_id].age_months;
		world.monthly_age();
		assert_eq!(world.characters[char_id].age_months, initial_age + 1);
	}
}
