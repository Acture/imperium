use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use slotmap::SlotMap;

use crate::date::GameDate;
use crate::governance::GovernanceKind;
use crate::ids::*;
use crate::modifier::TimedModifier;

/// An event definition: conditions → effects.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventDef {
	pub name: String,
	pub description: String,
	pub conditions: Vec<Condition>,
	pub effects: Vec<Effect>,
	/// Can only fire once.
	pub once: bool,
	/// Minimum days between firings.
	pub cooldown_days: u32,
	/// Higher priority events are checked first.
	pub priority: i32,
}

/// A condition that must be true for an event to fire.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Condition {
	// Time
	DateAfter(GameDate),
	DateBefore(GameDate),

	// Pop
	MilitancyAbove(LocationId, f32),
	PopulationAbove(LocationId, u64),
	PopulationBelow(LocationId, u64),

	// Authority
	AuthorityBelow(LocationId, f32),
	AuthorityAbove(LocationId, f32),

	// Governance
	GovernanceIs(TitleId, GovernanceKind),
	TitleHeldBy(TitleId, CharacterId),

	// Disease
	InfectionAbove(LocationId, f32),

	// Ideas (dimension index, threshold)
	IdeaDimensionAbove(LocationId, usize, f32),

	// Religion
	ReligionIs(LocationId, ReligionId),

	// Logical combinators
	And(Vec<Condition>),
	Or(Vec<Condition>),
	Not(Box<Condition>),

	/// Extension point: custom condition evaluated by game layer.
	Custom(String),
}

/// An effect applied when an event fires.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Effect {
	// Logging
	LogMessage(String),

	// Governance
	TransferLocations {
		locations: Vec<LocationId>,
		to_polity: PolityId,
	},
	SetAutonomy {
		title: TitleId,
		value: f32,
	},

	// Modifiers
	AddPolityModifier {
		polity: PolityId,
		modifier: TimedModifier,
	},

	// Character
	AddTrait(CharacterId, TraitId),
	KillCharacter(CharacterId),

	// Disease
	SeedDisease {
		location: LocationId,
		disease: DiseaseId,
		intensity: f32,
	},

	// Pop
	ChangeMilitancy {
		location: LocationId,
		delta: f32,
	},

	// Sequential
	Sequence(Vec<Effect>),

	/// Extension point: custom effect interpreted by game layer.
	Custom(String),
}

/// Read-only context for evaluating conditions.
/// Implemented by the game layer to expose state without coupling.
pub trait EventContext {
	fn date(&self) -> &GameDate;
	fn militancy_at(&self, loc: LocationId) -> f32;
	fn population_at(&self, loc: LocationId) -> u64;
	fn authority_at(&self, loc: LocationId) -> f32;
	fn governance_of(&self, title: TitleId) -> Option<GovernanceKind>;
	fn title_holder(&self, title: TitleId) -> Option<CharacterId>;
	fn infection_at(&self, loc: LocationId) -> f32;
	fn idea_dimension_at(&self, loc: LocationId, dim: usize) -> f32;
	fn religion_at(&self, loc: LocationId) -> Option<ReligionId>;

	/// Evaluate a Custom condition. Returns true if the condition name is met.
	fn evaluate_custom(&self, name: &str) -> bool;
}

/// Manages event definitions and tracks firing state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EventEngine {
	pub definitions: SlotMap<EventId, EventDef>,
	/// Last fire date per event (for cooldown).
	pub fired: HashMap<EventId, GameDate>,
	/// Permanently suppressed events.
	pub suppressed: HashSet<EventId>,
}

impl EventEngine {
	pub fn new() -> Self {
		Self::default()
	}

	/// Register an event definition.
	pub fn register(&mut self, def: EventDef) -> EventId {
		self.definitions.insert(def)
	}

