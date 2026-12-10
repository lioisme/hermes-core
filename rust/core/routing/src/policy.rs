//! 路由策略注册表(ADR-P1;PRASEODYMIUM_V1 D1)。
//!
//! 病灶(G-1):四种分流策略以字符串字面量 `match` 写死在 [`crate::strategy`]
//! 旧入口,DB CHECK 约束同款闭集 —— 新增一种策略 = 改代码 + 改迁移 + 改前端
//! 枚举三处。本模块把「策略」升格为**一等对象**:
//! * [`RoutePolicy`] trait:实现给序(`order`),编排环按序尝试;
//! * [`RoutePolicyKind`]:内置实现闭集(编译期注册;新增策略 = 新增实现 +
//!   注册一行,**零 schema 变更**);
//! * [`PolicyCtx`]:策略上下文(进程内观测:least_inflight 在途计数)。
//!
//! **内核保留(业主令⑤「推翻」的落地解释)**:SWRR 游标计费分离
//! ([`crate::strategy::RotationState`])与既有序语义原样迁入为首批注册策略;
//! 推翻的是承载方式(闭集枚举 → 注册表 + 参数),不是算法本身。
//!
//! 未知 kind 回落缺省 `PriorityWeight`(与旧 `_ =>` 兜底同语义,ADR-P1)。
//! 随机源 = `rand` 标准件(D9:UUID 截断当随机数属手搓,P2 事实标准)。

use rand::Rng;

use crate::strategy::{RotationState, RouteLeg};

/// 路由策略种类(内置实现闭集;kind 字符串 = DB `routing_policies.kind` 词表)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutePolicyKind {
    /// priority 升序分层,层内 SWRR 选首 + 权重降序兜底(旧缺省)。
    PriorityWeight,
    /// 单层 SWRR(与 priority_weight 同构,CADMIUM_V1 R9b)。
    WeightedRoundRobin,
    /// 纯 priority 序,失败顺切。
    Failover,
    /// 首个按权重随机(`rand` 标准件,D9),其余原序兜底。
    Random,
    /// 最小在途优先(ADR-P7):进程内计数器,least-busy 一类。
    LeastInflight,
    /// 最小成本优先(WO-146 C-T5):按 PriceBook sale 价升序,并列回 SWRR。
    LeastCost,
}

impl RoutePolicyKind {
    /// DB 词表稳定串(注册/回读唯一口径)。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PriorityWeight => "priority_weight",
            Self::WeightedRoundRobin => "weighted_round_robin",
            Self::Failover => "failover",
            Self::Random => "random",
            Self::LeastInflight => "least_inflight",
            Self::LeastCost => "least_cost",
        }
    }

    /// 解析(未知值回落缺省 = 旧 `_ =>` 兜底语义)。
    pub fn parse(s: &str) -> Self {
        match s {
            "weighted_round_robin" => Self::WeightedRoundRobin,
            "failover" => Self::Failover,
            "random" => Self::Random,
            "least_inflight" => Self::LeastInflight,
            "least_cost" => Self::LeastCost,
            _ => Self::PriorityWeight,
        }
    }
}

/// 策略上下文(进程内观测面;组合根按需装配,核心零 I/O)。
pub struct PolicyCtx<'a> {
    /// 平台模型 id(旋转状态键)。
    pub vm_id: i64,
    /// 旋转状态(SWRR 游标;weighted 族策略消费)。
    pub rotation: &'a RotationState,
    /// 在途计数(least_inflight 消费;`route_id -> 当前在途请求数`)。
    pub inflight: Option<&'a crate::policy::InflightCounters>,
    /// 售价观测(least_cost 消费;`route_id -> sale micros`,组合根按需装配)。
    pub prices: Option<&'a std::collections::HashMap<i64, i64>>,
}

impl<'a> PolicyCtx<'a> {
    /// 最小上下文(旋转态策略;least_inflight/least_cost 之外的实现零额外观测)。
    pub fn new(vm_id: i64, rotation: &'a RotationState) -> Self {
        Self {
            vm_id,
            rotation,
            inflight: None,
            prices: None,
        }
    }

    pub fn with_inflight(mut self, inflight: &'a crate::policy::InflightCounters) -> Self {
        self.inflight = Some(inflight);
        self
    }

    pub fn with_prices(mut self, prices: &'a std::collections::HashMap<i64, i64>) -> Self {
        self.prices = Some(prices);
        self
    }
}

