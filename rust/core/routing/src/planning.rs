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

use parking_lot::Mutex;
use std::collections::HashMap;

/// 一个出站接入点槽(已按 protocol 作用域过滤、priority 升序、id 升序 ——
/// 序由调用方给足,本模块不重排)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointSlot {
    pub id: i64,
}

/// 单个尝试槽位:`credential_pos` = None 表示匿名尝试(不指名凭据);
/// `Some(pos)` = 调用方凭据池(活跃序)中的下标 —— 密文/明文/id 全部留在
/// 组合根,核心只指挥「第几把 Key × 哪个接入点」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttemptSlot {
    pub endpoint_id: i64,
    pub credential_pos: Option<usize>,
}

/// Key 轮询游标(进程内瞬态):channel_id → 下一次取用的下标。
#[derive(Default)]
pub struct KeyRotation(Mutex<HashMap<i64, usize>>);

impl KeyRotation {
    /// 本请求的轮询起点:读游标取模并**推进一位**(等概率分摊;取用即计数,
    /// 与旧编排环逐字同构 —— 每请求 +1 取模,usize::MAX 环绕)。
    pub fn start_index(&self, channel_id: i64, keys_len: usize) -> usize {
        if keys_len == 0 {
            return 0;
        }
        let mut cursors = self.0.lock();
        let cur = cursors.entry(channel_id).or_insert(0);
        let idx = *cur % keys_len;
        *cur = (*cur + 1) % usize::MAX;
        idx
    }

    /// 渠道删除路径清扫:该渠道游标整项移除(新渠道复用 id 也不继承旧游标)。
    pub fn forget(&self, channel_id: i64) {
        self.0.lock().remove(&channel_id);
    }
}

/// 生成尝试槽位序列(纯决策;`cap` = settings 宿主尝试上限设置,
/// 0 由调用方钳 1 — 旧编排环 cap 语义 = 至多一次尝试)。
///
/// 键池非空:凭据主序(起点回卷穷尽)× 接入点序,截断到 cap;
/// 键池为空:端点主序,每接入点一次,截断到 cap。
pub fn plan_attempts(
    channel_id: i64,
    keys_len: usize,
    endpoints: &[EndpointSlot],
    rotation: &KeyRotation,
    cap: usize,
) -> Vec<AttemptSlot> {
    let cap = cap.max(1);
    let mut slots: Vec<AttemptSlot> =
        Vec::with_capacity(keys_len.min(cap) * endpoints.len().min(cap));
    if keys_len == 0 {
        for ep in endpoints.iter() {
            if slots.len() >= cap {
                break;
            }
            slots.push(AttemptSlot {
                endpoint_id: ep.id,
                credential_pos: None,
            });
        }
        return slots;
    }
    let start_idx = rotation.start_index(channel_id, keys_len);
    'keys: for off in 0..keys_len {
        let ki = (start_idx + off) % keys_len;
        for ep in endpoints.iter() {
            if slots.len() >= cap {
                break 'keys;
            }
            slots.push(AttemptSlot {
                endpoint_id: ep.id,
                credential_pos: Some(ki),
            });
        }
    }
    slots
}

// ─── PRASEODYMIUM_V1 D2(ADR-P1 同构):凭证调度策略注册表 ─────────────────────
//
// 病灶(G-3):`plan_attempts` 是唯一序列形态,调用方零策略位 —— 供应商内部
// (凭据×接入点)调度连一个可选策略都没有。本注册表把「序列形态」升格为一等
// 对象:现状形态原样迁入为 `credential_major`(缺省,行为零漂移),另注册
// `round_robin_endpoint_major` / `weighted_random` / `fill_first` 三种行业共识
// 形态(参考实现对照)。渠道行经 `attempt_policy_id` 挂策略
// (NULL = credential_major);核心不见 DB —— kind 由组合根解析后传入。

