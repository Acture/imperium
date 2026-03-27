# Spreadable Systems Design: 配方传播 / 思潮 / 疾病

**Date:** 2026-03-26
**Status:** Draft
**Scope:** 三个新系统 + 统一传播抽象层

## Context

Imperium 的 Phase 1–2.5（骨架、经济、Pop、贸易、文化）已经完成。现有代码有 `OverlayNet` + `Channel` trait + `IntelLayer<T>` 的情报传播框架，但只用于价格情报。

本设计将这个框架泛化为统一的 **Spreadable 传播抽象层**，在其上实现三个新系统：配方传播、思潮、疾病。同时引入"配方可失传"机制，取消独立的"科技"系统——科技的效果拆分为配方（可操作的生产知识）和思潮（抽象的政治/经济/社会观念）。

### 核心设计原则

**二级网络**：地理图是固定的底层拓扑，人（pop）构成动态的二级覆盖网络。所有信息/状态在人的网络上传播，而非直接在地理邻接上传播。

**统一抽象**：SIR 动力学和 rumor 传播是同一个抽象层（`Spreadable`）的两种参数化实例。

---

## 1. 统一传播抽象层

### 1.1 Spreadable trait

所有可传播的事物实现同一个接口：

```rust
/// 传播状态——不同传播物的状态类型不同。
/// 配方/思潮: f32 (0.0–1.0 掌握/接受程度)
/// 疾病: SirState { susceptible, infected, recovered }
pub trait SpreadState: Clone + Default {
	/// 提取"传播强度"——用于跨 location 传播计算。
	/// 配方: 掌握程度本身; 疾病: infected 比例。
	fn outgoing_intensity(&self) -> f32;

	/// 提取"接受度"——目标方多容易被传播到。
	/// 配方: 1.0 - 当前掌握度; 疾病: susceptible 比例。
	fn receptivity(&self) -> f32;
}

/// 统一传播接口，泛型化状态类型。
pub trait Spreadable {
	type State: SpreadState;

	/// 跨 location 传播：计算从 from 到 to 的传播增量，应用到 to 的状态上。
	fn apply_spread(
		&self,
		from: &Self::State,
		to: &mut Self::State,
		edge: &EdgeProperties,
		ctx: &SpreadContext,
	);

	/// 本地演化：每 tick 的状态更新（衰减、SIR 动力学等）。
	fn local_update(
		&self,
		state: &mut Self::State,
		ctx: &LocationContext,
	);

	/// 状态变化后的事件检测。
	fn detect_events(
		&self,
		loc: LocationId,
		old: &Self::State,
		new: &Self::State,
	) -> Vec<SpreadEvent>;

	/// 传播频率：Daily 或 Monthly。
	fn tick_frequency(&self) -> TickFrequency;
}
```

### 1.2 SpreadEngine

统一的传播引擎，驱动所有 Spreadable 实例：

```rust
pub struct SpreadLayer<Id: slotmap::Key, S: SpreadState> {
	/// Per-(location, spreadable_id) 状态。
	pub state: HashMap<(LocationId, Id), S>,

	/// 使用哪些 Channel 构建二级图。
	pub channel_ids: Vec<ChannelId>,
}

impl<Id> SpreadEngine<Id> {
	/// 每 tick 调用：遍历二级图边，计算传播 + 本地衰减。
	pub fn tick(
		&mut self,
		overlay: &OverlayNet,
		ctx: &SpreadContext,
		frequency: TickFrequency,
	) -> Vec<SpreadEvent>;
}
```

### 1.3 二级图与 Channel

复用现有 `OverlayNet` + `Channel` trait。不同传播物使用不同的 Channel 组合：

| 传播物 | Channel(s) | 边的条件 |
|--------|-----------|---------|
| 配方 | ArtisanChannel + MerchantChannel | 两端有 Artisan 或 Merchant pop |
| 思潮 | ScholarChannel (+ 弱 MerchantChannel) | 两端有 Priest/Bureaucrat |
| 疾病 | **所有 Channel 的并集** | 任何人口流动路径 |

新增 Channel 实现：