	/// Evaluate a single condition against the context.
	pub fn eval_condition(condition: &Condition, ctx: &dyn EventContext) -> bool {
		match condition {
			Condition::DateAfter(d) => ctx.date() >= d,
			Condition::DateBefore(d) => ctx.date() < d,
			Condition::MilitancyAbove(loc, threshold) => ctx.militancy_at(*loc) > *threshold,
			Condition::PopulationAbove(loc, threshold) => ctx.population_at(*loc) > *threshold,
			Condition::PopulationBelow(loc, threshold) => ctx.population_at(*loc) < *threshold,
			Condition::AuthorityBelow(loc, threshold) => ctx.authority_at(*loc) < *threshold,
			Condition::AuthorityAbove(loc, threshold) => ctx.authority_at(*loc) > *threshold,
			Condition::GovernanceIs(title, kind) => {
				ctx.governance_of(*title) == Some(*kind)
			}
			Condition::TitleHeldBy(title, char_id) => {
				ctx.title_holder(*title) == Some(*char_id)
			}
			Condition::InfectionAbove(loc, threshold) => ctx.infection_at(*loc) > *threshold,
			Condition::IdeaDimensionAbove(loc, dim, threshold) => {
				ctx.idea_dimension_at(*loc, *dim) > *threshold
			}
			Condition::ReligionIs(loc, religion) => ctx.religion_at(*loc) == Some(*religion),
			Condition::And(conditions) => {
				conditions.iter().all(|c| Self::eval_condition(c, ctx))
			}
			Condition::Or(conditions) => {
				conditions.iter().any(|c| Self::eval_condition(c, ctx))
			}
			Condition::Not(condition) => !Self::eval_condition(condition, ctx),
			Condition::Custom(name) => ctx.evaluate_custom(name),
		}
	}