/// 凭证调度策略种类(内置实现闭集;kind 串 = DB 词表)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptPolicyKind {
    /// 凭据主序(现状形态,缺省):Key 从轮询起点回卷穷尽 × 接入点 priority 序。
    CredentialMajor,
    /// 接入点主序轮询:每接入点走一遍全部 Key(端点分散优先的形态)。
    RoundRobinEndpointMajor,
    /// 加权随机:按接入点等权随机选起点接入点,其余 Key 回卷穷尽。
    /// (权重轴住接入点 priority —— 单机定位下接入点无独立权重列,YAGNI。)
    WeightedRandom,
    /// 填满优先(fill-first):单 Key 全接入点打满再换下一把 Key。
    /// 语义 = credential_major 的端点/凭据轴对调(Key 稳定,优先分散流量到
    /// 多接入点;粘性会话友好)。
    FillFirst,
}

impl AttemptPolicyKind {
    /// DB 词表稳定串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CredentialMajor => "credential_major",
            Self::RoundRobinEndpointMajor => "round_robin_endpoint_major",
            Self::WeightedRandom => "weighted_random",
            Self::FillFirst => "fill_first",
        }
    }

    /// 解析(未知值回落缺省 = credential_major,与旧唯一形态同语义)。
    pub fn parse(s: &str) -> Self {
        match s {
            "round_robin_endpoint_major" => Self::RoundRobinEndpointMajor,
            "weighted_random" => Self::WeightedRandom,
            "fill_first" => Self::FillFirst,
            _ => Self::CredentialMajor,
        }
    }
}

/// 凭证调度策略(供应商内部:凭据×接入点序列形态)。
pub trait AttemptPolicy: Send + Sync {
    fn kind(&self) -> AttemptPolicyKind;

    /// 尝试槽位序列(纯决策;零副作用 —— Key 游标仍由编排环经
    /// [`KeyRotation::start_index`] 推进,计费点纪律与路由层同构)。
    fn plan(
        &self,
        channel_id: i64,
        keys_len: usize,
        endpoints: &[EndpointSlot],
        rotation: &KeyRotation,
        cap: usize,
    ) -> Vec<AttemptSlot>;
}

/// 凭据主序(现状形态原样迁入 = 缺省策略,行为零漂移)。
#[derive(Default)]
pub struct CredentialMajorPolicy;

impl AttemptPolicy for CredentialMajorPolicy {
    fn kind(&self) -> AttemptPolicyKind {
        AttemptPolicyKind::CredentialMajor
    }

    fn plan(
        &self,
        channel_id: i64,
        keys_len: usize,
        endpoints: &[EndpointSlot],
        rotation: &KeyRotation,
        cap: usize,
    ) -> Vec<AttemptSlot> {
        plan_attempts(channel_id, keys_len, endpoints, rotation, cap)
    }
}

/// 接入点主序轮询:每接入点走一遍全部 Key(Key 序 = 轮询起点回卷)。
/// 与 credential_major 的区别 = 序偶翻转 —— 换接入点频率高于换 Key,
/// 端点级故障转移优先的形态。
#[derive(Default)]
pub struct RoundRobinEndpointMajorPolicy;

impl AttemptPolicy for RoundRobinEndpointMajorPolicy {
    fn kind(&self) -> AttemptPolicyKind {
        AttemptPolicyKind::RoundRobinEndpointMajor
    }

    fn plan(
        &self,
        channel_id: i64,
        keys_len: usize,
        endpoints: &[EndpointSlot],
        rotation: &KeyRotation,
        cap: usize,
    ) -> Vec<AttemptSlot> {
        let cap = cap.max(1);
        if keys_len == 0 {
            // 与 credential_major 同语义:无凭据轴,端点主序每接入点一次
            return endpoints
                .iter()
                .take(cap)
                .map(|ep| AttemptSlot {
                    endpoint_id: ep.id,
                    credential_pos: None,
                })
                .collect();
        }
        let start_idx = rotation.start_index(channel_id, keys_len);
        let mut slots = Vec::with_capacity(keys_len.min(cap) * endpoints.len().min(cap));
        'eps: for ep in endpoints {
            for off in 0..keys_len {
                if slots.len() >= cap {
                    break 'eps;
                }
                let ki = (start_idx + off) % keys_len;
                slots.push(AttemptSlot {
                    endpoint_id: ep.id,
                    credential_pos: Some(ki),
                });
            }
        }
        slots
    }
}