```rust
pub struct ArtisanChannel;
impl Channel for ArtisanChannel {
	fn compute_edge(&self, from, to, ctx) -> Option<EdgeProperties> {
		let from_artisans = ctx.pop_count(from, JobType::Artisan);
		let to_artisans = ctx.pop_count(to, JobType::Artisan);
		if from_artisans == 0 || to_artisans == 0 { return None; }
		Some(EdgeProperties {
			bandwidth: (from_artisans + to_artisans) as f32 * 0.3,
			noise: 0.2,
		})
	}
}

pub struct ScholarChannel;
impl Channel for ScholarChannel {
	fn compute_edge(&self, from, to, ctx) -> Option<EdgeProperties> {
		let from_scholars = ctx.pop_count(from, JobType::Priest)
			+ ctx.pop_count(from, JobType::Bureaucrat);
		let to_scholars = ctx.pop_count(to, JobType::Priest)
			+ ctx.pop_count(to, JobType::Bureaucrat);
		if from_scholars == 0 || to_scholars == 0 { return None; }
		Some(EdgeProperties {
			bandwidth: (from_scholars + to_scholars) as f32 * 0.5,
			noise: 0.15 + cultural_distance * 0.3,  // 文化距离增加噪声
		})
	}
}

pub struct DiseaseChannel;
impl Channel for DiseaseChannel {
	fn compute_edge(&self, from, to, ctx) -> Option<EdgeProperties> {
		// 合并所有其他 Channel 的边，取 bandwidth 之和
		// 疾病通过任何人口流动路径传播
		let total_bandwidth = merchant_bw + scholar_bw + artisan_bw + military_bw;
		if total_bandwidth == 0.0 { return None; }
		Some(EdgeProperties {
			bandwidth: total_bandwidth,
			noise: 0.05,  // 疾病传播可靠，低噪声
		})
	}
}
```

---

## 2. 配方传播系统

### 2.1 设计概要

配方是**离散的生产知识**。每个 location 对每个 `RecipeId` 有一个掌握程度 0→1：
- `< 0.3`：失传（不可生产）
- `0.3–0.6`：听说过但不熟练（低效率生产）
- `> 0.6`：完全掌握（正常生产）

配方可以**失传**——长期无工匠实践，掌握程度衰减至 0。

### 2.2 数据模型

```rust
pub struct RecipeSpreadDef {
	pub recipe: RecipeId,
	pub base_spread_rate: f32,     // 基础传播速率
	pub practice_threshold: f32,   // 开始可生产的阈值 (默认 0.3)
	pub mastery_threshold: f32,    // 完全掌握的阈值 (默认 0.6)
	pub decay_rate: f32,           // 无实践时每月衰减
	pub complexity: f32,           // 复杂度——影响传播速度和衰减速度
}
```

### 2.3 Spreadable 实现

```rust
impl Spreadable for RecipeSpreadDef {
	fn spread_delta(&self, from_val, to_val, edge, ctx) -> f32 {
		// 线性漂移：高掌握度 location 向低掌握度扩散
		let diff = from_val - to_val;
		if diff <= 0.0 { return 0.0; }
		diff * edge.bandwidth * self.base_spread_rate * (1.0 - edge.noise)
			/ self.complexity
	}

	fn local_delta(&self, current, ctx) -> f32 {
		// 有工匠在生产 → 增长（和 craftsmanship 联动）
		// 无工匠 → 衰减
		let artisan_ratio = ctx.artisan_pop_ratio();
		let practicing = ctx.is_producing_recipe(self.recipe);
		if practicing {
			artisan_ratio * 0.01  // 有生产活动，缓慢巩固
		} else {
			-self.decay_rate * (1.0 / artisan_ratio.max(0.1))  // 无实践，衰减
		}
	}

	fn on_threshold_crossed(&self, loc, old, new) -> Vec<SpreadEvent> {
		if old < self.practice_threshold && new >= self.practice_threshold {
			vec![SpreadEvent::RecipeDiscovered(loc, self.recipe)]
		} else if old >= self.practice_threshold && new < self.practice_threshold {
			vec![SpreadEvent::RecipeLost(loc, self.recipe)]
		} else {
			vec![]
		}
	}

	fn tick_frequency(&self) -> TickFrequency { TickFrequency::Monthly }
}
```

### 2.4 与现有系统的集成

- **Craftsmanship**：`craftsmanship.rs` 的 mastery 值与配方掌握程度正相关。当配方掌握度 < practice_threshold，craftsmanship 停止增长。
- **Production**：`local.rs` 的 `daily_recipe_production()` 检查 `recipe_mastery >= practice_threshold`。掌握度在 practice–mastery 之间时，产出打折。
- **Trade**：商人运送的货物本身就是配方存在的证据——收到某种商品的 location 对对应配方的掌握度微量增加。

---

## 3. 思潮系统

### 3.1 设计概要

思潮是**独立于文化的观念向量**。和 CultureVector 平行，但含义不同：
- CultureVector = 身份认同（法兰西 vs 诺曼）
- IdeaVector = 政治/经济/社会观念（重商主义、中央集权）

