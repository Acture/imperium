use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use slotmap::SlotMap;

use crate::ids::{AdminNodeId, CharacterId, LocationId, PolityId, TitleId};

/// How governance fundamentally works under this title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GovernanceKind {
	/// Land-based hereditary rule (European feudalism).
	Feudal,
	/// Appointed officials, often rotating (Chinese 流官).
	Bureaucratic,
	/// Clan/tribe-based leadership.
	Tribal,
	/// Religious authority (Papal States, Caliphate).
	Theocratic,
	/// Elected leadership (republics, free cities).
	Republican,
	/// Military governor with delegated authority (节度使, Exarch).
	MilitaryGovernor,
	/// Personal union / composite monarchy.
	PersonalUnion,
	/// Player-defined governance kind.
	Custom(u16),
}

/// How the title holder is determined when vacated.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SuccessionKind {
	/// Passes to an heir by bloodline rules.
	Hereditary { law: HeredityLaw },
	/// Appointed by the holder of another title.
	Appointed {
		by: TitleId,
		/// If true, holder rotates on a schedule (流官).
		term_limited: bool,
		/// Term length in days (0 = indefinite appointment).
		term_days: u32,
	},
	/// Elected by a defined set of electors.
	Elected { electors: ElectorPool },
	/// Merit-based selection (科举 / civil service exam).
	Meritocratic,
	/// Seized by force / de facto.
	Conquest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HeredityLaw {
	Primogeniture,
	Ultimogeniture,
	Elective,
	Gavelkind,
	Seniority,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ElectorPool {
	/// Specific titles vote (e.g., HRE prince-electors).
	Titles(Vec<TitleId>),
	/// All direct vassals vote.
	Vassals,
	/// Citizens of controlled territory vote.
	Citizens,
}

/// What powers a title grants its holder.
///
/// All fields are fully configurable — players/modders can define
/// any combination to model arbitrary governance structures.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TitlePowers {
	/// Can collect taxes from jurisdiction.
	pub can_tax: bool,
	/// Can raise and command military forces.
	pub can_raise_army: bool,
	/// Can appoint holders of sub-titles.
	pub can_appoint: bool,
	/// Can independently declare war.
	pub can_declare_war: bool,
	/// Can enact laws in jurisdiction.
	pub can_legislate: bool,
	/// Can conduct independent foreign policy.
	pub can_diplomacy: bool,
	/// Can create new sub-titles.
	pub can_create_titles: bool,
	/// Can revoke sub-titles.
	pub can_revoke_titles: bool,
	/// Can modify the administrative structure (split/merge/reparent).
	pub can_admin_reform: bool,

	/// Fraction of tax revenue kept (rest goes to liege). 0.0–1.0.
	pub tax_authority: f32,
	/// Fraction of military levies controlled. 0.0–1.0.
	pub military_authority: f32,
	/// Fraction of trade revenue kept. 0.0–1.0.
	pub trade_authority: f32,
	/// Fraction of religious/cultural policy control. 0.0–1.0.
	pub cultural_authority: f32,
}

impl TitlePowers {
	/// A sovereign with full powers.
	pub fn sovereign() -> Self {
		Self {
			can_tax: true,
			can_raise_army: true,
			can_appoint: true,
			can_declare_war: true,
			can_legislate: true,
			can_diplomacy: true,
			can_create_titles: true,
			can_revoke_titles: true,
			can_admin_reform: true,
			tax_authority: 1.0,
			military_authority: 1.0,
			trade_authority: 1.0,
			cultural_authority: 1.0,
		}
	}

	/// A typical feudal vassal.
	pub fn feudal_vassal() -> Self {
		Self {
			can_tax: true,
			can_raise_army: true,
			can_appoint: true,
			can_declare_war: false,
			can_legislate: false,
			can_diplomacy: false,
			can_create_titles: false,
			can_revoke_titles: false,
			can_admin_reform: false,
			tax_authority: 0.5,
			military_authority: 0.6,
			trade_authority: 0.4,
			cultural_authority: 0.2,
		}
	}

	/// A bureaucratic appointee (流官).
	pub fn bureaucrat() -> Self {
		Self {
			can_tax: true,
			can_raise_army: false,
			can_appoint: false,
			can_declare_war: false,
			can_legislate: false,
			can_diplomacy: false,
			can_create_titles: false,
			can_revoke_titles: false,
			can_admin_reform: false,
			tax_authority: 0.2,
			military_authority: 0.0,
			trade_authority: 0.1,
			cultural_authority: 0.1,
		}
	}