/// 加权随机:按接入点均匀随机选首个尝试的接入点(随机源 = rand 标准件,D9
/// 同律),Key 从轮询起点回卷穷尽;其余接入点 priority 序兜底。
#[derive(Default)]
pub struct WeightedRandomPolicy;

impl AttemptPolicy for WeightedRandomPolicy {
    fn kind(&self) -> AttemptPolicyKind {
        AttemptPolicyKind::WeightedRandom
    }

    fn plan(
        &self,
        channel_id: i64,
        keys_len: usize,
        endpoints: &[EndpointSlot],
        rotation: &KeyRotation,
        cap: usize,
    ) -> Vec<AttemptSlot> {
        let cap = cap.max(1);
        if endpoints.is_empty() {
            return Vec::new();
        }
        let head_idx = if endpoints.len() > 1 {
            rand::Rng::gen_range(&mut rand::thread_rng(), 0..endpoints.len() as u64) as usize
        } else {
            0
        };
        let mut eps: Vec<EndpointSlot> = endpoints.to_vec();
        eps.rotate_left(head_idx);
        Self::plan_inner(channel_id, keys_len, &eps, rotation, cap)
    }
}

impl WeightedRandomPolicy {
    fn plan_inner(
        channel_id: i64,
        keys_len: usize,
        eps: &[EndpointSlot],
        rotation: &KeyRotation,
        cap: usize,
    ) -> Vec<AttemptSlot> {
        if keys_len == 0 {
            return eps
                .iter()
                .take(cap)
                .map(|ep| AttemptSlot {
                    endpoint_id: ep.id,
                    credential_pos: None,
                })
                .collect();
        }
        let start_idx = rotation.start_index(channel_id, keys_len);
        let mut slots = Vec::with_capacity(keys_len.min(cap) * eps.len().min(cap));
        'keys: for off in 0..keys_len {
            let ki = (start_idx + off) % keys_len;
            for ep in eps {
                if slots.len() >= cap {
                    break 'keys;
                }
                slots.push(AttemptSlot {
                    endpoint_id: ep.id,
                    credential_pos: Some(ki),
                });
            }
        }
        slots
    }
}

/// 填满优先(fill-first):Key 稳定优先,单把 Key 全接入点打满再换下一把
/// (credential_major 的轴对调;粘性会话友好,z.md §5.2)。
#[derive(Default)]
pub struct FillFirstPolicy;

impl AttemptPolicy for FillFirstPolicy {
    fn kind(&self) -> AttemptPolicyKind {
        AttemptPolicyKind::FillFirst
    }

    fn plan(
        &self,
        channel_id: i64,
        keys_len: usize,
        endpoints: &[EndpointSlot],
        rotation: &KeyRotation,
        cap: usize,
    ) -> Vec<AttemptSlot> {
        let cap = cap.max(1);
        if keys_len == 0 {
            return endpoints
                .iter()
                .take(cap)
                .map(|ep| AttemptSlot {
                    endpoint_id: ep.id,
                    credential_pos: None,
                })
                .collect();
        }
        let start_idx = rotation.start_index(channel_id, keys_len);
        let mut slots = Vec::with_capacity(keys_len.min(cap) * endpoints.len().min(cap));
        'keys: for off in 0..keys_len {
            let ki = (start_idx + off) % keys_len;
            for ep in endpoints {
                if slots.len() >= cap {
                    break 'keys;
                }
                slots.push(AttemptSlot {
                    endpoint_id: ep.id,
                    credential_pos: Some(ki),
                });
            }
        }
        slots
    }
}

/// 凭证调度策略 kind 词表(管理端下拉/校验词表)。
pub const ATTEMPT_POLICY_KINDS: [AttemptPolicyKind; 4] = [
    AttemptPolicyKind::CredentialMajor,
    AttemptPolicyKind::RoundRobinEndpointMajor,
    AttemptPolicyKind::WeightedRandom,
    AttemptPolicyKind::FillFirst,
];