每个 pop 有自己的 IdeaVector。思潮通过学者网络传播，需要学者人口来**支撑活跃度**（注意力资源模型）。

### 3.2 数据模型

```rust
/// 思潮向量——独立于 CultureVector。
pub struct IdeaVector {
	pub dimensions: BTreeMap<String, f32>,  // 维度名 → 值 (0.0–1.0)
}

/// 中世纪默认维度
impl IdeaVector {
	pub fn medieval_default() -> Self {
		// centralization, mercantilism, militarism, scholasticism,
		// religious_reform, expansion, legalism, innovation
	}
}
```

### 3.3 注意力资源 / 张力机制

```rust
/// 计算 location 的思潮承载力。
fn idea_capacity(loc: LocationId, pops: &PopStorage) -> f32 {
	let scholar_count = pops.pops_at(loc).iter()
		.filter(|p| matches!(pops.job[p.0 as usize], JobType::Priest | JobType::Bureaucrat))
		.map(|p| pops.size[p.0 as usize] as f32)
		.sum::<f32>();
	let total_pop: f32 = pops.pops_at(loc).iter()
		.map(|p| pops.size[p.0 as usize] as f32)
		.sum();

	let scholar_ratio = scholar_count / total_pop.max(1.0);
	// 基础容量 + 学者比例加成
	// 小村庄: ~0.5, 大城市有学者: ~2.0+
	0.3 + scholar_ratio * 5.0
}

/// 月度：如果 IdeaVector 的 L2 范数超过 capacity，按比例缩小。
fn enforce_capacity(vec: &mut IdeaVector, capacity: f32) {
	let norm = vec.l2_norm();
	if norm > capacity {
		let scale = capacity / norm;
		for (_, v) in vec.dimensions.iter_mut() {
			*v *= scale;
		}
	}
}
```

### 3.4 传播机制

思潮使用 `ScholarChannel`，传播模式类似 CultureVector 的 `monthly_spread`：

```rust
pub fn monthly_idea_spread(
	idea_engine: &mut IdeaEngine,
	pops: &PopStorage,
	scholar_overlay: &OverlayNet,  // ScholarChannel 构建的二级图
	rng: &mut impl Rng,
) {
	// 1. 计算每个 location 的思潮平均向量（加权 pop size）
	// 2. 对每个 pop：
	//    - 构建 target = 本地平均 + 邻居平均（via scholar_overlay 边）
	//    - 漂移速率 ∝ scholasticism × consciousness × scholar_ratio
	//    - pop.idea_vector.drift_toward(target, rate)
	// 3. 对每个 location：enforce_capacity()
	// 4. 微量随机噪声（防止完美收敛）
}
```

### 3.5 与现有系统的集成

- **Modifier 系统**：特定思潮维度影响 modifier。例如 mercantilism 高 → TradeEfficiency↑、TaxIncome↑；militarism 高 → Discipline↑、Manpower↑。
- **Governance**：centralization 维度影响 AdminEfficiency；低 centralization + 高 militarism 可能触发 jiedushi/军阀独立事件。
- **Culture**：思潮和文化独立变化。同一个法兰西文化内部，巴黎可以重商主义，阿维尼翁可以宗教保守。
- **Pop 态度**：思潮差异产生 militancy。当 pop 的 IdeaVector 与统治者政策差异大时，militancy↑。

### 3.6 新增 crate

创建 `crates/ideas/`，包含：
- `vector.rs`：IdeaVector（可复用 CultureVector 的部分实现，如 distance、drift_toward）
- `engine.rs`：IdeaEngine（per-pop vectors、monthly_spread、capacity enforcement）

---

## 4. 疾病系统

### 4.1 设计概要

疾病使用 SIR 模型，per-(location, disease) 追踪 S/I/R 比例。传播通过所有 Channel 的并集（任何人口流动都可能传播疾病）。

### 4.2 数据模型

```rust
pub struct Disease {
	pub name: String,
	pub transmission_rate: f32,   // β — 每次接触感染概率
	pub recovery_rate: f32,       // γ — 每天康复概率
	pub mortality_rate: f32,      // μ — 感染者每天死亡概率
	pub immunity_duration_months: u32,  // 康复后免疫月数（0 = 永久免疫）
	pub severity: f32,            // 生产力/贸易 debuff 强度
	pub terrain_affinity: Vec<Terrain>,  // 在这些地形更容易爆发
}

/// Per-(location, disease) SIR 状态。
pub struct SirState {
	pub susceptible: f32,  // S 比例 0–1
	pub infected: f32,     // I 比例 0–1
	pub recovered: f32,    // R 比例 0–1
}
// 不变量: susceptible + infected + recovered ≈ 1.0
```