	/// A military governor (节度使).
	pub fn military_governor() -> Self {
		Self {
			can_tax: true,
			can_raise_army: true,
			can_appoint: true,
			can_declare_war: false,
			can_legislate: false,
			can_diplomacy: false,
			can_create_titles: false,
			can_revoke_titles: true,
			can_admin_reform: true,
			tax_authority: 0.7,
			military_authority: 0.9,
			trade_authority: 0.5,
			cultural_authority: 0.3,
		}
	}
}

impl Default for TitlePowers {
	fn default() -> Self {
		Self::bureaucrat()
	}
}

/// A title (头衔) — the fundamental unit of governance.
///
/// Everything from "Emperor of China" to "知县 of some county"
/// is modeled as a Title with different parameters.
///
/// The name, powers, governance kind, and succession rules are all
/// fully configurable — the preset constructors on `TitlePowers` are
/// just convenient defaults, not hard-coded categories.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Title {
	/// Display name — e.g., "Duke of Burgundy", "河北节度使".
	pub name: String,
	/// How governance works under this title.
	pub governance: GovernanceKind,
	/// How the next holder is determined.
	pub succession: SuccessionKind,
	/// What powers this title grants.
	pub powers: TitlePowers,

	/// Who currently holds this title. None = vacant.
	pub holder: Option<CharacterId>,

	/// Direct superior title. None = sovereign (top of the chain).
	pub liege: Option<TitleId>,
	/// Direct subordinate titles.
	pub vassals: Vec<TitleId>,

	/// Which polity this title belongs to.
	pub polity: PolityId,

	/// The admin nodes this title has jurisdiction over.
	pub jurisdiction: Vec<AdminNodeId>,

	/// 0.0 = fully obedient puppet, 1.0 = functionally independent.
	pub autonomy: f32,

	/// Legitimacy of the current holder. 0.0–1.0.
	pub legitimacy: f32,

	/// The "rank" of this title — purely for display and sorting.
	/// Higher = more prestigious. Not enforced mechanically.
	pub rank: u8,

	/// Custom tags for modding/event targeting.
	/// e.g., ["imperial", "military_command", "hereditary_fief"]
	pub tags: Vec<String>,
}

/// A polity ("国") — the emergent political entity formed by a sovereignty tree.
///
/// A polity is NOT the same as a title. It's the aggregate entity that:
/// - Has a name, flag, and diplomatic identity
/// - Is the unit for diplomacy, war, and trade
/// - Contains a tree of titles
///
/// The sovereign title's holder is the polity's ruler.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Polity {
	pub name: String,
	pub tag: String,
	/// The top title of this polity.
	pub sovereign_title: TitleId,
	/// Government form — derived from the sovereign title's governance kind.
	pub government: GovernanceKind,
	/// Capital location — source of control authority.
	pub capital: Option<LocationId>,
}

/// Manages all titles and polities.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GovernanceWorld {
	pub titles: SlotMap<TitleId, Title>,
	pub polities: SlotMap<PolityId, Polity>,
	sovereign_cache: HashMap<TitleId, TitleId>,
}

impl GovernanceWorld {
	pub fn new() -> Self {
		Self {
			titles: SlotMap::with_key(),
			polities: SlotMap::with_key(),
			sovereign_cache: HashMap::new(),
		}
	}

	/// Create a new sovereign polity with its top title.
	pub fn create_polity(
		&mut self,
		name: impl Into<String>,
		tag: impl Into<String>,
		title_name: impl Into<String>,
		governance: GovernanceKind,
		succession: SuccessionKind,
		holder: Option<CharacterId>,
	) -> (PolityId, TitleId) {
		let polity_id = self.polities.insert(Polity {
			name: name.into(),
			tag: tag.into(),
			sovereign_title: TitleId::default(),
			government: governance,
			capital: None,
		});

		let title_id = self.titles.insert(Title {
			name: title_name.into(),
			governance,
			succession,
			powers: TitlePowers::sovereign(),
			holder,
			liege: None,
			vassals: Vec::new(),
			polity: polity_id,
			jurisdiction: Vec::new(),
			autonomy: 0.0,
			legitimacy: 1.0,
			rank: 10,
			tags: Vec::new(),
		});

		self.polities[polity_id].sovereign_title = title_id;
		self.sovereign_cache.insert(title_id, title_id);

		(polity_id, title_id)
	}