/// 路由策略(候选序决策;`order` = 纯函数语义,零副作用)。
///
/// 计费纪律(CADMIUM_V1 R9b / V-011)不变:本 trait 只 peek;游标推进仍发生在
/// 编排环的实际尝试落点([`crate::strategy::RotationState::charge`])。
pub trait RoutePolicy: Send + Sync {
    fn kind(&self) -> RoutePolicyKind;

    /// 候选序(入参已含启停位;实现自行过滤 `is_active != 0`)。
    fn order(&self, legs: &[RouteLeg], ctx: &PolicyCtx<'_>) -> Vec<RouteLeg>;
}

// ─── 内置实现(首批注册;算法内核 = 旧 strategy.rs 原样迁入)────────────────

/// priority 升序分层,层内 SWRR 选首 + 权重降序兜底(旧缺省形态)。
#[derive(Default)]
pub struct PriorityWeightPolicy;

impl RoutePolicy for PriorityWeightPolicy {
    fn kind(&self) -> RoutePolicyKind {
        RoutePolicyKind::PriorityWeight
    }

    fn order(&self, legs: &[RouteLeg], ctx: &PolicyCtx<'_>) -> Vec<RouteLeg> {
        let active: Vec<&RouteLeg> = legs.iter().filter(|r| r.is_active != 0).collect();
        if active.is_empty() {
            ctx.rotation.forget(ctx.vm_id);
            return Vec::new();
        }
        let active_ids: Vec<i64> = active.iter().map(|r| r.id).collect();
        // BTreeMap = priority 升序分层(层间 failover 语义)
        let mut tiers: std::collections::BTreeMap<i64, Vec<&RouteLeg>> = Default::default();
        for r in active {
            tiers.entry(r.priority).or_default().push(r);
        }
        let mut out = Vec::new();
        for (_prio, tier) in tiers {
            out.extend(tier_sequence(ctx.vm_id, &active_ids, &tier, ctx.rotation));
        }
        out
    }
}

/// 单层 SWRR(旧 weighted_round_robin;CADMIUM_V1 R9b 同构形态)。
#[derive(Default)]
pub struct WeightedRoundRobinPolicy;

impl RoutePolicy for WeightedRoundRobinPolicy {
    fn kind(&self) -> RoutePolicyKind {
        RoutePolicyKind::WeightedRoundRobin
    }

    fn order(&self, legs: &[RouteLeg], ctx: &PolicyCtx<'_>) -> Vec<RouteLeg> {
        let active: Vec<&RouteLeg> = legs.iter().filter(|r| r.is_active != 0).collect();
        if active.is_empty() {
            ctx.rotation.forget(ctx.vm_id);
            return Vec::new();
        }
        let active_ids: Vec<i64> = active.iter().map(|r| r.id).collect();
        tier_sequence(ctx.vm_id, &active_ids, &active, ctx.rotation)
    }
}

/// 纯 priority 序,失败顺切(旧 failover)。
#[derive(Default)]
pub struct FailoverPolicy;

impl RoutePolicy for FailoverPolicy {
    fn kind(&self) -> RoutePolicyKind {
        RoutePolicyKind::Failover
    }

    fn order(&self, legs: &[RouteLeg], ctx: &PolicyCtx<'_>) -> Vec<RouteLeg> {
        ctx.rotation.forget(ctx.vm_id);
        let mut v: Vec<RouteLeg> = legs.iter().filter(|r| r.is_active != 0).copied().collect();
        v.sort_by_key(|r| (r.priority, std::cmp::Reverse(r.weight)));
        v
    }
}

/// 首个按权重随机(rand 标准件,D9),其余原序兜底(旧 random)。
#[derive(Default)]
pub struct RandomPolicy;

impl RoutePolicy for RandomPolicy {
    fn kind(&self) -> RoutePolicyKind {
        RoutePolicyKind::Random
    }

    fn order(&self, legs: &[RouteLeg], ctx: &PolicyCtx<'_>) -> Vec<RouteLeg> {
        ctx.rotation.forget(ctx.vm_id);
        let active: Vec<RouteLeg> = legs.iter().filter(|r| r.is_active != 0).copied().collect();
        let total: i64 = active.iter().map(|r| r.weight.max(0)).sum();
        if total > 0 {
            // rand 标准件替代 UUIDv4 截断(D9):均匀采样 [0, total)
            let mut pick = rand::thread_rng().gen_range(0..total.max(1) as u64) as i64;
            let mut idx = 0usize;
            for (i, r) in active.iter().enumerate() {
                if pick < r.weight.max(0) {
                    idx = i;
                    break;
                }
                pick -= r.weight.max(0);
            }
            let mut v = active;
            v.rotate_left(idx);
            return v;
        }
        active
    }
}

/// 最小在途优先(ADR-P7):进程内计数器,least-busy 一类。
/// 无计数观测的腿(缺行)按 0 在途参与 —— 新腿优先探测,与 least-connections
/// 共识形态一致。同分保持入参序(稳定序 = 游标族策略缺省语义)。
#[derive(Default)]
pub struct LeastInflightPolicy;

impl RoutePolicy for LeastInflightPolicy {
    fn kind(&self) -> RoutePolicyKind {
        RoutePolicyKind::LeastInflight
    }

