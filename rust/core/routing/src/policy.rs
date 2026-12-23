//! 路由策略注册表(ADR-P1;PRASEODYMIUM_V1 D1;OGANESSON_V1 T3.2 收敛为两种)。
//!
//! 平台模型的分流策略是**一等对象**:[`RoutePolicy`] 给序(`order` = 纯函数,零副作用),
//! 编排环按序尝试 —— 被拒(限流 / 容量满 / 上游错误)即顺延下一支。上游模型从不自报
//! 繁忙或空闲,「谁先被问」只由这里的两种策略决定(业主裁决,要求②):
//! * [`OrderedPolicy`](缺省):按分流位置依次问,同位按 id;
//! * [`WeightedPolicy`]:priority 升序分层,层内按权重平滑轮询选首,其余按权重降序兜底。
//!
//! 退役词表(`priority_weight` / `weighted_round_robin` / `random` / `least_inflight` /
//! `failover` / `least_cost`)由 [`RoutePolicyKind::parse`] 按就近语义归并,只为迁移前的旧行兜底。
//!
//! **内核保留(业主令⑤「推翻」的落地解释)**:SWRR 游标计费分离
//! ([`crate::strategy::RotationState`])与既有序语义原样保留为 `weighted`;
//! 推翻的是承载方式(闭集枚举 → 注册表),不是算法本身。

use crate::strategy::{head_first, RotationState, RouteLeg};

/// 路由策略种类(内置实现闭集;kind 字符串 = DB `virtual_models.routing_policy` 词表)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RoutePolicyKind {
    /// 顺序(缺省):按分流位置依次尝试,被拒即顺延下一支。
    #[default]
    Ordered,
    /// 加权:priority 升序分层,层内 SWRR 选首 + 权重降序兜底。
    Weighted,
}

impl RoutePolicyKind {
    /// DB 词表稳定串(注册/回读唯一口径)。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ordered => "ordered",
            Self::Weighted => "weighted",
        }
    }

    /// 解析。退役词表按就近语义归并 —— 它们只出现在迁移 SQL 跑过之前的旧行里:
    /// `failover` / `least_cost` 是「确定性的先后序」⇒ `ordered`;
    /// `priority_weight` / `weighted_round_robin` / `random` / `least_inflight` 是「按分布选首」
    /// ⇒ `weighted`。未知值回落缺省。
    pub fn parse(s: &str) -> Self {
        match s {
            "ordered" | "failover" | "least_cost" => Self::Ordered,
            "weighted"
            | "priority_weight"
            | "weighted_round_robin"
            | "random"
            | "least_inflight" => Self::Weighted,
            _ => Self::default(),
        }
    }
}

/// 策略上下文(进程内观测面;核心零 I/O)。
pub struct PolicyCtx<'a> {
    /// 平台模型 id(旋转状态键)。
    pub vm_id: i64,
    /// 旋转状态(SWRR 游标;`weighted` 消费)。
    pub rotation: &'a RotationState,
}

