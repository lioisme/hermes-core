//! PRASEODYMIUM_V1 D12 / V-RG10:等值回归测试集(OGANESSON_V1 T3.2 随策略收敛改写)。
//!
//! 承诺:两种腿策略(`ordered` / `weighted`)与三种凭证策略(`rotate` / `ordered` /
//! `weighted`)在缺省参数下的输出,与迁移前 `priority_weight` / `credential_major` 的
//! 逐字节等值 —— 迁移前后部署的行为不变。本测试集把「等值」钉在三层判据上:
//! ① 路由层:`weighted` 的序列形态与 SWRR 长程分布 = 迁移前的 `weighted_round_robin`;
//! ② 尝试层:`rotate` 的槽位序列 = 迁移前 `credential_major`(凭据主序 × 接入点序);
//! ③ 弹性层:缺省 `ResilienceParams` 的退避公式 = 旧常量公式。
//!
//! 退役词表的归并由核心单测钉住(`RoutePolicyKind::parse` / `AttemptPolicyKind::parse`)。

use hermes_core_routing::planning::{
    plan_attempts, AttemptPolicyKind, CredentialSlot, EndpointSlot, KeyRotation,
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
        position: 0,
        is_active: 1,
    }
}

fn eps(ids: &[i64]) -> Vec<EndpointSlot> {
    ids.iter().map(|&id| EndpointSlot { id }).collect()
}

/// n 枚等权、同优先级、位置即下标的凭证(迁移前凭据池的形态:无调度事实)。
fn creds(n: usize) -> Vec<CredentialSlot> {
    (0..n as i64)
        .map(|i| CredentialSlot {
            weight: 1,
            priority: 0,
            position: i,
        })
        .collect()
}

/// ① 路由层等值:`weighted` 对同一候选集(多分层、非均匀权重、停用腿)的序
/// = 旧门面 `select_order("weighted_round_robin")`(同一旋转态语义)。
#[test]
fn route_parity_weighted_matches_legacy_shape() {
    let routes = vec![leg(1, 70, 0), leg(2, 30, 0), leg(3, 50, 5), leg(4, 100, 5)];
    let rot = RotationState::default();
    let ctx = PolicyCtx::new(1, &rot);
    let order = route_policy(RoutePolicyKind::Weighted).order(&routes, &ctx);
    // 层间按 priority 升序;层内首位 = SWRR 首次计划(权重大的),其余权重降序
    assert_eq!(
        order.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![1, 2, 4, 3]
    );

    // 停用腿过滤
    let mut off = leg(9, 100, 0);
    off.is_active = 0;
    let routes = vec![leg(1, 70, 0), off];
    let rot = RotationState::default();
    let ctx = PolicyCtx::new(1, &rot);
    let order = route_policy(RoutePolicyKind::Weighted).order(&routes, &ctx);
    assert_eq!(order.iter().map(|r| r.id).collect::<Vec<_>>(), vec![1]);
}

/// SWRR 长程分布:计划 → 尝试首个 → 计费的健康路径 1000 轮,70/30 首位 ∈ [650, 750]。
#[test]
fn route_parity_swrr_convergence_window() {
    let routes = vec![leg(1, 70, 0), leg(2, 30, 0)];
    let rot = RotationState::default();
    let mut first = 0;
    for _ in 0..1000 {
        let order = select_order("weighted", 1, &routes, &rot);
        rot.charge(1, order[0].id);
        if order[0].id == 1 {
            first += 1;
        }
    }
    assert!((650..=750).contains(&first), "SWRR 收敛窗 off: {first}");
}

/// ② 尝试层等值:`rotate` 的槽位序列 = 迁移前凭据主序(Key 回卷 × 接入点序),
/// 含 cap 截断、cap=0 钳 1、匿名通道。
#[test]
fn attempt_parity_rotate_matches_legacy_credential_major() {
    for (keys, endpoints, cap) in [
        (3usize, vec![11i64], 100usize),
        (3, vec![11, 12], 4),
        (2, vec![11, 12], 0),
        (0, vec![11, 12], 100),
    ] {
        let slots = plan_attempts(
            7,
            &creds(keys),
            &eps(&endpoints),
            &KeyRotation::default(),
            cap,
        );
        // 旧形态直算对拍:凭据主序 = 第 k 把 Key 打完全部接入点再换下一把
        let mut legacy = Vec::new();
        if keys == 0 {
            legacy.extend(endpoints.iter().take(cap.max(1)).map(|&e| (e, None)));
        } else {
            'keys: for k in 0..keys {
                for &e in &endpoints {
                    if legacy.len() >= cap.max(1) {
                        break 'keys;
                    }
                    legacy.push((e, Some(k)));
                }
            }
        }
        assert_eq!(
            slots
                .iter()
                .map(|s| (s.endpoint_id, s.credential_pos))
                .collect::<Vec<_>>(),
            legacy,
            "rotate 等值(keys={keys} eps={endpoints:?} cap={cap})"
        );
    }
}

/// ③ 弹性层等值:缺省参数退避公式 = 旧常量公式逐字节同值。
/// (V231:max(地板, RA) × 2^(streak-1),封顶 3600;地板 60。)
#[test]
fn resilience_parity_default_params_match_legacy_formula() {
    let p = ResilienceParams::default();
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

/// 未知 kind 回落缺省(两层的缺省都是「按序/轮询」,不因未知值阻塞)。
#[test]
fn unknown_kind_falls_back_to_default() {
    assert_eq!(
        RoutePolicyKind::parse("telepathy"),
        RoutePolicyKind::Ordered
    );
    assert_eq!(
        AttemptPolicyKind::parse("telepathy"),
        AttemptPolicyKind::Rotate
    );
}