    fn order(&self, legs: &[RouteLeg], ctx: &PolicyCtx<'_>) -> Vec<RouteLeg> {
        ctx.rotation.forget(ctx.vm_id);
        let mut v: Vec<RouteLeg> = legs.iter().filter(|r| r.is_active != 0).copied().collect();
        if let Some(counters) = ctx.inflight {
            v.sort_by_key(|r| counters.get(r.id));
        }
        v
    }
}

/// 最小成本优先(WO-146 C-T5):按 PriceBook sale 价升序,并列回 SWRR。
/// 基序 = 单层 SWRR peek(`tier_sequence`,计划零计费),再按价**稳定**升序 ——
/// 同价腿保持 SWRR 相对序(并列回 SWRR);无价观测的腿排尾(未知成本不优先);
/// ctx 未装配 `prices` 时即纯 SWRR(缺省行为零变化)。
#[derive(Default)]
pub struct LeastCostPolicy;

impl RoutePolicy for LeastCostPolicy {
    fn kind(&self) -> RoutePolicyKind {
        RoutePolicyKind::LeastCost
    }

    fn order(&self, legs: &[RouteLeg], ctx: &PolicyCtx<'_>) -> Vec<RouteLeg> {
        let active: Vec<&RouteLeg> = legs.iter().filter(|r| r.is_active != 0).collect();
        if active.is_empty() {
            ctx.rotation.forget(ctx.vm_id);
            return Vec::new();
        }
        let active_ids: Vec<i64> = active.iter().map(|r| r.id).collect();
        let mut out = tier_sequence(ctx.vm_id, &active_ids, &active, ctx.rotation);
        if let Some(prices) = ctx.prices {
            out.sort_by_key(|r| prices.get(&r.id).copied().unwrap_or(i64::MAX));
        }
        out
    }
}

/// 单层序列:SWRR peek 选首(计划期登记层集,零计费),其余按权重降序。
/// (旧 `strategy::tier_sequence` 原样迁入 —— 内核保留纪律。)
fn tier_sequence(
    vm_id: i64,
    active_ids: &[i64],
    tier: &[&RouteLeg],
    rotation: &RotationState,
) -> Vec<RouteLeg> {
    let first_idx = rotation.plan_tier(vm_id, active_ids, tier);
    let mut tier: Vec<RouteLeg> = tier.iter().map(|r| **r).collect();
    tier.rotate_left(first_idx);
    let head = tier.remove(0);
    tier.sort_by_key(|r| std::cmp::Reverse(r.weight));
    let mut out = Vec::with_capacity(tier.len() + 1);
    out.push(head);
    out.extend(tier);
    out
}

// ─── 注册表(编译期闭集;新增策略 = 新实现 + 此处一行)────────────────────

/// 进程内在途计数(ADR-P7;DashMap<route_id, AtomicU64>,并发闸同款结构)。
#[derive(Default)]
pub struct InflightCounters {
    map: dashmap::DashMap<i64, std::sync::atomic::AtomicU64>,
    pub capacity: crate::capacity::CapacityState,
}

impl InflightCounters {
    pub fn get(&self, route_id: i64) -> u64 {
        self.map
            .get(&route_id)
            .map(|c| c.load(std::sync::atomic::Ordering::Relaxed))
            .unwrap_or(0)
    }

