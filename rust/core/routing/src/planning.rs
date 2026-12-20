//! 尝试规划(D-15;RECTIFY_V1 D3 双池 + YTTRIUM_V1 D1.1/V233 凭据主序重构;
//! NEODYMIUM_V1 ADR-ND-1 迁址)。
//!
//! 本模块产出「先试哪把 Key、打到哪个接入点」的**纯决策**:
//! * 序 = **凭据主序**(Key 从轮询起点回卷穷尽)× 接入点 priority 序
//!   (调用方按行序传入),截断到 宿主尝试上限设置。旧形(端点主序 ×
//!   每端点顺移一位)在「1 接入点 × N Key」形态下每请求只试 1 把 Key ——
//!   一把被限流/拒绝即跳出本渠道,其余健康 Key 同请求内永不尝试,多 Key 池的
//!   可用性收益在单请求尺度归零(凭据路由审计 P1 修复)。
//!   分发性质由轮询起点保留(跨请求均匀分摊);失败转移覆盖恢复 =
//!   同请求内先穷尽凭据,再(经路由层)换候选。
//! * 零凭据渠道(匿名通道):无凭据轴可穷尽,每接入点一次(端点主序)。
//! * Key 轮询游标(五件进程内瞬态之一)住 [`KeyRotation`]:channel_id →
//!   下一次取用的下标;进程内每请求 +1(取模),单实例严格均匀,多实例
//!   统计均匀;渠道删除路径 `forget`(YTTRIUM_V1 D1.7/ROUTING P8 收编 ——
//!   旧形只增不删,与 RotationState 的 retain 同族纪律)。
//!
//! 核心不见密文与 SQL:输入只有池尺寸与接入点 id 序;凭据组装(解密、
//! `prepare_credential`、协议腿前缀、OAuth meta 合并)在组合根适配层完成。

//! 尝试规划(D-15;RECTIFY_V1 D3 双池 + YTTRIUM_V1 D1.1/V233;NEODYMIUM_V1 ADR-ND-1 迁址;
//! OGANESSON_V1 T3.2 收敛为三种凭证策略)。
//!
//! 本模块产出「先试哪把凭证、打到哪个接入点」的**纯决策**:
//! * 凭证先按 (priority 降序, position 升序, 下标) 排出名次;接入点按调用方给足的
//!   priority 序。序列 = 名次序 × 接入点序(每把凭证打完全部接入点再换下一把),
//!   截断到宿主尝试上限 —— 一把被限流/拒绝时,同请求内其余健康凭证仍会被尝试。
//! * 首把凭证由提供商的**凭证策略**决定(业主裁决,要求③;kind 串 = DB 词表):
//!   - `rotate`(缺省):每请求从轮询游标起回卷 —— 跨请求均匀分摊;
//!   - `ordered`:恒从名次最高的凭证起 —— 主备形态,确定性;
//!   - `weighted`:最高 priority 层内按 weight 平滑加权轮询选首(层 = priority;
//!     低层只在高层全被拒后顺延)。游标计费在实际尝试落点([`KeyRotation::charge`]),
//!     权重不因被跳过而白白消耗(与路由层 V-011 同律)。
//! * 零凭证渠道(匿名通道):无凭证轴,每接入点一次。
//! * 退役词表(`credential_major` / `round_robin_endpoint_major` / `weighted_random` /
//!   `fill_first`)由 [`AttemptPolicyKind::parse`] 归并到 `rotate`(都保留轮询起点)。
//!
//! 核心不见密文与 SQL:输入只有每枚凭证的三枚调度事实与接入点 id 序;凭据组装
//! (解密、`prepare_credential`、协议腿前缀、OAuth meta 合并)在组合根适配层完成。

use crate::strategy::RotationState;
use parking_lot::Mutex;
use std::collections::HashMap;

/// 一个出站接入点槽(已按 protocol 作用域过滤、priority 升序、id 升序 ——
/// 序由调用方给足,本模块不重排)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointSlot {
    pub id: i64,
}

