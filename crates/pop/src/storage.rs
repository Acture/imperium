use std::collections::HashMap;

use imperium_core::{CultureId, LocationId, PolityId, ReligionId};
use serde::{Deserialize, Serialize};

/// Index into the SoA arrays. NOT a SlotMap key — just a plain usize
/// because pops are stored as parallel arrays for cache-friendly iteration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PopIdx(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum JobType {
	Farmer,
	Artisan,
	Merchant,
	Soldier,
	Bureaucrat,
	Priest,
	Noble,
	Laborer,
}

impl JobType {
	/// Base productivity multiplier for this job.
	pub fn productivity(&self) -> f32 {
		match self {
			Self::Farmer => 1.0,
			Self::Artisan => 1.5,
			Self::Merchant => 2.0,
			Self::Soldier => 0.3,
			Self::Bureaucrat => 0.5,
			Self::Priest => 0.4,
			Self::Noble => 0.2,
			Self::Laborer => 0.8,
		}
	}

	/// Base tax contribution per unit of population.
	pub fn tax_rate(&self) -> f32 {
		match self {
			Self::Farmer => 0.05,
			Self::Artisan => 0.10,
			Self::Merchant => 0.15,
			Self::Soldier => 0.0,
			Self::Bureaucrat => 0.02,
			Self::Priest => 0.01,
			Self::Noble => 0.20,
			Self::Laborer => 0.03,
		}
	}
}

/// SoA (Struct of Arrays) storage for all pops in the game.
///
/// Each pop is identified by a `PopIdx` — an index into the parallel arrays.
/// This layout is cache-friendly for batch iteration (e.g., "update income for all pops").
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PopStorage {
	// ── Identity ──
	pub location: Vec<LocationId>,
	pub culture: Vec<CultureId>,
	pub religion: Vec<ReligionId>,
	pub job: Vec<JobType>,

	// ── Demographics ──
	/// Number of people in this pop group.
	pub size: Vec<u32>,

	// ── Economics ──
	/// Current income per tick (computed from local economy).
	pub income: Vec<f32>,
	/// Accumulated savings.
	pub savings: Vec<f32>,
	/// Fraction of needs currently satisfied. 0.0–1.0.
	pub needs_satisfaction: Vec<f32>,

	// ── Attitudes ──
	/// How angry the pop is. 0.0 = content, 1.0 = rebellious.
	pub militancy: Vec<f32>,
	/// Political awareness. Higher = more demanding.
	pub consciousness: Vec<f32>,

	// ── Indices (rebuilt periodically) ──
	#[serde(skip)]
	pub by_location: HashMap<LocationId, Vec<PopIdx>>,
	#[serde(skip)]
	pub by_polity: HashMap<PolityId, Vec<PopIdx>>,

	/// Total number of pops.
	len: u32,
}

impl PopStorage {
	pub fn new() -> Self {
		Self::default()
	}

	/// Add a new pop and return its index.
	pub fn add(
		&mut self,
		location: LocationId,
		culture: CultureId,
		religion: ReligionId,
		job: JobType,
		size: u32,
	) -> PopIdx {
		let idx = PopIdx(self.len);

		self.location.push(location);
		self.culture.push(culture);
		self.religion.push(religion);
		self.job.push(job);
		self.size.push(size);
		self.income.push(0.0);
		self.savings.push(0.0);
		self.needs_satisfaction.push(1.0);
		self.militancy.push(0.0);
		self.consciousness.push(0.0);

		self.by_location
			.entry(location)
			.or_default()
			.push(idx);

		self.len += 1;
		idx
	}

	/// Total pop count (number of pop groups, not population).
	pub fn len(&self) -> u32 {
		self.len
	}

	pub fn is_empty(&self) -> bool {
		self.len == 0
	}

	/// Total population across all pops.
	pub fn total_population(&self) -> u64 {
		self.size.iter().map(|&s| s as u64).sum()
	}

	/// Total population at a specific location.
	pub fn population_at(&self, loc: LocationId) -> u64 {
		self.by_location
			.get(&loc)
			.map(|pops| pops.iter().map(|&PopIdx(i)| self.size[i as usize] as u64).sum())
			.unwrap_or(0)
	}

	/// Get all pop indices at a location.
	pub fn pops_at(&self, loc: LocationId) -> &[PopIdx] {
		self.by_location
			.get(&loc)
			.map(|v| v.as_slice())
			.unwrap_or(&[])
	}

