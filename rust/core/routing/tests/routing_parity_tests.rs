//! PRASEODYMIUM_V1 D12 / V-RG10:等值回归测试集。
//!
//! 承诺(ADR-P8 绞杀者):新体系在**缺省参数**下的输出与迁移前逐字节等值 ——
//! 旧形态行为 = 新体系首批评注册策略的缺省形态。本测试集把「等值」钉在
//! 三层判据上:
//! ① 路由层:注册表 PriorityWeight/WeightedRoundRobin/Failover/Random 实现
//!    对同一候选集的序输出 = 旧 `select_order` 直通(同旋转态语义);
//! ② 尝试层:credential_major 实现输出 = 旧 `plan_attempts` 直通;
//! ③ 弹性层:缺省 `ResilienceParams` 的退避公式 = 旧常量公式
//!    (max(地板, RA) × 2^(streak-1) 封顶 3600)。
//!
//! 总开关双态(AC-RG8):`routing_policy_v2_enabled = 0` 时全链路回旧路径 ——
//! 由 invoker 分派单点(`rt.v2` 直通旧函数)保证,单测层以核心判据
//! (`RoutePolicyKind::parse` 回落 / `AttemptPolicyKind::parse` 回落)钉住。

use hermes_core_routing::planning::{
    attempt_policy, plan_attempts, AttemptPolicyKind, EndpointSlot, KeyRotation,
};
use hermes_core_routing::policy::{route_policy, PolicyCtx, RoutePolicyKind};
use hermes_core_routing::resilience::ResilienceParams;
use hermes_core_routing::strategy::{select_order, RotationState, RouteLeg};

fn leg(id: i64, weight: i64, priority: i64) -> RouteLeg {
    RouteLeg {
        id,
        physical_model_id: id * 10,
        weight,
        priority,
        is_active: 1,
    }
}

fn eps(ids: &[i64]) -> Vec<EndpointSlot> {
    ids.iter().map(|&id| EndpointSlot { id }).collect()
}

/// ① 路由层等值:注册表实现 vs 旧 select_order —— 两种驱动形态对同一候选集
/// (含停用腿、多优先级层、权重非均匀)输出逐位相同的 id 序。
#[test]
fn route_parity_registry_matches_legacy_select_order() {
    // priority_weight:多分层
    let routes = vec![leg(1, 70, 0), leg(2, 30, 0), leg(3, 50, 5), leg(4, 100, 5)];
    let rot_legacy = RotationState::default();
    let rot_new = RotationState::default();
    let legacy = select_order("priority_weight", 1, &routes, &rot_legacy);
    let ctx = PolicyCtx::new(1, &rot_new);
    let modern = route_policy(RoutePolicyKind::PriorityWeight).order(&routes, &ctx);
    assert_eq!(
        legacy.iter().map(|r| r.id).collect::<Vec<_>>(),
        modern.iter().map(|r| r.id).collect::<Vec<_>>(),
        "priority_weight 等值(V-RG10)"
    );

    // weighted_round_robin:计费点同步驱动下的序列形态
    let routes = vec![leg(1, 70, 0), leg(2, 30, 0)];
    let rot_legacy = RotationState::default();
    let rot_new = RotationState::default();
    let legacy = select_order("weighted_round_robin", 1, &routes, &rot_legacy);
    let ctx = PolicyCtx::new(1, &rot_new);
    let modern = route_policy(RoutePolicyKind::WeightedRoundRobin).order(&routes, &ctx);
    assert_eq!(
        legacy.iter().map(|r| r.id).collect::<Vec<_>>(),
        modern.iter().map(|r| r.id).collect::<Vec<_>>(),
        "weighted_round_robin 等值(V-RG10)"
    );

    // failover:纯 priority 序
    let routes = vec![leg(1, 1, 9), leg(2, 100, 0), leg(3, 50, 1)];
    let rot_legacy = RotationState::default();
    let rot_new = RotationState::default();
    let legacy = select_order("failover", 1, &routes, &rot_legacy);
    let ctx = PolicyCtx::new(1, &rot_new);
    let modern = route_policy(RoutePolicyKind::Failover).order(&routes, &ctx);
    assert_eq!(
        legacy.iter().map(|r| r.id).collect::<Vec<_>>(),
        modern.iter().map(|r| r.id).collect::<Vec<_>>(),
        "failover 等值(V-RG10)"
    );

    // 停用腿过滤等值
    let mut off = leg(9, 100, 0);
    off.is_active = 0;
    let routes = vec![leg(1, 70, 0), off];
    let rot_legacy = RotationState::default();
    let rot_new = RotationState::default();
    let legacy = select_order("priority_weight", 1, &routes, &rot_legacy);
    let ctx = PolicyCtx::new(1, &rot_new);
    let modern = route_policy(RoutePolicyKind::PriorityWeight).order(&routes, &ctx);
    assert_eq!(
        legacy.iter().map(|r| r.id).collect::<Vec<_>>(),
        modern.iter().map(|r| r.id).collect::<Vec<_>>(),
        "停用腿过滤等值(V-RG10)"
    );
}