/// 一枚凭证的调度事实(与调用方凭据池同下标;密文/明文/id 全部留在组合根)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CredentialSlot {
    /// 权重(`weighted` 策略的层内份额;负值按 0 计)。
    pub weight: i64,
    /// 优先级(越大越先;低优先级只在高的全被拒后顺延)。
    pub priority: i64,
    /// 位置(越小越先;同优先级、同权重时的稳定序)。
    pub position: i64,
}

/// 单个尝试槽位:`credential_pos` = None 表示匿名尝试(不指名凭证);
/// `Some(pos)` = 调用方凭据池中的下标 —— 核心只指挥「第几把凭证 × 哪个接入点」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttemptSlot {
    pub endpoint_id: i64,
    pub credential_pos: Option<usize>,
}

/// 凭证调度的进程内瞬态(以 channel_id 为作用域;与路由层的 [`RotationState`]
/// 是两张表,id 不共用):`rotate` 的轮询游标 + `weighted` 的 SWRR 累加器。
#[derive(Default)]
pub struct KeyRotation {
    /// channel_id → `rotate` 的下一次取用名次。
    starts: Mutex<HashMap<i64, usize>>,
    /// channel_id → `weighted` 的累加器与计划期层集(成员 id = 凭证下标)。
    weighted: RotationState,
}

impl KeyRotation {
    /// `rotate` 的本请求起点:读游标取模并**推进一位**(等概率分摊;取用即计数,
    /// 每请求 +1 取模,usize::MAX 环绕)。
    pub fn start_index(&self, channel_id: i64, len: usize) -> usize {
        if len == 0 {
            return 0;
        }
        let mut cursors = self.starts.lock();
        let cur = cursors.entry(channel_id).or_insert(0);
        let idx = *cur % len;
        *cur = (*cur + 1) % usize::MAX;
        idx
    }

    /// `weighted` 的实际尝试落点计费:每把真正发起出站尝试的凭证恰一次。
    /// 未被尝试的同伴只累加不减免 ⇒ 权重不被跳过消耗。
    pub fn charge(&self, channel_id: i64, credential_pos: usize) {
        self.weighted.charge(channel_id, credential_pos as i64);
    }

    /// 渠道删除路径清扫:该渠道两类游标整项移除(新渠道复用 id 也不继承旧游标)。
    pub fn forget(&self, channel_id: i64) {
        self.starts.lock().remove(&channel_id);
        self.weighted.forget(channel_id);
    }
}

/// 凭证名次序下标表:(priority 降序, position 升序, 下标升序)。
fn rank(creds: &[CredentialSlot]) -> Vec<usize> {
    let mut ranked: Vec<usize> = (0..creds.len()).collect();
    ranked.sort_by_key(|&i| (std::cmp::Reverse(creds[i].priority), creds[i].position, i));
    ranked
}

/// 名次序 × 接入点序,从名次 `first` 起回卷,截断到 cap(`cap` = 0 由调用方钳 1)。
/// 零凭证 = 每接入点一次(端点序)。
fn sequence(
    creds: &[CredentialSlot],
    endpoints: &[EndpointSlot],
    ranked: &[usize],
    first: usize,
    cap: usize,
) -> Vec<AttemptSlot> {
    let cap = cap.max(1);
    let mut slots: Vec<AttemptSlot> =
        Vec::with_capacity(creds.len().min(cap) * endpoints.len().min(cap));
    if creds.is_empty() {
        slots.extend(endpoints.iter().take(cap).map(|ep| AttemptSlot {
            endpoint_id: ep.id,
            credential_pos: None,
        }));
        return slots;
    }
    let first = first % ranked.len();
    for off in 0..ranked.len() {
        let ki = ranked[(first + off) % ranked.len()];
        for ep in endpoints {
            if slots.len() >= cap {
                return slots;
            }
            slots.push(AttemptSlot {
                endpoint_id: ep.id,
                credential_pos: Some(ki),
            });
        }
    }
    slots
}

// ─── 凭证策略注册表(编译期闭集;新增策略 = 新实现 + 注册表一行)──────────────

/// 凭证策略种类(内置实现闭集;kind 串 = DB 词表)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AttemptPolicyKind {
    /// 轮询(缺省):每请求从轮询游标起回卷。
    #[default]
    Rotate,
    /// 顺序:恒从名次最高的凭证起。
    Ordered,
    /// 加权:最高 priority 层内按权重平滑轮询选首。
    Weighted,
}