	/// Rebuild location index from scratch (after deserialization or migration).
	pub fn rebuild_location_index(&mut self) {
		self.by_location.clear();
		for i in 0..self.len {
			let idx = PopIdx(i);
			self.by_location
				.entry(self.location[i as usize])
				.or_default()
				.push(idx);
		}
	}

	/// Rebuild polity index using a location → polity mapping.
	pub fn rebuild_polity_index(&mut self, loc_to_polity: &HashMap<LocationId, PolityId>) {
		self.by_polity.clear();
		for i in 0..self.len {
			let idx = PopIdx(i);
			let loc = self.location[i as usize];
			if let Some(&polity) = loc_to_polity.get(&loc) {
				self.by_polity.entry(polity).or_default().push(idx);
			}
		}
	}

	/// Apply natural population growth (monthly).
	/// Base growth rate modified by needs satisfaction.
	pub fn monthly_growth(&mut self, base_rate: f32) {
		for i in 0..self.len as usize {
			let satisfaction = self.needs_satisfaction[i];
			// Positive growth when needs met, negative when starving.
			let rate = base_rate * (satisfaction - 0.5) * 2.0;
			let delta = (self.size[i] as f32 * rate).round() as i32;
			self.size[i] = (self.size[i] as i32 + delta).max(1) as u32;
		}
	}

	/// Update militancy based on needs satisfaction (monthly).
	pub fn monthly_update_militancy(&mut self) {
		for i in 0..self.len as usize {
			let satisfaction = self.needs_satisfaction[i];
			// Low satisfaction → rising militancy, high → falling.
			let delta = (0.5 - satisfaction) * 0.05;
			self.militancy[i] = (self.militancy[i] + delta).clamp(0.0, 1.0);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use slotmap::SlotMap;

	fn setup() -> (PopStorage, LocationId, LocationId, CultureId, ReligionId) {
		let mut locations: SlotMap<LocationId, ()> = SlotMap::with_key();
		let paris = locations.insert(());
		let lyon = locations.insert(());

		let mut cultures: SlotMap<CultureId, ()> = SlotMap::with_key();
		let french = cultures.insert(());

		let mut religions: SlotMap<ReligionId, ()> = SlotMap::with_key();
		let catholic = religions.insert(());

		let pops = PopStorage::new();
		(pops, paris, lyon, french, catholic)
	}

	#[test]
	fn add_and_query() {
		let (mut pops, paris, lyon, french, catholic) = setup();

		pops.add(paris, french, catholic, JobType::Farmer, 10000);
		pops.add(paris, french, catholic, JobType::Artisan, 3000);
		pops.add(lyon, french, catholic, JobType::Merchant, 5000);

		assert_eq!(pops.len(), 3);
		assert_eq!(pops.total_population(), 18000);
		assert_eq!(pops.population_at(paris), 13000);
		assert_eq!(pops.population_at(lyon), 5000);
		assert_eq!(pops.pops_at(paris).len(), 2);
	}

	#[test]
	fn population_growth() {
		let (mut pops, paris, _, french, catholic) = setup();

		pops.add(paris, french, catholic, JobType::Farmer, 10000);
		// Needs fully satisfied → positive growth.
		pops.needs_satisfaction[0] = 1.0;
		pops.monthly_growth(0.01);
		assert!(pops.size[0] > 10000);

		// Reset and test starvation.
		pops.size[0] = 10000;
		pops.needs_satisfaction[0] = 0.0;
		pops.monthly_growth(0.01);
		assert!(pops.size[0] < 10000);
	}

	#[test]
	fn militancy_rises_when_unsatisfied() {
		let (mut pops, paris, _, french, catholic) = setup();

		pops.add(paris, french, catholic, JobType::Farmer, 10000);
		pops.needs_satisfaction[0] = 0.1;

		for _ in 0..12 {
			pops.monthly_update_militancy();
		}

		assert!(pops.militancy[0] > 0.2);
	}

	#[test]
	fn rebuild_index() {
		let (mut pops, paris, lyon, french, catholic) = setup();

		pops.add(paris, french, catholic, JobType::Farmer, 10000);
		pops.add(lyon, french, catholic, JobType::Artisan, 5000);

		pops.by_location.clear();
		assert!(pops.pops_at(paris).is_empty());

		pops.rebuild_location_index();
		assert_eq!(pops.pops_at(paris).len(), 1);
		assert_eq!(pops.pops_at(lyon).len(), 1);
	}
}