### 4.3 Spreadable 实现

```rust
impl Spreadable for Disease {
	fn spread_delta(&self, from_val, to_val, edge, ctx) -> f32 {
		// from_val = from.infected, to_val = to.susceptible
		// 非线性 SIR：感染流量 ∝ I_from × S_to × β × bandwidth
		let flow = from_val * to_val * self.transmission_rate * edge.bandwidth;
		// 人口密度修正
		let density_factor = (ctx.to_pop_density / 1000.0).min(2.0).max(0.5);
		flow * density_factor * (1.0 - edge.noise)
	}

	fn local_delta(&self, current_infected, ctx) -> f32 {
		// 本地 SIR 动力学
		let s = ctx.sir_state.susceptible;
		let i = current_infected;
		let new_infected = self.transmission_rate * s * i;
		let recovered = self.recovery_rate * i;
		let dead = self.mortality_rate * i;
		new_infected - recovered - dead
	}

	fn on_threshold_crossed(&self, loc, old, new) -> Vec<SpreadEvent> {
		if old < 0.01 && new >= 0.01 {
			vec![SpreadEvent::DiseaseOutbreak(loc, self.id)]
		} else if old >= 0.01 && new < 0.001 {
			vec![SpreadEvent::DiseaseEnded(loc, self.id)]
		} else {
			vec![]
		}
	}

	fn tick_frequency(&self) -> TickFrequency { TickFrequency::Daily }
}
```

### 4.4 SIR 日度更新

```rust
pub fn daily_sir_update(
	disease: &Disease,
	state: &mut SirState,
	pop_size: &mut u32,
	external_infection: f32,  // 从二级图传入的感染增量
) {
	let s = state.susceptible;
	let i = state.infected;

	// 新感染 = 本地传播 + 外来输入
	let new_infected = (disease.transmission_rate * s * i + external_infection).min(s);
	let recovered = disease.recovery_rate * i;
	let dead = disease.mortality_rate * i;

	state.susceptible -= new_infected;
	state.infected += new_infected - recovered - dead;
	state.recovered += recovered;

	// 人口死亡
	let deaths = (dead * *pop_size as f32).round() as u32;
	*pop_size = pop_size.saturating_sub(deaths);

	// 归一化（数值稳定性）
	let total = state.susceptible + state.infected + state.recovered;
	if total > 0.0 {
		state.susceptible /= total;
		state.infected /= total;
		state.recovered /= total;
	}
}
```

### 4.5 月度效果

```rust
pub fn monthly_disease_effects(
	disease: &Disease,
	state: &SirState,
	loc: LocationId,
) -> Vec<TimedModifier> {
	let mut mods = Vec::new();
	if state.infected > 0.01 {
		// 生产力下降
		mods.push(TimedModifier::new(
			format!("{} outbreak", disease.name),
			Modifier::new(&[(ModifierKind::ProductionEfficiency, -state.infected * disease.severity)]),
			None,  // 持续到下次检查
		));
		// 贸易效率下降（商人回避疫区）
		mods.push(TimedModifier::new(
			format!("{} trade disruption", disease.name),
			Modifier::new(&[(ModifierKind::TradeEfficiency, -state.infected * disease.severity * 0.5)]),
			None,
		));
	}
	mods
}

/// 月度：免疫衰减（R → S）。
pub fn monthly_immunity_decay(
	disease: &Disease,
	state: &mut SirState,
) {
	if disease.immunity_duration_months > 0 {
		let decay = 1.0 / (disease.immunity_duration_months as f32 * 30.0);
		let lost = state.recovered * decay;
		state.recovered -= lost;
		state.susceptible += lost;
	}
}
```

### 4.6 地形 / 季节

- `terrain_affinity`：疟疾在 Marsh/Jungle 传播率 ×2
- 港口（Coast terrain）对外来疾病更脆弱——外来感染输入 ×1.5
- 人口密度高的 location：β 有效值更高

### 4.7 新增 crate

创建 `crates/disease/`，包含：
- `disease.rs`：Disease struct、SirState、SIR 更新逻辑
- `engine.rs`：DiseaseEngine（管理所有活跃疾病、per-location 状态、与 SpreadEngine 的集成）

---

## 5. 新增 ModifierKind

在 `crates/core/src/modifier.rs` 的 `ModifierKind` enum 中添加：

