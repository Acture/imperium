use std::collections::HashMap;

use imperium_core::{DiseaseId, LocationId};
use serde::{Deserialize, Serialize};

use crate::disease::{Disease, SirState};

/// Manages all active diseases across all locations.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiseaseEngine {
	/// Disease definitions.
	pub diseases: HashMap<DiseaseId, Disease>,
	/// Per-(location, disease) SIR state.
	pub states: HashMap<(LocationId, DiseaseId), SirState>,
}

impl DiseaseEngine {
	pub fn new() -> Self {
		Self::default()
	}

	/// Register a disease definition.
	pub fn register_disease(&mut self, disease: Disease) {
		self.diseases.insert(disease.id, disease);
	}

	/// Seed an outbreak at a location.
	pub fn seed_outbreak(
		&mut self,
		loc: LocationId,
		disease_id: DiseaseId,
		initial_infected: f32,
	) {
		self.states
			.insert((loc, disease_id), SirState::seed_outbreak(initial_infected));
	}

	/// Get SIR state for a location/disease pair.
	pub fn get_state(&self, loc: LocationId, disease_id: DiseaseId) -> Option<&SirState> {
		self.states.get(&(loc, disease_id))
	}

	/// Daily tick: run SIR updates for all active diseases.
	///
	/// `disease_edges`: (from_loc, to_loc, bandwidth) from the disease overlay network.
	/// `pop_density`: per-location population density factor.
	///
	/// Returns total deaths per location (summed across all diseases).
	pub fn daily_tick(
		&mut self,
		disease_edges: &[(LocationId, LocationId, f32)],
		pop_density: &dyn Fn(LocationId) -> f32,
	) -> HashMap<LocationId, f32> {
		let mut deaths: HashMap<LocationId, f32> = HashMap::new();

		for (&disease_id, disease) in &self.diseases {
			// Phase 1: Compute external infection pressure per location.
			let mut external: HashMap<LocationId, f32> = HashMap::new();
			for &(from, to, bandwidth) in disease_edges {
				let from_infected = self
					.states
					.get(&(from, disease_id))
					.map(|s| s.infected)
					.unwrap_or(0.0);

				if from_infected > 0.001 {
					let pressure =
						from_infected * disease.transmission_rate * bandwidth * 0.1;
					*external.entry(to).or_insert(0.0) += pressure;
				}
			}

			// Phase 2: Update SIR states.
			// Collect locations that have either active state or incoming pressure.
			let mut locations: Vec<LocationId> = self
				.states
				.keys()
				.filter(|(_, d)| *d == disease_id)
				.map(|(l, _)| *l)
				.collect();
			for &loc in external.keys() {
				if !locations.contains(&loc) {
					locations.push(loc);
				}
			}

			for loc in locations {
				let ext = external.get(&loc).copied().unwrap_or(0.0);
				let density = pop_density(loc);

				let state = self
					.states
					.entry((loc, disease_id))
					.or_insert_with(SirState::fully_susceptible);

				let dead_fraction = state.daily_update(disease, ext, density);
				if dead_fraction > 0.0 {
					*deaths.entry(loc).or_insert(0.0) += dead_fraction;
				}
			}
		}

		deaths
	}

	/// Monthly: apply immunity decay for all diseases.
	pub fn monthly_immunity_decay(&mut self) {
		for (&(_, disease_id), state) in &mut self.states {
			if let Some(disease) = self.diseases.get(&disease_id) {
				state.monthly_immunity_decay(disease);
			}
		}
	}

	/// Get all locations with active outbreaks for a disease.
	pub fn active_outbreaks(&self, disease_id: DiseaseId) -> Vec<(LocationId, f32)> {
		self.states
			.iter()
			.filter(|((_, d), s)| *d == disease_id && s.is_outbreak())
			.map(|((l, _), s)| (*l, s.infected))
			.collect()
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use slotmap::SlotMap;

	fn setup() -> (DiseaseEngine, LocationId, LocationId, DiseaseId) {
		let mut locs: SlotMap<LocationId, ()> = SlotMap::with_key();
		let a = locs.insert(());
		let b = locs.insert(());

		let mut diseases: SlotMap<DiseaseId, ()> = SlotMap::with_key();
		let plague_id = diseases.insert(());

		let mut engine = DiseaseEngine::new();
		engine.register_disease(Disease {
			id: plague_id,
			name: "Plague".into(),
			transmission_rate: 0.3,
			recovery_rate: 0.05,
			mortality_rate: 0.02,
			immunity_duration_months: 12,
			severity: 0.5,
		});

		(engine, a, b, plague_id)
	}

	#[test]
	fn disease_spreads_via_edges() {
		let (mut engine, a, b, plague_id) = setup();
		engine.seed_outbreak(a, plague_id, 0.1);

		let edges = vec![(a, b, 1.0)];
		for _ in 0..60 {
			engine.daily_tick(&edges, &|_| 1.0);
		}

		let b_state = engine.get_state(b, plague_id);
		assert!(
			b_state.is_some_and(|s| s.infected > 0.01),
			"disease should spread from a to b"
		);
	}

	#[test]
	fn no_edges_no_spread() {
		let (mut engine, a, b, plague_id) = setup();
		engine.seed_outbreak(a, plague_id, 0.1);

		for _ in 0..60 {
			engine.daily_tick(&[], &|_| 1.0);
		}

		let b_state = engine.get_state(b, plague_id);
		assert!(
			b_state.is_none() || b_state.is_some_and(|s| s.infected < 0.001),
			"disease should not spread without edges"
		);
	}

	#[test]
	fn deaths_returned() {
		let (mut engine, a, _b, plague_id) = setup();
		engine.seed_outbreak(a, plague_id, 0.5);

		let mut total_deaths = 0.0;
		for _ in 0..30 {
			let deaths = engine.daily_tick(&[], &|_| 1.0);
			total_deaths += deaths.get(&a).copied().unwrap_or(0.0);
		}

		assert!(total_deaths > 0.0, "should have some deaths");
	}
}