/// SWRR 长程分布等值(70/30 收敛窗两形态同窗):计划 → 尝试首个 → 计费的
/// 健康路径在两形态下收敛域一致。
#[test]
fn route_parity_swrr_convergence_windows_match() {
    let routes = vec![leg(1, 70, 0), leg(2, 30, 0)];
    let run = |legacy: bool| {
        let rot = RotationState::default();
        let mut first = 0;
        for _ in 0..1000 {
            let order = if legacy {
                select_order("weighted_round_robin", 1, &routes, &rot)
            } else {
                let ctx = PolicyCtx::new(1, &rot);
                route_policy(RoutePolicyKind::WeightedRoundRobin).order(&routes, &ctx)
            };
            rot.charge(1, order[0].id);
            if order[0].id == 1 {
                first += 1;
            }
        }
        first
    };
    let legacy_first = run(true);
    let modern_first = run(false);
    for (name, v) in [("legacy", legacy_first), ("modern", modern_first)] {
        assert!((650..=750).contains(&v), "{name} SWRR 收敛窗 off: {v}");
    }
}

/// WO-146 C-T5:least-cost 并列回 SWRR 等值 —— 同价(或无价观测)时与
/// weighted_round_robin 在同步计费驱动下的序输出逐位一致(缺省行为零变化)。
#[test]
fn route_parity_least_cost_ties_match_weighted_round_robin() {
    let routes = vec![leg(1, 70, 0), leg(2, 30, 0), leg(3, 50, 0)];
    let run = |kind: RoutePolicyKind, prices: Option<std::collections::HashMap<i64, i64>>| {
        let rot = RotationState::default();
        let mut seq = Vec::new();
        for _ in 0..200 {
            let ctx = match &prices {
                Some(p) => PolicyCtx::new(1, &rot).with_prices(p),
                None => PolicyCtx::new(1, &rot),
            };
            let order = route_policy(kind).order(&routes, &ctx);
            rot.charge(1, order[0].id);
            seq.push(order.iter().map(|r| r.id).collect::<Vec<_>>());
        }
        seq
    };
    let uniform = Some(std::collections::HashMap::from([(1, 7), (2, 7), (3, 7)]));
    assert_eq!(
        run(RoutePolicyKind::LeastCost, uniform.clone()),
        run(RoutePolicyKind::WeightedRoundRobin, None),
        "同价并列:least_cost 序 = SWRR 序(计费驱动下逐位一致)"
    );
    assert_eq!(
        run(RoutePolicyKind::LeastCost, None),
        run(RoutePolicyKind::WeightedRoundRobin, None),
        "无价观测:least_cost = 纯 SWRR(缺省行为零变化)"
    );
}

/// ② 尝试层等值:credential_major 实现 vs 旧 plan_attempts —— 旋转起点同步
/// 驱动下槽位序列逐位相同。
#[test]
fn attempt_parity_credential_major_matches_legacy_plan_attempts() {
    for (keys, endpoints, cap) in [
        (3usize, vec![11i64], 100usize),
        (3, vec![11, 12], 4),
        (2, vec![11, 12], 0),
        (0, vec![11, 12], 100),
    ] {
        let rot_legacy = KeyRotation::default();
        let rot_new = KeyRotation::default();
        let legacy = plan_attempts(7, keys, &eps(&endpoints), &rot_legacy, cap);
        let modern = attempt_policy(AttemptPolicyKind::CredentialMajor).plan(
            7,
            keys,
            &eps(&endpoints),
            &rot_new,
            cap,
        );
        assert_eq!(
            legacy
                .iter()
                .map(|s| (s.endpoint_id, s.credential_pos))
                .collect::<Vec<_>>(),
            modern
                .iter()
                .map(|s| (s.endpoint_id, s.credential_pos))
                .collect::<Vec<_>>(),
            "credential_major 等值(keys={keys} eps={endpoints:?} cap={cap})"
        );
    }
}

/// ③ 弹性层等值:缺省参数退避公式 = 旧常量公式逐字节同值。
/// (V231:max(地板, RA) × 2^(streak-1),封顶 3600;地板 60。)
#[test]
fn resilience_parity_default_params_match_legacy_formula() {
    let p = ResilienceParams::default();
    // 旧公式直算对拍
    let legacy = |streak: u32, ra: Option<u64>| -> u64 {
        let base = 60u64.max(ra.unwrap_or(0));
        base.saturating_mul(1u64 << (streak - 1).min(31)).min(3600)
    };
    for streak in 1..=25u32 {
        for ra in [None, Some(0u64), Some(30), Some(300), Some(86_400)] {
            assert_eq!(
                p.backoff_secs(streak as i64, ra),
                legacy(streak, ra),
                "streak={streak} ra={ra:?} 缺省公式必须与旧常量公式等值(V-RG10)"
            );
        }
    }
}

/// 未知 kind 回落缺省(AC-RG8 语义面:两态都不因未知值阻塞 —— 旧 `_ =>` 兜底
/// 在两形态下同语义)。
#[test]
fn unknown_kind_falls_back_identically_in_both_paths() {
    assert_eq!(
        RoutePolicyKind::parse("telepathy"),
        RoutePolicyKind::PriorityWeight
    );
    assert_eq!(
        AttemptPolicyKind::parse("telepathy"),
        AttemptPolicyKind::CredentialMajor
    );
}