	/// Create a subordinate title under an existing title.
	pub fn create_vassal_title(
		&mut self,
		liege: TitleId,
		name: impl Into<String>,
		governance: GovernanceKind,
		succession: SuccessionKind,
		powers: TitlePowers,
		holder: Option<CharacterId>,
	) -> TitleId {
		let polity = self.titles[liege].polity;
		let sovereign = self.find_sovereign(liege);

		let title_id = self.titles.insert(Title {
			name: name.into(),
			governance,
			succession,
			powers,
			holder,
			liege: Some(liege),
			vassals: Vec::new(),
			polity,
			jurisdiction: Vec::new(),
			autonomy: 0.0,
			legitimacy: 1.0,
			rank: 5,
			tags: Vec::new(),
		});

		self.titles[liege].vassals.push(title_id);
		self.sovereign_cache.insert(title_id, sovereign);

		title_id
	}

	/// Assign admin jurisdiction to a title.
	pub fn set_jurisdiction(&mut self, title: TitleId, nodes: Vec<AdminNodeId>) {
		if let Some(t) = self.titles.get_mut(title) {
			t.jurisdiction = nodes;
		}
	}

	/// Find the sovereign title at the top of the chain.
	pub fn find_sovereign(&self, title: TitleId) -> TitleId {
		if let Some(&cached) = self.sovereign_cache.get(&title) {
			return cached;
		}
		let mut current = title;
		while let Some(liege) = self.titles.get(current).and_then(|t| t.liege) {
			current = liege;
		}
		current
	}

	/// Get the polity for a title.
	pub fn polity_of(&self, title: TitleId) -> Option<PolityId> {
		self.titles.get(title).map(|t| t.polity)
	}

	/// Get all titles in a polity.
	pub fn titles_in_polity(&self, polity: PolityId) -> Vec<TitleId> {
		self.titles
			.iter()
			.filter(|(_, t)| t.polity == polity)
			.map(|(id, _)| id)
			.collect()
	}

	/// Get the ruler (holder of sovereign title) of a polity.
	pub fn ruler_of(&self, polity: PolityId) -> Option<CharacterId> {
		let sovereign = self.polities.get(polity)?.sovereign_title;
		self.titles.get(sovereign)?.holder
	}

	/// Get the title chain from a given title up to the sovereign.
	pub fn chain_to_sovereign(&self, title: TitleId) -> Vec<TitleId> {
		let mut chain = vec![title];
		let mut current = title;
		while let Some(liege) = self.titles.get(current).and_then(|t| t.liege) {
			chain.push(liege);
			current = liege;
		}
		chain
	}

	/// Transfer a title from one liege to another.
	pub fn transfer_vassalage(&mut self, title: TitleId, new_liege: TitleId) {
		// Remove from old liege.
		if let Some(old_liege) = self.titles.get(title).and_then(|t| t.liege)
			&& let Some(l) = self.titles.get_mut(old_liege)
		{
			l.vassals.retain(|&v| v != title);
		}

		// Add to new liege.
		let new_polity = self.titles[new_liege].polity;
		if let Some(l) = self.titles.get_mut(new_liege) {
			l.vassals.push(title);
		}
		if let Some(t) = self.titles.get_mut(title) {
			t.liege = Some(new_liege);
			t.polity = new_polity;
		}

		self.propagate_polity(title, new_polity);
	}

	/// Check if a title holder has a specific power.
	pub fn can(&self, title: TitleId, check: impl Fn(&TitlePowers) -> bool) -> bool {
		self.titles.get(title).is_some_and(|t| check(&t.powers))
	}

	fn propagate_polity(&mut self, title: TitleId, polity: PolityId) {
		let vassals = self
			.titles
			.get(title)
			.map(|t| t.vassals.clone())
			.unwrap_or_default();
		for v in vassals {
			if let Some(t) = self.titles.get_mut(v) {
				t.polity = polity;
			}
			let sovereign = self.find_sovereign(v);
			self.sovereign_cache.insert(v, sovereign);
			self.propagate_polity(v, polity);
		}
	}
}