```rust
// 疾病相关
MortalityRate,         // 死亡率修正
DiseaseResistance,     // 疾病抵抗力

// 配方/生产相关
RecipeSpreadRate,      // 配方传播速率修正
CraftsmanshipGrowth,   // 工艺成长速率修正

// 思潮相关
IdeaSpreadRate,        // 思潮传播速率修正
```

---

## 6. 新增 ID 类型

在 `crates/core/src/ids.rs` 中：
- `DiseaseId` — 已存在
- `RecipeId` — 已存在
- `InventionId` — 已存在，不再需要独立科技系统
- `IdeaGroupId` — 已存在

无需新增 ID 类型。

---

## 7. Game Loop 集成

### 日度 tick（新增 phase）

```
Phase 4 (Daily): 疾病传播
  - disease_engine.daily_tick(disease_overlay, pops)
    → SIR 更新 + 跨 location 传播
    → 人口死亡
```

### 月度 tick（新增 phase）

```
Monthly: 配方传播
  - recipe_spread_engine.monthly_tick(artisan_overlay + merchant_overlay)
    → 配方掌握度变化
    → 触发 RecipeDiscovered / RecipeLost 事件

Monthly: 思潮传播
  - idea_engine.monthly_spread(scholar_overlay, pops)
    → IdeaVector 漂移
    → enforce_capacity()
    → 触发思潮相关 modifier

Monthly: 疾病效果
  - 免疫衰减
  - 应用 production/trade modifier
  - 清理已结束的疾病

Monthly: 重建 overlay 网络
  - 新增 ArtisanChannel、ScholarChannel、DiseaseChannel
  - 和现有 MerchantChannel 一起重建
```

---

## 8. Crate 结构变更

```
crates/
  core/         # 添加 Spreadable trait, SpreadEngine, 新 Channel 实现
  map/          # 不变
  pop/          # 不变（SIR 状态存在 disease crate 而非 pop）
  economy/      # 修改：配方生产检查 recipe mastery
  culture/      # 不变
  disease/      # 新增：Disease, SirState, DiseaseEngine
  ideas/        # 新增：IdeaVector, IdeaEngine
  cli/          # 修改：新增 tick phases
  viz/          # 修改：新增 overlay 可视化
```

---

## 9. 关于商业情报滞后性

当前 `PriceIntelligence` 的 rumor 机制已经内建了滞后性（confidence 衰减、age_days），但商人决策是每天即时重新评估的。后续可考虑：
- 商人"承诺"行程计划（multi-day plan），不每天重新评估
- 或基于 rumor age 对决策加权（更旧的 rumor 权重更低——已部分实现）

这属于贸易系统优化，不在本设计范围内，记录为 follow-up。

---

## 10. 验证计划

### 单元测试
- `Spreadable` trait 各实现的 spread_delta / local_delta 数值正确性
- SIR 不变量：S + I + R ≈ 1.0 始终成立
- 配方失传：无工匠实践 N 月后，掌握度降至 0
- 思潮 capacity enforcement：L2 范数不超过 capacity
- IdeaVector 漂移收敛性

### 集成测试
- CLI demo：`cargo run -- --days 365`，观察：
  - 配方从巴黎传播到里昂（通过贸易路线）
  - 黑死病从马赛沿贸易路线蔓延
  - 思潮在有学者的城市间扩散
- Viz：新增 Disease/Ideas overlay 层

### 数值稳定性
- SIR 离散化不产生负值或超过 1.0
- 大量 location + 多种疾病同时运行时性能可接受

---

## 11. Spreadable 框架的扩展方向（Future Work）

以下场景也可以用 Spreadable 框架建模，但不在本次实现范围内：

| 传播物 | State | Channel | 备注 |
|--------|-------|---------|------|
| 人口迁移 | f32 迁移压力 | MerchantChannel + 地理邻接 | push: militancy × (1 - satisfaction); pull: migration_attraction |
| 物种/作物扩散 | f32 分布密度 | 地理邻接 + 地形适宜性 | 气候/地形约束 local_delta |
| 宗教传播 | f32 信仰度 | ScholarChannel + PilgrimChannel | 类似思潮但更保守（变化更慢） |

### 关于任务/事件系统

混合模式：
- **手写历史 claim**：设计师定义的特殊任务（"Restore Roman Empire"、"Form Qing"），固定条件和奖励，承载叙事感和历史沉浸
- **涌现式小任务**：从 pop 的 IdeaVector + CultureVector + 经济/疾病状态组合涌现的日常任务，填充游戏中间层动态性

本质是 `Vec<Condition> → Task` 引擎，同时支持手写和自动生成两种 Task 来源。待 Spreadable 系统落地后再详细设计。