impl AttemptPolicyKind {
    /// DB 词表稳定串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rotate => "rotate",
            Self::Ordered => "ordered",
            Self::Weighted => "weighted",
        }
    }

    /// 解析。退役词表归并到 `rotate`(迁移前四种形态都以轮询起点分摊);
    /// 未知值回落缺省。
    pub fn parse(s: &str) -> Self {
        match s {
            "ordered" => Self::Ordered,
            "weighted" => Self::Weighted,
            _ => Self::Rotate,
        }
    }
}

/// 凭证策略(提供商内部:凭证 × 接入点序列形态)。`plan` 是纯决策 —— 唯一的态变化是
/// `rotate` 取用即推进的轮询游标;`weighted` 的游标推进在 [`KeyRotation::charge`]。
pub trait AttemptPolicy: Send + Sync {
    fn kind(&self) -> AttemptPolicyKind;

    fn plan(
        &self,
        channel_id: i64,
        creds: &[CredentialSlot],
        endpoints: &[EndpointSlot],
        rotation: &KeyRotation,
        cap: usize,
    ) -> Vec<AttemptSlot>;
}

/// 轮询(缺省;迁移前 `credential_major` 原样 = 行为零漂移)。
#[derive(Default)]
pub struct RotatePolicy;

impl AttemptPolicy for RotatePolicy {
    fn kind(&self) -> AttemptPolicyKind {
        AttemptPolicyKind::Rotate
    }

    fn plan(
        &self,
        channel_id: i64,
        creds: &[CredentialSlot],
        endpoints: &[EndpointSlot],
        rotation: &KeyRotation,
        cap: usize,
    ) -> Vec<AttemptSlot> {
        let ranked = rank(creds);
        let first = rotation.start_index(channel_id, ranked.len());
        sequence(creds, endpoints, &ranked, first, cap)
    }
}

/// 顺序:主备形态 —— 恒从名次最高的凭证起,被拒即顺延。
#[derive(Default)]
pub struct OrderedPolicy;

impl AttemptPolicy for OrderedPolicy {
    fn kind(&self) -> AttemptPolicyKind {
        AttemptPolicyKind::Ordered
    }

    fn plan(
        &self,
        channel_id: i64,
        creds: &[CredentialSlot],
        endpoints: &[EndpointSlot],
        rotation: &KeyRotation,
        cap: usize,
    ) -> Vec<AttemptSlot> {
        // 切走后旧游标必须失明(两种游标都清)
        rotation.forget(channel_id);
        sequence(creds, endpoints, &rank(creds), 0, cap)
    }
}

/// 加权:最高 priority 层内 SWRR 选首,其余按名次回卷兜底。
#[derive(Default)]
pub struct WeightedPolicy;

impl AttemptPolicy for WeightedPolicy {
    fn kind(&self) -> AttemptPolicyKind {
        AttemptPolicyKind::Weighted
    }

    fn plan(
        &self,
        channel_id: i64,
        creds: &[CredentialSlot],
        endpoints: &[EndpointSlot],
        rotation: &KeyRotation,
        cap: usize,
    ) -> Vec<AttemptSlot> {
        let ranked = rank(creds);
        if creds.is_empty() {
            rotation.forget(channel_id);
            return sequence(creds, endpoints, &ranked, 0, cap);
        }
        let top: Vec<usize> = ranked
            .iter()
            .take_while(|&&i| creds[i].priority == creds[ranked[0]].priority)
            .copied()
            .collect();
        let members: Vec<(i64, i64)> = top
            .iter()
            .map(|&i| (i as i64, creds[i].weight.max(0)))
            .collect();
        let live: Vec<i64> = (0..creds.len() as i64).collect();
        let head = rotation.weighted.peek(channel_id, &live, &members);
        // `head` 是 `top` 内的位置;换算成名次序位置(高层在名次序里恒排最前)
        sequence(creds, endpoints, &ranked, head, cap)
    }
}

/// 凭证策略 kind 词表(管理端下拉/校验词表)。
pub const ATTEMPT_POLICY_KINDS: [AttemptPolicyKind; 3] = [
    AttemptPolicyKind::Rotate,
    AttemptPolicyKind::Ordered,
    AttemptPolicyKind::Weighted,
];