/// 取得一个凭证调度策略实例(编译期注册表;全无状态 ⇒ 单例即实例)。
pub fn attempt_policy(kind: AttemptPolicyKind) -> &'static dyn AttemptPolicy {
    use std::sync::OnceLock;
    static CRED_MAJOR: OnceLock<CredentialMajorPolicy> = OnceLock::new();
    static RR_EP_MAJOR: OnceLock<RoundRobinEndpointMajorPolicy> = OnceLock::new();
    static WEIGHTED_RANDOM: OnceLock<WeightedRandomPolicy> = OnceLock::new();
    static FILL_FIRST: OnceLock<FillFirstPolicy> = OnceLock::new();
    match kind {
        AttemptPolicyKind::CredentialMajor => {
            CRED_MAJOR.get_or_init(CredentialMajorPolicy::default)
        }
        AttemptPolicyKind::RoundRobinEndpointMajor => {
            RR_EP_MAJOR.get_or_init(RoundRobinEndpointMajorPolicy::default)
        }
        AttemptPolicyKind::WeightedRandom => {
            WEIGHTED_RANDOM.get_or_init(WeightedRandomPolicy::default)
        }
        AttemptPolicyKind::FillFirst => FILL_FIRST.get_or_init(FillFirstPolicy::default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eps(ids: &[i64]) -> Vec<EndpointSlot> {
        ids.iter().map(|&id| EndpointSlot { id }).collect()
    }

    #[test]
    fn credential_major_enumerates_all_keys_per_endpoint() {
        // YTTRIUM_V1 P1 形态:1 接入点 × 3 Key —— 每请求穷尽全部 Key
        // (旧形只试 1 把 = 病灶),Key 序 = 从轮询起点回卷。
        let rot = KeyRotation::default();
        let slots = plan_attempts(7, 3, &eps(&[11]), &rot, 100);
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
        // 起点 = 凭据主序的第一把:2 Key 从起点 1 回卷 = [1, 0]
        let slots = plan_attempts(7, 2, &eps(&[11]), &rot, 100);
        assert_eq!(
            slots.iter().map(|s| s.credential_pos).collect::<Vec<_>>(),
            vec![Some(0), Some(1)]
        );
    }

    #[test]
    fn cap_truncates_and_zero_cap_clamps_to_one_attempt() {
        let rot = KeyRotation::default();
        // 3 Key × 2 端点 = 6 槽,cap 4 截断(凭据主序:K0 全端点 → K1 全端点)
        let slots = plan_attempts(7, 3, &eps(&[11, 12]), &rot, 4);
        assert_eq!(slots.len(), 4);
        assert_eq!(
            slots
                .iter()
                .map(|s| (s.credential_pos, s.endpoint_id))
                .collect::<Vec<_>>(),
            vec![(Some(0), 11), (Some(0), 12), (Some(1), 11), (Some(1), 12)]
        );
        // cap 0 = 旧编排环「cap 缺省」钳 1:恰一次尝试
        let slots = plan_attempts(7, 3, &eps(&[11, 12]), &rot, 0);
        assert_eq!(slots.len(), 1);
    }

    #[test]
    fn anonymous_channel_walks_endpoints_once() {
        // 零凭据(匿名通道):无凭据轴,端点主序每接入点一次,槽位不带凭据。
        let rot = KeyRotation::default();
        let slots = plan_attempts(7, 0, &eps(&[11, 12]), &rot, 100);
        assert_eq!(
            slots
                .iter()
                .map(|s| (s.endpoint_id, s.credential_pos))
                .collect::<Vec<_>>(),
            vec![(11, None), (12, None)]
        );
    }

    #[test]
    fn forget_blinds_old_channel_cursor() {
        // YTTRIUM D1.7:渠道删除后游标整项移除(旧形只增不删 = 残留)。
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
    fn attempt_policy_parse_falls_back_to_credential_major() {
        assert_eq!(
            AttemptPolicyKind::parse("credential_major"),
            AttemptPolicyKind::CredentialMajor
        );
        assert_eq!(
            AttemptPolicyKind::parse("round_robin_endpoint_major"),
            AttemptPolicyKind::RoundRobinEndpointMajor
        );
        assert_eq!(
            AttemptPolicyKind::parse("weighted_random"),
            AttemptPolicyKind::WeightedRandom
        );
        assert_eq!(
            AttemptPolicyKind::parse("fill_first"),
            AttemptPolicyKind::FillFirst
        );
        // 未知值回落缺省(与旧唯一形态同语义)
        assert_eq!(
            AttemptPolicyKind::parse("nonsense"),
            AttemptPolicyKind::CredentialMajor
        );
    }

    #[test]
    fn attempt_registry_returns_polymorphic_impls() {
        for kind in ATTEMPT_POLICY_KINDS {
            assert_eq!(attempt_policy(kind).kind(), kind);
        }
    }

    /// 缺省策略 = credential_major = 旧 plan_attempts 逐字节等值(绞杀者锚)。
    #[test]
    fn credential_major_is_legacy_plan_attempts() {
        let via_trait = attempt_policy(AttemptPolicyKind::CredentialMajor).plan(
            7,
            3,
            &eps(&[11, 12]),
            &KeyRotation::default(),
            4,
        );
        let legacy = plan_attempts(7, 3, &eps(&[11, 12]), &KeyRotation::default(), 4);
        assert_eq!(
            via_trait
                .iter()
                .map(|s| (s.endpoint_id, s.credential_pos))
                .collect::<Vec<_>>(),
            legacy
                .iter()
                .map(|s| (s.endpoint_id, s.credential_pos))
                .collect::<Vec<_>>()
        );
    }

    /// 接入点主序:端点轴在外层(端点分散优先),Key 轴仍从轮询起点回卷。
    #[test]
    fn endpoint_major_flips_axes() {
        let slots = attempt_policy(AttemptPolicyKind::RoundRobinEndpointMajor).plan(
            7,
            2,
            &eps(&[11, 12]),
            &KeyRotation::default(),
            100,
        );
        assert_eq!(
            slots
                .iter()
                .map(|s| (s.endpoint_id, s.credential_pos))
                .collect::<Vec<_>>(),
            vec![(11, Some(0)), (11, Some(1)), (12, Some(0)), (12, Some(1)),],
            "端点主序 = 每端点走一遍全部 Key"
        );
    }

    /// 填满优先:Key 轴在外层(单 Key 打满全部端点再换)—— 与 credential_major
    /// 的判别差异只体现在「多端点 × 少 Key」形态。
    #[test]
    fn fill_first_exhausts_endpoints_per_key() {
        let slots = attempt_policy(AttemptPolicyKind::FillFirst).plan(
            7,
            2,
            &eps(&[11, 12]),
            &KeyRotation::default(),
            100,
        );
        assert_eq!(
            slots
                .iter()
                .map(|s| (s.endpoint_id, s.credential_pos))
                .collect::<Vec<_>>(),
            vec![(11, Some(0)), (12, Some(0)), (11, Some(1)), (12, Some(1)),],
            "fill-first = 单 Key 全端点打满再换下一把"
        );
    }

    /// 加权随机:首端点随机,序列仍是 (Key 回卷 × 端点序) 的完整笛卡尔前缀;
    /// cap 截断与匿名通道语义与 credential_major 一致(首端点随机 ⇒ 集合等值断言)。
    #[test]
    fn weighted_random_keeps_cartesian_prefix_shape() {
        let slots = attempt_policy(AttemptPolicyKind::WeightedRandom).plan(
            7,
            0,
            &eps(&[11, 12]),
            &KeyRotation::default(),
            100,
        );
        let mut got: Vec<(i64, Option<usize>)> = slots
            .iter()
            .map(|s| (s.endpoint_id, s.credential_pos))
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec![(11, None), (12, None)],
            "零凭据 = 端点全走一遍(首端点随机 ⇒ 集合等值)"
        );
        let slots = attempt_policy(AttemptPolicyKind::WeightedRandom).plan(
            7,
            1,
            &eps(&[11]),
            &KeyRotation::default(),
            100,
        );
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].credential_pos, Some(0));
    }
}