	/// Check all events and return those whose conditions are met.
	/// Returns (EventId, effects) pairs sorted by priority (highest first).
	pub fn evaluate(&mut self, ctx: &dyn EventContext) -> Vec<(EventId, Vec<Effect>)> {
		let date = *ctx.date();
		let mut results = Vec::new();

		// Collect eligible events.
		let mut candidates: Vec<(EventId, i32)> = Vec::new();
		for (id, def) in &self.definitions {
			// Skip suppressed.
			if self.suppressed.contains(&id) {
				continue;
			}
			// Skip if on cooldown.
			if let Some(last_fired) = self.fired.get(&id) {
				if date.days_between(last_fired).unsigned_abs() < def.cooldown_days as u64 {
					continue;
				}
			}
			// Check if already fired and is once-only.
			if def.once && self.fired.contains_key(&id) {
				continue;
			}
			candidates.push((id, def.priority));
		}

		// Sort by priority (highest first).
		candidates.sort_by(|a, b| b.1.cmp(&a.1));

		// Evaluate conditions.
		for (id, _) in candidates {
			let def = &self.definitions[id];
			let all_met = def.conditions.iter().all(|c| Self::eval_condition(c, ctx));
			if all_met {
				results.push((id, def.effects.clone()));
				self.fired.insert(id, date);

				if def.once {
					self.suppressed.insert(id);
				}
			}
		}

		results
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	struct TestCtx {
		date: GameDate,
		militancy: HashMap<LocationId, f32>,
		population: HashMap<LocationId, u64>,
		authority: HashMap<LocationId, f32>,
	}

	impl EventContext for TestCtx {
		fn date(&self) -> &GameDate { &self.date }
		fn militancy_at(&self, loc: LocationId) -> f32 {
			self.militancy.get(&loc).copied().unwrap_or(0.0)
		}
		fn population_at(&self, loc: LocationId) -> u64 {
			self.population.get(&loc).copied().unwrap_or(0)
		}
		fn authority_at(&self, loc: LocationId) -> f32 {
			self.authority.get(&loc).copied().unwrap_or(1.0)
		}
		fn governance_of(&self, _title: TitleId) -> Option<GovernanceKind> { None }
		fn title_holder(&self, _title: TitleId) -> Option<CharacterId> { None }
		fn infection_at(&self, _loc: LocationId) -> f32 { 0.0 }
		fn idea_dimension_at(&self, _loc: LocationId, _dim: usize) -> f32 { 0.0 }
		fn religion_at(&self, _loc: LocationId) -> Option<ReligionId> { None }
		fn evaluate_custom(&self, _name: &str) -> bool { false }
	}

	fn make_loc() -> LocationId {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		locs.insert(())
	}

	#[test]
	fn event_fires_when_conditions_met() {
		let loc = make_loc();
		let mut engine = EventEngine::new();

		let event = engine.register(EventDef {
			name: "Rebellion".into(),
			description: "".into(),
			conditions: vec![
				Condition::MilitancyAbove(loc, 0.5),
				Condition::AuthorityBelow(loc, 0.3),
			],
			effects: vec![Effect::LogMessage("Rebellion!".into())],
			once: true,
			cooldown_days: 0,
			priority: 10,
		});

		let mut mil = HashMap::new();
		mil.insert(loc, 0.8);
		let mut auth = HashMap::new();
		auth.insert(loc, 0.1);

		let ctx = TestCtx {
			date: GameDate::new(755, 6, 1),
			militancy: mil,
			population: HashMap::new(),
			authority: auth,
		};

		let results = engine.evaluate(&ctx);
		assert_eq!(results.len(), 1);
		assert_eq!(results[0].0, event);
	}

	#[test]
	fn event_does_not_fire_when_conditions_not_met() {
		let loc = make_loc();
		let mut engine = EventEngine::new();

		engine.register(EventDef {
			name: "Rebellion".into(),
			description: "".into(),
			conditions: vec![Condition::MilitancyAbove(loc, 0.5)],
			effects: vec![],
			once: false,
			cooldown_days: 0,
			priority: 0,
		});

		let ctx = TestCtx {
			date: GameDate::new(755, 1, 1),
			militancy: HashMap::new(), // 0.0 < 0.5
			population: HashMap::new(),
			authority: HashMap::new(),
		};

		assert!(engine.evaluate(&ctx).is_empty());
	}

	#[test]
	fn once_event_suppressed_after_firing() {
		let loc = make_loc();
		let mut engine = EventEngine::new();

		engine.register(EventDef {
			name: "One-time".into(),
			description: "".into(),
			conditions: vec![Condition::DateAfter(GameDate::new(755, 1, 1))],
			effects: vec![],
			once: true,
			cooldown_days: 0,
			priority: 0,
		});

		let ctx = TestCtx {
			date: GameDate::new(756, 1, 1),
			militancy: HashMap::new(),
			population: HashMap::new(),
			authority: HashMap::new(),
		};

		assert_eq!(engine.evaluate(&ctx).len(), 1);
		assert_eq!(engine.evaluate(&ctx).len(), 0); // suppressed
	}

	#[test]
	fn priority_ordering() {
		let mut engine = EventEngine::new();

		let low = engine.register(EventDef {
			name: "Low".into(),
			description: "".into(),
			conditions: vec![],
			effects: vec![],
			once: false,
			cooldown_days: 0,
			priority: 1,
		});

		let high = engine.register(EventDef {
			name: "High".into(),
			description: "".into(),
			conditions: vec![],
			effects: vec![],
			once: false,
			cooldown_days: 0,
			priority: 100,
		});

		let ctx = TestCtx {
			date: GameDate::new(755, 1, 1),
			militancy: HashMap::new(),
			population: HashMap::new(),
			authority: HashMap::new(),
		};

		let results = engine.evaluate(&ctx);
		assert_eq!(results[0].0, high);
		assert_eq!(results[1].0, low);
	}

	#[test]
	fn logical_combinators() {
		let loc = make_loc();
		let mut engine = EventEngine::new();

		engine.register(EventDef {
			name: "Or-test".into(),
			description: "".into(),
			conditions: vec![
				Condition::Or(vec![
					Condition::MilitancyAbove(loc, 0.9), // false
					Condition::AuthorityBelow(loc, 0.5), // true
				]),
			],
			effects: vec![],
			once: false,
			cooldown_days: 0,
			priority: 0,
		});

		let mut auth = HashMap::new();
		auth.insert(loc, 0.1);

		let ctx = TestCtx {
			date: GameDate::new(755, 1, 1),
			militancy: HashMap::new(),
			population: HashMap::new(),
			authority: auth,
		};

		assert_eq!(engine.evaluate(&ctx).len(), 1);
	}

	#[test]
	fn not_combinator() {
		let loc = make_loc();

		let condition = Condition::Not(Box::new(Condition::MilitancyAbove(loc, 0.5)));

		let ctx = TestCtx {
			date: GameDate::new(755, 1, 1),
			militancy: HashMap::new(), // 0.0, NOT above 0.5 = true
			population: HashMap::new(),
			authority: HashMap::new(),
		};

		assert!(EventEngine::eval_condition(&condition, &ctx));
	}
}