impl<'a> PolicyCtx<'a> {
    pub fn new(vm_id: i64, rotation: &'a RotationState) -> Self {
        Self { vm_id, rotation }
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

// ─── 内置实现(两种;加权算法内核 = 迁移前 `priority_weight` 原样迁入)────────────

/// 顺序(缺省):分流位置升序,同位 id 升序;不碰旋转态。
#[derive(Default)]
pub struct OrderedPolicy;

impl RoutePolicy for OrderedPolicy {
    fn kind(&self) -> RoutePolicyKind {
        RoutePolicyKind::Ordered
    }

    fn order(&self, legs: &[RouteLeg], ctx: &PolicyCtx<'_>) -> Vec<RouteLeg> {
        ctx.rotation.forget(ctx.vm_id);
        let mut v: Vec<RouteLeg> = legs.iter().filter(|r| r.is_active != 0).copied().collect();
        v.sort_by_key(|r| (r.position, r.id));
        v
    }
}

/// 加权:priority 升序分层(层间顺延),层内 SWRR 选首 + 权重降序兜底。
#[derive(Default)]
pub struct WeightedPolicy;

impl RoutePolicy for WeightedPolicy {
    fn kind(&self) -> RoutePolicyKind {
        RoutePolicyKind::Weighted
    }

    fn order(&self, legs: &[RouteLeg], ctx: &PolicyCtx<'_>) -> Vec<RouteLeg> {
        let active: Vec<&RouteLeg> = legs.iter().filter(|r| r.is_active != 0).collect();
        if active.is_empty() {
            ctx.rotation.forget(ctx.vm_id);
            return Vec::new();
        }
        let active_ids: Vec<i64> = active.iter().map(|r| r.id).collect();
        // BTreeMap = priority 升序分层(层间顺延语义)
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

/// 单层序列:SWRR peek 选首(计划期登记层集,零计费),其余按权重降序。
fn tier_sequence(
    vm_id: i64,
    active_ids: &[i64],
    tier: &[&RouteLeg],
    rotation: &RotationState,
) -> Vec<RouteLeg> {
    let weights: Vec<i64> = tier.iter().map(|r| r.weight).collect();
    let head = rotation.plan_tier(vm_id, active_ids, tier);
    head_first(head, &weights)
        .into_iter()
        .map(|i| *tier[i])
        .collect()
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
/// 内置策略全部无状态(状态住 RotationState,经 ctx 注入)⇒ 单例即实例,无需池化。
pub fn route_policy(kind: RoutePolicyKind) -> &'static dyn RoutePolicy {
    use std::sync::OnceLock;
    static ORDERED: OnceLock<OrderedPolicy> = OnceLock::new();
    static WEIGHTED: OnceLock<WeightedPolicy> = OnceLock::new();
    match kind {
        RoutePolicyKind::Ordered => ORDERED.get_or_init(OrderedPolicy::default),
        RoutePolicyKind::Weighted => WEIGHTED.get_or_init(WeightedPolicy::default),
    }
}

/// 策略 kind 词表(管理端下拉/校验词表;与 DB 行读回同源)。
pub const ROUTE_POLICY_KINDS: [RoutePolicyKind; 2] =
    [RoutePolicyKind::Ordered, RoutePolicyKind::Weighted];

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
            position: 0,
            is_active: 1,
        }
    }

    #[test]
    fn kind_parse_maps_retired_names_onto_the_two_policies() {
        assert_eq!(RoutePolicyKind::parse("ordered"), RoutePolicyKind::Ordered);
        assert_eq!(
            RoutePolicyKind::parse("weighted"),
            RoutePolicyKind::Weighted
        );
        assert_eq!(RoutePolicyKind::parse("failover"), RoutePolicyKind::Ordered);
        assert_eq!(
            RoutePolicyKind::parse("least_cost"),
            RoutePolicyKind::Ordered
        );
        for legacy in [
            "priority_weight",
            "weighted_round_robin",
            "random",
            "least_inflight",
        ] {
            assert_eq!(
                RoutePolicyKind::parse(legacy),
                RoutePolicyKind::Weighted,
                "{legacy}"
            );
        }
        // 未知值回落缺省(= ordered)
        assert_eq!(RoutePolicyKind::parse("nonsense"), RoutePolicyKind::Ordered);
    }

    #[test]
    fn kind_strings_round_trip() {
        for kind in ROUTE_POLICY_KINDS {
            assert_eq!(RoutePolicyKind::parse(kind.as_str()), kind);
        }
    }

    #[test]
    fn registry_returns_polymorphic_impls() {
        for kind in ROUTE_POLICY_KINDS {
            let p = route_policy(kind);
            assert_eq!(p.kind(), kind);
        }
    }

    #[test]
    fn ordered_sorts_by_position_then_id() {
        let rot = RotationState::default();
        let mut routes = vec![leg(1, 50, 0), leg(2, 70, 0), leg(3, 30, 0)];
        routes[0].position = 7;
        routes[1].position = 2;
        routes[2].position = 2;
        let ctx = PolicyCtx::new(1, &rot);
        let order = route_policy(RoutePolicyKind::Ordered).order(&routes, &ctx);
        assert_eq!(
            order.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![2, 3, 1],
            "位置升序;同位 id 升序;权重不参与"
        );
    }

    #[test]
    fn weighted_keeps_legacy_priority_weight_shape() {
        let rot = RotationState::default();
        let routes = vec![leg(1, 50, 5), leg(2, 70, 0), leg(3, 30, 0)];
        let ctx = PolicyCtx::new(1, &rot);
        let order = route_policy(RoutePolicyKind::Weighted).order(&routes, &ctx);
        assert_eq!(order[0].priority, 0);
        assert_eq!(order[1].priority, 0);
        assert_eq!(order[2].priority, 5);
    }

    #[test]
    fn weighted_swrr_converges_and_charges_only_the_attempted_head() {
        // 健康路径(计划 → 尝试首个 → 计费首个)1000 轮,70/30 首位命中 ∈ [650, 750]。
        let rot = RotationState::default();
        let routes = vec![leg(1, 70, 0), leg(2, 30, 0)];
        let mut counts = std::collections::HashMap::new();
        for _ in 0..1000 {
            let ctx = PolicyCtx::new(1, &rot);
            let order = route_policy(RoutePolicyKind::Weighted).order(&routes, &ctx);
            rot.charge(1, order[0].id);
            *counts.entry(order[0].id).or_insert(0) += 1;
        }
        let first = counts[&1];
        assert!((650..=750).contains(&first), "swrr off: {first}");
    }

    #[test]
    fn ordered_leaves_no_rotation_state() {
        // 顺序策略不消费游标:切到 weighted 时从零起点起算(旧游标必须失明)。
        let rot = RotationState::default();
        let routes = vec![leg(1, 70, 0), leg(2, 30, 0)];
        for _ in 0..5 {
            let order =
                route_policy(RoutePolicyKind::Ordered).order(&routes, &PolicyCtx::new(1, &rot));
            rot.charge(1, order[0].id);
        }
        let order =
            route_policy(RoutePolicyKind::Weighted).order(&routes, &PolicyCtx::new(1, &rot));
        assert_eq!(order[0].id, 1, "70/30 的首次计划取权重大的(累加器为空)");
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