impl Default for GovernanceWorld {
	fn default() -> Self {
		Self::new()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn tang_bureaucratic_hierarchy() {
		let mut gov = GovernanceWorld::new();

		let (china_id, emperor) = gov.create_polity(
			"Tang Dynasty",
			"TNG",
			"Emperor",
			GovernanceKind::Bureaucratic,
			SuccessionKind::Hereditary {
				law: HeredityLaw::Primogeniture,
			},
			None,
		);

		let jiedushi = gov.create_vassal_title(
			emperor,
			"Jiedushi of Hebei",
			GovernanceKind::MilitaryGovernor,
			SuccessionKind::Appointed {
				by: emperor,
				term_limited: false,
				term_days: 0,
			},
			TitlePowers::military_governor(),
			None,
		);

		let zhifu = gov.create_vassal_title(
			jiedushi,
			"Prefect of Youzhou",
			GovernanceKind::Bureaucratic,
			SuccessionKind::Appointed {
				by: emperor,
				term_limited: true,
				term_days: 365 * 3,
			},
			TitlePowers::bureaucrat(),
			None,
		);

		assert_eq!(gov.find_sovereign(zhifu), emperor);
		assert_eq!(gov.polity_of(jiedushi), Some(china_id));
		assert_eq!(gov.chain_to_sovereign(zhifu).len(), 3);

		// Power checks via closure API.
		assert!(gov.can(jiedushi, |p| p.can_raise_army));
		assert!(!gov.can(zhifu, |p| p.can_raise_army));
		assert!(gov.can(jiedushi, |p| p.tax_authority > 0.5));
	}

	#[test]
	fn custom_title_powers() {
		let mut gov = GovernanceWorld::new();

		let (_, king) = gov.create_polity(
			"Custom Kingdom",
			"CUS",
			"High King",
			GovernanceKind::Feudal,
			SuccessionKind::Hereditary {
				law: HeredityLaw::Primogeniture,
			},
			None,
		);

		// Player defines a completely custom title with unusual powers.
		let trade_lord = gov.create_vassal_title(
			king,
			"Lord of the Trade Routes",
			GovernanceKind::Custom(1),
			SuccessionKind::Elected {
				electors: ElectorPool::Citizens,
			},
			TitlePowers {
				can_tax: false,
				can_raise_army: false,
				can_appoint: true,
				can_declare_war: false,
				can_legislate: true,
				can_diplomacy: true,
				can_create_titles: false,
				can_revoke_titles: false,
				can_admin_reform: false,
				tax_authority: 0.0,
				military_authority: 0.0,
				trade_authority: 0.9,
				cultural_authority: 0.0,
			},
			None,
		);

		// Tags for modding/event targeting.
		gov.titles.get_mut(trade_lord).unwrap().tags = vec![
			"trade_monopoly".into(),
			"elected_office".into(),
		];

		assert!(gov.can(trade_lord, |p| p.can_diplomacy));
		assert!(!gov.can(trade_lord, |p| p.can_raise_army));
		assert!(gov.can(trade_lord, |p| p.trade_authority > 0.8));
		assert!(gov.titles[trade_lord].tags.contains(&"trade_monopoly".into()));
	}

	#[test]
	fn feudal_hierarchy() {
		let mut gov = GovernanceWorld::new();

		let (france_id, king) = gov.create_polity(
			"France",
			"FRA",
			"King of France",
			GovernanceKind::Feudal,
			SuccessionKind::Hereditary {
				law: HeredityLaw::Primogeniture,
			},
			None,
		);

		let duke = gov.create_vassal_title(
			king,
			"Duke of Burgundy",
			GovernanceKind::Feudal,
			SuccessionKind::Hereditary {
				law: HeredityLaw::Primogeniture,
			},
			TitlePowers::feudal_vassal(),
			None,
		);

		let count = gov.create_vassal_title(
			duke,
			"Count of Dijon",
			GovernanceKind::Feudal,
			SuccessionKind::Hereditary {
				law: HeredityLaw::Primogeniture,
			},
			TitlePowers::feudal_vassal(),
			None,
		);

		assert_eq!(gov.chain_to_sovereign(count), vec![count, duke, king]);
		assert_eq!(gov.titles_in_polity(france_id).len(), 3);
	}

	#[test]
	fn vassal_transfer() {
		let mut gov = GovernanceWorld::new();

		let (france_id, fra_king) = gov.create_polity(
			"France",
			"FRA",
			"King",
			GovernanceKind::Feudal,
			SuccessionKind::Hereditary {
				law: HeredityLaw::Primogeniture,
			},
			None,
		);

		let (_eng_id, eng_king) = gov.create_polity(
			"England",
			"ENG",
			"King",
			GovernanceKind::Feudal,
			SuccessionKind::Hereditary {
				law: HeredityLaw::Primogeniture,
			},
			None,
		);

		let calais = gov.create_vassal_title(
			eng_king,
			"Lord of Calais",
			GovernanceKind::Feudal,
			SuccessionKind::Hereditary {
				law: HeredityLaw::Primogeniture,
			},
			TitlePowers::feudal_vassal(),
			None,
		);

		gov.transfer_vassalage(calais, fra_king);

		assert_eq!(gov.titles[calais].liege, Some(fra_king));
		assert_eq!(gov.titles[calais].polity, france_id);
	}
}
