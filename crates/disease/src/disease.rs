use imperium_core::DiseaseId;
use serde::{Deserialize, Serialize};

/// A disease definition with epidemiological parameters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Disease {
	pub id: DiseaseId,
	pub name: String,
	/// β — probability of infection per contact per day.
	pub transmission_rate: f32,
	/// γ — probability of recovery per day.
	pub recovery_rate: f32,
	/// μ — probability of death per infected per day.
	pub mortality_rate: f32,
	/// Months of immunity after recovery (0 = permanent immunity).
	pub immunity_duration_months: u32,
	/// Severity multiplier for production/trade debuffs.
	pub severity: f32,
}

/// SIR compartment state for one (location, disease) pair.
///
/// Invariant: susceptible + infected + recovered ≈ 1.0
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SirState {
	pub susceptible: f32,
	pub infected: f32,
	pub recovered: f32,
}

impl SirState {
	/// Fully susceptible population (no infection, no immunity).
	pub fn fully_susceptible() -> Self {
		Self {
			susceptible: 1.0,
			infected: 0.0,
			recovered: 0.0,
		}
	}

	/// Seed an outbreak with a given infected fraction.
	pub fn seed_outbreak(initial_infected: f32) -> Self {
		let i = initial_infected.clamp(0.0, 1.0);
		Self {
			susceptible: 1.0 - i,
			infected: i,
			recovered: 0.0,
		}
	}

	/// Is there an active infection at this location?
	pub fn is_outbreak(&self) -> bool {
		self.infected > 0.001
	}

	/// Daily SIR update within a single location.
	///
	/// `external_infection`: additional infection pressure from neighboring locations
	/// (computed from overlay network edges).
	///
	/// Returns the number of deaths (as fraction of population).
	pub fn daily_update(
		&mut self,
		disease: &Disease,
		external_infection: f32,
		pop_density_factor: f32,
	) -> f32 {
		let s = self.susceptible;
		let i = self.infected;

		// New infections: internal (β×S×I×density) + external
		let internal = disease.transmission_rate * s * i * pop_density_factor;
		let new_infected = (internal + external_infection * s).min(s);

		// Recovery and death
		let recovered = disease.recovery_rate * i;
		let dead = disease.mortality_rate * i;

		self.susceptible -= new_infected;
		self.infected += new_infected - recovered - dead;
		self.recovered += recovered;

		// Clamp to valid range
		self.susceptible = self.susceptible.max(0.0);
		self.infected = self.infected.max(0.0);
		self.recovered = self.recovered.max(0.0);

		// Normalize (numerical stability)
		let total = self.susceptible + self.infected + self.recovered;
		if total > 0.0 {
			self.susceptible /= total;
			self.infected /= total;
			self.recovered /= total;
		}

		dead
	}

	/// Monthly immunity decay: recovered → susceptible.
	pub fn monthly_immunity_decay(&mut self, disease: &Disease) {
		if disease.immunity_duration_months > 0 {
			let decay = 1.0 / (disease.immunity_duration_months as f32 * 30.0);
			let lost = self.recovered * decay;
			self.recovered -= lost;
			self.susceptible += lost;
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use slotmap::SlotMap;

	fn plague() -> Disease {
		let mut diseases: SlotMap<DiseaseId, ()> = SlotMap::with_key();
		let id = diseases.insert(());
		Disease {
			id,
			name: "Black Death".into(),
			transmission_rate: 0.3,
			recovery_rate: 0.05,
			mortality_rate: 0.02,
			immunity_duration_months: 24,
			severity: 0.8,
		}
	}

	#[test]
	fn sir_invariant() {
		let d = plague();
		let mut state = SirState::seed_outbreak(0.01);

		for _ in 0..365 {
			state.daily_update(&d, 0.0, 1.0);
		}

		let total = state.susceptible + state.infected + state.recovered;
		assert!(
			(total - 1.0).abs() < 0.01,
			"SIR should sum to ~1.0, got {total}"
		);
	}

	#[test]
	fn outbreak_peaks_then_recovers() {
		let d = plague();
		let mut state = SirState::seed_outbreak(0.01);

		let mut peak_infected = 0.0f32;
		for _ in 0..365 {
			state.daily_update(&d, 0.0, 1.0);
			peak_infected = peak_infected.max(state.infected);
		}

		assert!(peak_infected > 0.1, "should have a significant outbreak peak");
		assert!(
			state.infected < peak_infected * 0.5,
			"infection should decline after peak"
		);
	}

	#[test]
	fn no_negative_compartments() {
		let d = plague();
		let mut state = SirState::seed_outbreak(0.5);

		for _ in 0..1000 {
			state.daily_update(&d, 0.1, 2.0);
		}

		assert!(state.susceptible >= 0.0);
		assert!(state.infected >= 0.0);
		assert!(state.recovered >= 0.0);
	}

	#[test]
	fn immunity_decay() {
		let d = plague();
		let mut state = SirState {
			susceptible: 0.0,
			infected: 0.0,
			recovered: 1.0,
		};

		for _ in 0..720 { // 24 months of daily updates
			state.monthly_immunity_decay(&d);
		}

		assert!(
			state.susceptible > 0.5,
			"most should have lost immunity: S={}", state.susceptible
		);
	}

	#[test]
	fn external_infection_increases_spread() {
		let mut d = plague();
		d.transmission_rate = 0.05; // weaker disease to see difference
		let mut state_no_ext = SirState::seed_outbreak(0.01);
		let mut state_with_ext = SirState::seed_outbreak(0.01);

		for _ in 0..10 {
			state_no_ext.daily_update(&d, 0.0, 1.0);
			state_with_ext.daily_update(&d, 0.05, 1.0);
		}

		assert!(
			state_with_ext.infected > state_no_ext.infected,
			"external infection should accelerate spread: with_ext={} no_ext={}",
			state_with_ext.infected, state_no_ext.infected
		);
	}
}