/// 取得一个凭证策略实例(编译期注册表;全无状态 ⇒ 单例即实例)。
pub fn attempt_policy(kind: AttemptPolicyKind) -> &'static dyn AttemptPolicy {
    use std::sync::OnceLock;
    static ROTATE: OnceLock<RotatePolicy> = OnceLock::new();
    static ORDERED: OnceLock<OrderedPolicy> = OnceLock::new();
    static WEIGHTED: OnceLock<WeightedPolicy> = OnceLock::new();
    match kind {
        AttemptPolicyKind::Rotate => ROTATE.get_or_init(RotatePolicy::default),
        AttemptPolicyKind::Ordered => ORDERED.get_or_init(OrderedPolicy::default),
        AttemptPolicyKind::Weighted => WEIGHTED.get_or_init(WeightedPolicy::default),
    }
}

/// 生成尝试槽位序列(缺省策略 `rotate` 的旧 API 门面;纯决策)。
pub fn plan_attempts(
    channel_id: i64,
    creds: &[CredentialSlot],
    endpoints: &[EndpointSlot],
    rotation: &KeyRotation,
    cap: usize,
) -> Vec<AttemptSlot> {
    RotatePolicy.plan(channel_id, creds, endpoints, rotation, cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eps(ids: &[i64]) -> Vec<EndpointSlot> {
        ids.iter().map(|&id| EndpointSlot { id }).collect()
    }

    /// n 枚等权、同优先级、位置即下标的凭证。
    fn creds(n: usize) -> Vec<CredentialSlot> {
        (0..n as i64)
            .map(|i| CredentialSlot {
                weight: 1,
                priority: 0,
                position: i,
            })
            .collect()
    }

    fn shape(slots: &[AttemptSlot]) -> Vec<(i64, Option<usize>)> {
        slots
            .iter()
            .map(|s| (s.endpoint_id, s.credential_pos))
            .collect()
    }

    #[test]
    fn rotate_enumerates_all_keys_per_endpoint() {
        // YTTRIUM_V1 P1 形态:1 接入点 × 3 凭证 —— 每请求穷尽全部凭证
        // (旧形只试 1 把 = 病灶),序 = 从轮询起点回卷。
        let rot = KeyRotation::default();
        let slots = plan_attempts(7, &creds(3), &eps(&[11]), &rot, 100);
        assert_eq!(
            slots.iter().map(|s| s.credential_pos).collect::<Vec<_>>(),
            vec![Some(0), Some(1), Some(2)]
        );
        assert!(slots.iter().all(|s| s.endpoint_id == 11));
    }

    #[test]
    fn rotation_start_advances_round_robin() {
        let rot = KeyRotation::default();
        assert_eq!(rot.start_index(7, 3), 0, "首请求起点 0");
        assert_eq!(rot.start_index(7, 3), 1, "跨请求 +1 取模");
        assert_eq!(rot.start_index(7, 3), 2);
        assert_eq!(rot.start_index(7, 3), 0, "回卷");
        // 起点 = 名次 1:2 凭证从起点回卷
        let slots = plan_attempts(7, &creds(2), &eps(&[11]), &rot, 100);
        assert_eq!(
            slots.iter().map(|s| s.credential_pos).collect::<Vec<_>>(),
            vec![Some(0), Some(1)]
        );
        let slots = plan_attempts(7, &creds(2), &eps(&[11]), &rot, 100);
        assert_eq!(
            slots.iter().map(|s| s.credential_pos).collect::<Vec<_>>(),
            vec![Some(1), Some(0)]
        );
    }

    #[test]
    fn cap_truncates_and_zero_cap_clamps_to_one_attempt() {
        let rot = KeyRotation::default();
        // 3 凭证 × 2 端点 = 6 槽,cap 4 截断(凭证主序:K0 全端点 → K1 全端点)
        let slots = plan_attempts(7, &creds(3), &eps(&[11, 12]), &rot, 4);
        assert_eq!(slots.len(), 4);
        assert_eq!(
            shape(&slots),
            vec![(11, Some(0)), (12, Some(0)), (11, Some(1)), (12, Some(1))]
        );
        // cap 0 = 旧编排环「cap 缺省」钳 1:恰一次尝试
        let slots = plan_attempts(7, &creds(3), &eps(&[11, 12]), &rot, 0);
        assert_eq!(slots.len(), 1);
    }

    #[test]
    fn anonymous_channel_walks_endpoints_once() {
        // 零凭证(匿名通道):无凭证轴,端点主序每接入点一次,槽位不带凭证。
        let rot = KeyRotation::default();
        let slots = plan_attempts(7, &[], &eps(&[11, 12]), &rot, 100);
        assert_eq!(shape(&slots), vec![(11, None), (12, None)]);
    }

    #[test]
    fn forget_blinds_old_channel_cursor() {
        // 渠道删除后游标整项移除(旧形只增不删 = 残留)。
        let rot = KeyRotation::default();
        for expected in [0usize, 1, 2, 3] {
            assert_eq!(rot.start_index(7, 5), expected, "逐请求推进");
        }
        rot.forget(7);
        assert_eq!(rot.start_index(7, 5), 0, "遗忘后从头计");
        rot.forget(8);
        assert_eq!(rot.start_index(8, 2), 0, "无记录渠道遗忘 = no-op");
    }

    #[test]
    fn attempt_policy_parse_maps_retired_names_onto_rotate() {
        assert_eq!(
            AttemptPolicyKind::parse("rotate"),
            AttemptPolicyKind::Rotate
        );
        assert_eq!(
            AttemptPolicyKind::parse("ordered"),
            AttemptPolicyKind::Ordered
        );
        assert_eq!(
            AttemptPolicyKind::parse("weighted"),
            AttemptPolicyKind::Weighted
        );
        for legacy in [
            "credential_major",
            "round_robin_endpoint_major",
            "weighted_random",
            "fill_first",
        ] {
            assert_eq!(
                AttemptPolicyKind::parse(legacy),
                AttemptPolicyKind::Rotate,
                "{legacy}"
            );
        }
        assert_eq!(
            AttemptPolicyKind::parse("nonsense"),
            AttemptPolicyKind::Rotate
        );
    }

    #[test]
    fn kind_strings_round_trip() {
        for kind in ATTEMPT_POLICY_KINDS {
            assert_eq!(AttemptPolicyKind::parse(kind.as_str()), kind);
        }
    }

    #[test]
    fn attempt_registry_returns_polymorphic_impls() {
        for kind in ATTEMPT_POLICY_KINDS {
            assert_eq!(attempt_policy(kind).kind(), kind);
        }
    }

    /// 名次 = priority 降序 → position 升序 → 下标:ordered 恒从主凭证起。
    #[test]
    fn ordered_starts_from_the_highest_ranked_credential() {
        let pool = vec![
            CredentialSlot {
                weight: 1,
                priority: 0,
                position: 5,
            }, // 下标 0:备
            CredentialSlot {
                weight: 1,
                priority: 5,
                position: 9,
            }, // 下标 1:主
            CredentialSlot {
                weight: 1,
                priority: 0,
                position: 1,
            }, // 下标 2:次
        ];
        let rot = KeyRotation::default();
        let first =
            attempt_policy(AttemptPolicyKind::Ordered).plan(7, &pool, &eps(&[11]), &rot, 100);
        let again =
            attempt_policy(AttemptPolicyKind::Ordered).plan(7, &pool, &eps(&[11]), &rot, 100);
        assert_eq!(
            shape(&first),
            vec![(11, Some(1)), (11, Some(2)), (11, Some(0))]
        );
        assert_eq!(shape(&again), shape(&first), "ordered 每请求同序(确定性)");
    }

    /// 加权:层内 70/30 收敛;计费只发生在尝试落点。
    #[test]
    fn weighted_swrr_converges_and_charges_only_the_attempted_head() {
        let pool = vec![
            CredentialSlot {
                weight: 70,
                priority: 0,
                position: 0,
            },
            CredentialSlot {
                weight: 30,
                priority: 0,
                position: 1,
            },
        ];
        let rot = KeyRotation::default();
        let policy = attempt_policy(AttemptPolicyKind::Weighted);
        let mut heads = HashMap::<Option<usize>, usize>::new();
        for _ in 0..1000 {
            let slots = policy.plan(7, &pool, &eps(&[11]), &rot, 100);
            *heads.entry(slots[0].credential_pos).or_insert(0) += 1;
            rot.charge(7, slots[0].credential_pos.unwrap());
        }
        let heavy = heads[&Some(0)];
        assert!((650..=750).contains(&heavy), "swrr off: {heavy}");
    }

    #[test]
    fn weighted_skipped_head_is_not_charged() {
        // 首位被本地过滤(冷却)⇒ 实际尝试第二位:只给第二位计费。
        let pool = vec![
            CredentialSlot {
                weight: 70,
                priority: 0,
                position: 0,
            },
            CredentialSlot {
                weight: 30,
                priority: 0,
                position: 1,
            },
        ];
        let rot = KeyRotation::default();
        let policy = attempt_policy(AttemptPolicyKind::Weighted);
        let slots = policy.plan(7, &pool, &eps(&[11]), &rot, 100);
        assert_eq!(slots[0].credential_pos, Some(0), "首次计划取权重大的");
        rot.charge(7, 1);
        let slots = policy.plan(7, &pool, &eps(&[11]), &rot, 100);
        assert_eq!(slots[0].credential_pos, Some(0), "未被尝试的权重不被消耗");
        // 健康路径走一步:计划零写,计费后轮转
        rot.charge(7, 0);
        let slots = policy.plan(7, &pool, &eps(&[11]), &rot, 100);
        assert_eq!(slots[0].credential_pos, Some(0));
    }

    #[test]
    fn weighted_without_weights_is_the_rank_order() {
        let pool = vec![
            CredentialSlot {
                weight: 0,
                priority: 0,
                position: 0,
            },
            CredentialSlot {
                weight: 0,
                priority: 0,
                position: 1,
            },
        ];
        let rot = KeyRotation::default();
        let slots =
            attempt_policy(AttemptPolicyKind::Weighted).plan(7, &pool, &eps(&[11]), &rot, 100);
        assert_eq!(
            shape(&slots),
            vec![(11, Some(0)), (11, Some(1))],
            "零权 = 名次序"
        );
    }

    #[test]
    fn weighted_only_rotates_within_the_top_priority_tier() {
        // 高层全被拒才顺延低层:低层凭证不参与选首。
        let pool = vec![
            CredentialSlot {
                weight: 1,
                priority: 10,
                position: 0,
            },
            CredentialSlot {
                weight: 100,
                priority: 0,
                position: 1,
            },
            CredentialSlot {
                weight: 100,
                priority: 0,
                position: 1,
            },
        ];
        let rot = KeyRotation::default();
        let slots =
            attempt_policy(AttemptPolicyKind::Weighted).plan(7, &pool, &eps(&[11]), &rot, 100);
        assert_eq!(
            slots[0].credential_pos,
            Some(0),
            "低层权重再大也不抢首(层 = 顺延序)"
        );
        assert_eq!(
            shape(&slots),
            vec![(11, Some(0)), (11, Some(1)), (11, Some(2))]
        );
    }

    #[test]
    fn ordered_clears_stale_rotation_state() {
        // 从 rotate 切到 ordered:旧游标失明;切回 rotate 从头计。
        let pool = creds(3);
        let rot = KeyRotation::default();
        for _ in 0..2 {
            plan_attempts(7, &pool, &eps(&[11]), &rot, 100);
        }
        attempt_policy(AttemptPolicyKind::Ordered).plan(7, &pool, &eps(&[11]), &rot, 100);
        let slots = plan_attempts(7, &pool, &eps(&[11]), &rot, 100);
        assert_eq!(slots[0].credential_pos, Some(0), "切走后旧游标必须失明");
    }

    #[test]
    fn every_policy_handles_an_empty_pool_and_cap() {
        let rot = KeyRotation::default();
        for kind in ATTEMPT_POLICY_KINDS {
            assert!(
                attempt_policy(kind).plan(7, &[], &[], &rot, 100).is_empty(),
                "{kind:?}"
            );
            let slots = attempt_policy(kind).plan(7, &creds(2), &eps(&[11]), &rot, 1);
            assert_eq!(slots.len(), 1, "{kind:?} cap=1");
        }
    }
}