    pub fn enter(&self, route_id: i64) {
        self.map
            .entry(route_id)
            .or_default()
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn leave(&self, route_id: i64) {
        if let Some(c) = self.map.get(&route_id) {
            c.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// 取得一个策略实例(编译期注册表;kind → 零参数单例语义)。
/// 内置策略全部无状态(状态住 RotationState / InflightCounters,经 ctx 注入)
/// ⇒ 单例即实例,无需池化。
pub fn route_policy(kind: RoutePolicyKind) -> &'static dyn RoutePolicy {
    use std::sync::OnceLock;
    static PRIORITY_WEIGHT: OnceLock<PriorityWeightPolicy> = OnceLock::new();
    static WEIGHTED_RR: OnceLock<WeightedRoundRobinPolicy> = OnceLock::new();
    static FAILOVER: OnceLock<FailoverPolicy> = OnceLock::new();
    static RANDOM: OnceLock<RandomPolicy> = OnceLock::new();
    static LEAST_INFLIGHT: OnceLock<LeastInflightPolicy> = OnceLock::new();
    static LEAST_COST: OnceLock<LeastCostPolicy> = OnceLock::new();
    match kind {
        RoutePolicyKind::PriorityWeight => {
            PRIORITY_WEIGHT.get_or_init(PriorityWeightPolicy::default)
        }
        RoutePolicyKind::WeightedRoundRobin => {
            WEIGHTED_RR.get_or_init(WeightedRoundRobinPolicy::default)
        }
        RoutePolicyKind::Failover => FAILOVER.get_or_init(FailoverPolicy::default),
        RoutePolicyKind::Random => RANDOM.get_or_init(RandomPolicy::default),
        RoutePolicyKind::LeastInflight => LEAST_INFLIGHT.get_or_init(LeastInflightPolicy::default),
        RoutePolicyKind::LeastCost => LEAST_COST.get_or_init(LeastCostPolicy::default),
    }
}

/// 策略 kind 词表(管理端下拉/校验词表;与 DB 行读回同源)。
pub const ROUTE_POLICY_KINDS: [RoutePolicyKind; 6] = [
    RoutePolicyKind::PriorityWeight,
    RoutePolicyKind::WeightedRoundRobin,
    RoutePolicyKind::Failover,
    RoutePolicyKind::Random,
    RoutePolicyKind::LeastInflight,
    RoutePolicyKind::LeastCost,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strategy::RotationState;

    fn leg(id: i64, weight: i64, priority: i64) -> RouteLeg {
        RouteLeg {
            id,
            physical_model_id: id * 10,
            weight,
            priority,
            is_active: 1,
        }
    }

    #[test]
    fn kind_parse_falls_back_to_default() {
        assert_eq!(
            RoutePolicyKind::parse("priority_weight"),
            RoutePolicyKind::PriorityWeight
        );
        assert_eq!(
            RoutePolicyKind::parse("weighted_round_robin"),
            RoutePolicyKind::WeightedRoundRobin
        );
        assert_eq!(
            RoutePolicyKind::parse("failover"),
            RoutePolicyKind::Failover
        );
        assert_eq!(RoutePolicyKind::parse("random"), RoutePolicyKind::Random);
        assert_eq!(
            RoutePolicyKind::parse("least_inflight"),
            RoutePolicyKind::LeastInflight
        );
        assert_eq!(
            RoutePolicyKind::parse("least_cost"),
            RoutePolicyKind::LeastCost
        );
        // 未知值回落缺省(旧 `_ =>` 兜底语义)
        assert_eq!(
            RoutePolicyKind::parse("nonsense"),
            RoutePolicyKind::PriorityWeight
        );
    }

    #[test]
    fn registry_returns_polymorphic_impls() {
        for kind in ROUTE_POLICY_KINDS {
            let p = route_policy(kind);
            assert_eq!(p.kind(), kind);
        }
    }

    #[test]
    fn priority_weight_matches_legacy_shape() {
        let rot = RotationState::default();
        let routes = vec![leg(1, 50, 5), leg(2, 70, 0), leg(3, 30, 0)];
        let ctx = PolicyCtx::new(1, &rot);
        let order = route_policy(RoutePolicyKind::PriorityWeight).order(&routes, &ctx);
        assert_eq!(order[0].priority, 0);
        assert_eq!(order[1].priority, 0);
        assert_eq!(order[2].priority, 5);
    }

    #[test]
    fn failover_is_pure_priority_sequence() {
        let rot = RotationState::default();
        let routes = vec![leg(1, 1, 9), leg(2, 100, 0), leg(3, 50, 1)];
        let ctx = PolicyCtx::new(1, &rot);
        let order = route_policy(RoutePolicyKind::Failover).order(&routes, &ctx);
        assert_eq!(
            order.iter().map(|r| r.priority).collect::<Vec<_>>(),
            vec![0, 1, 9]
        );
    }

    #[test]
    fn weighted_rr_swrr_converges() {
        let rot = RotationState::default();
        let routes = vec![leg(1, 70, 0), leg(2, 30, 0)];
        let mut counts = std::collections::HashMap::new();
        for _ in 0..1000 {
            let ctx = PolicyCtx::new(1, &rot);
            let order = route_policy(RoutePolicyKind::WeightedRoundRobin).order(&routes, &ctx);
            rot.charge(1, order[0].id);
            *counts.entry(order[0].id).or_insert(0) += 1;
        }
        let first = counts[&1];
        assert!((650..=750).contains(&first), "swrr off: {first}");
    }

    #[test]
    fn random_uses_rand_and_respects_weights() {
        let rot = RotationState::default();
        let routes = vec![leg(1, 70, 0), leg(2, 30, 0)];
        let mut heavy = 0;
        for _ in 0..2000 {
            let ctx = PolicyCtx::new(1, &rot);
            let order = route_policy(RoutePolicyKind::Random).order(&routes, &ctx);
            if order[0].weight == 70 {
                heavy += 1;
            }
        }
        assert!(
            (1200..=1600).contains(&heavy),
            "weighted random off: {heavy}"
        );
    }

    #[test]
    fn least_inflight_prefers_idle_legs() {
        let rot = RotationState::default();
        let counters = InflightCounters::default();
        counters.enter(2);
        counters.enter(2);
        let routes = vec![leg(1, 100, 0), leg(2, 100, 0)];
        let ctx = PolicyCtx::new(1, &rot).with_inflight(&counters);
        let order = route_policy(RoutePolicyKind::LeastInflight).order(&routes, &ctx);
        assert_eq!(order[0].id, 1, "0 在途腿优先于 2 在途腿");
        counters.leave(2);
        counters.leave(2);
        let order = route_policy(RoutePolicyKind::LeastInflight).order(&routes, &ctx);
        assert_eq!(order[0].id, 1, "同分保持入参序(稳定序)");
    }

    #[test]
    fn least_cost_orders_by_price_ascending() {
        let rot = RotationState::default();
        let routes = vec![leg(1, 100, 0), leg(2, 100, 0), leg(3, 100, 0)];
        let prices = std::collections::HashMap::from([(1, 30), (2, 10), (3, 20)]);
        let ctx = PolicyCtx::new(1, &rot).with_prices(&prices);
        let order = route_policy(RoutePolicyKind::LeastCost).order(&routes, &ctx);
        assert_eq!(
            order.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![2, 3, 1],
            "sale 价升序"
        );
    }

    #[test]
    fn least_cost_ties_fall_back_to_swrr() {
        let rot = RotationState::default();
        let routes = vec![leg(1, 70, 0), leg(2, 30, 0)];
        let prices = std::collections::HashMap::from([(1, 5), (2, 5)]);
        let ctx = PolicyCtx::new(1, &rot).with_prices(&prices);
        let least_cost = route_policy(RoutePolicyKind::LeastCost).order(&routes, &ctx);
        let swrr = route_policy(RoutePolicyKind::WeightedRoundRobin).order(&routes, &ctx);
        assert_eq!(
            least_cost.iter().map(|r| r.id).collect::<Vec<_>>(),
            swrr.iter().map(|r| r.id).collect::<Vec<_>>(),
            "同价并列必须回 SWRR 序(peek 零计费,两次计划同游标)"
        );
    }

    #[test]
    fn least_cost_without_prices_is_pure_swrr() {
        let rot = RotationState::default();
        let routes = vec![leg(1, 70, 0), leg(2, 30, 0)];
        let ctx = PolicyCtx::new(1, &rot);
        let least_cost = route_policy(RoutePolicyKind::LeastCost).order(&routes, &ctx);
        let swrr = route_policy(RoutePolicyKind::WeightedRoundRobin).order(&routes, &ctx);
        assert_eq!(
            least_cost.iter().map(|r| r.id).collect::<Vec<_>>(),
            swrr.iter().map(|r| r.id).collect::<Vec<_>>(),
            "无价观测 = 纯 SWRR(缺省行为零变化)"
        );
    }

    #[test]
    fn least_cost_missing_price_leg_goes_last() {
        let rot = RotationState::default();
        let routes = vec![leg(1, 100, 0), leg(2, 100, 0)];
        let prices = std::collections::HashMap::from([(2, 10)]);
        let ctx = PolicyCtx::new(1, &rot).with_prices(&prices);
        let order = route_policy(RoutePolicyKind::LeastCost).order(&routes, &ctx);
        assert_eq!(order[0].id, 2, "有价腿优先");
        assert_eq!(order[1].id, 1, "无价观测腿排尾(未知成本不优先)");
    }

    #[test]
    fn inactive_legs_filtered_and_empty_forgets() {
        let rot = RotationState::default();
        let mut off = leg(1, 100, 0);
        off.is_active = 0;
        let ctx = PolicyCtx::new(1, &rot);
        for kind in ROUTE_POLICY_KINDS {
            assert!(
                route_policy(kind).order(&[off], &ctx).is_empty(),
                "{kind:?} 必须过滤停用腿"
            );
        }
    }
}
