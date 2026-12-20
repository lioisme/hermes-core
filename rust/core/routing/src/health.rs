//! CADMIUM_V1 R5(V144)立面 + YTTRIUM_V1 D1.2/D1.3 重构(第三十八次业主后令①②):
//! 候选腿的**失败域记忆** = 三态熔断器(Closed / Open / HalfOpen)。
//!
//! 病灶(凭据路由审计 + 业主熔断令):
//! * 旧形 = 纯 TTL 冷却表 `HashMap<LegKey, Instant>` —— 无连败记忆、无半开探测、
//!   无 Retry-After 感知;必失败腿每 60s 恒定重撞一次;
//! * 降级双层连坐:一次凭据失败同时降级凭据与渠道 —— 多 Key 渠道里一把坏 Key
//!   把整渠道让位 60s(瞬时配额抖动放大成渠道级降级);
//! * `LegKey` 无接入点维 —— 一台坏镜像主机冷却整个渠道。
//!
//! **本模块**(V231/V232):
//! * 三态闭环:`Closed --cool_down 类失败--> Open(until = max(地板, Retry-After)
//!   × 2^(streak-1),顶 3600s);Open 到期且有请求到达 --> HalfOpen(放行**至多
//!   1 个**在途探测,不建后台探针 —— 探测由真实请求承担);探测成功 --> Closed
//!   (streak 清零);探测失败 --> Open(streak+1,指数退避)。全冷却 fail-open
//!   原样保留(CADMIUM 在册立场:运维态不得变成对用户的硬拒绝)。
//! * 降级层级 = 失败实际牵连层级(V232):`Credential` 类 → 凭据层
//!   `(channel, None, Some(cred))`;`Transport`/`Parse`/`EnvelopeUnrecognized`
//!   → 接入点层 `(channel, Some(ep), None)`;其余 cool_down 类(Quota/Capacity/
//!   UpstreamServerError/ModelUnavailable)→ 渠道层 `(channel, None, None)`。
//!   尝试过滤 = 三层覆盖键任一 Open 即跳过该尝试。
//!
//! 归属论证(不变):驱动层被宪法 C9 禁止持共享可变态、C10 禁止自建连接;
//! 计量层只看得到最终一行账;只有本层同时知道「是哪条腿」与「这次失败属于哪一类」。
//! 与 [`crate::strategy::RotationState`] 和编排环的 Key 游标([`crate::planning::KeyRotation`])
//! 同层同性质:进程内、瞬态、丢了不影响正确性(多实例各计各的 = 在册局限)。
//!
//! 寿命地板由 宿主设置键 leg_cooldown_secs 单点决定(**0 = 关闭 = 本模块
//! 的回滚位**,不吃 Retry-After、不进状态机);是否降级由语义类别单点决定
//! (`drivers/trait::fault::FailureClass::cool_down`)—— 参数方言分歧不降级
//! (那是「这条腿不接受这个参数」,腿本身是健康的)。地板读数经编排环按请求
//! 传入(判定在核心、查数经组合根,P-7 纯数据入参形态)。
//!
//! **fail-open 是刻意的**:全部候选都在冷却时照常放行。运维态不得变成对用户
//! 的硬拒绝 —— 宁可撞一次已知会失败的腿,也不返回一个没人能修的 503。

use hermes_core_drivers::fault::FailureClass;
use hermes_core_primitives::time::now_epoch;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::resilience::{ErrorRateWindow, ResilienceParams};

// HYDRARGYUM_V1 D5:墙钟 epoch 秒(账号禁用窗的 `blocked_until` 是**跨重启**事实,
// 只能用墙钟表达 —— `Instant` 单调钟不可持久化)。
// TG05/D1:取时钟恒走全程序唯一取时钟点 `shared::time::now_epoch`
// (旧自建 `SystemTime` 形退役;读不到系统时间 = 0 的兜底语义随单源收编)。

/// 一条腿的三维身份:渠道 + 接入点 + 凭据(`None` = 该层不指名)。
/// **实际降级只落三个覆盖层键**:`(ch, None, None)` 渠道层、
/// `(ch, Some(ep), None)` 接入点层、`(ch, None, Some(cred))` 凭据层 ——
/// 尝试过滤按「覆盖本尝试的三层键」判定,精确组合键永不使用。
pub type LegKey = (i64, Option<i64>, Option<i64>);

/// 账号边界键(D5 / ADR-P4):宿主凭证行账号边界键(account_key)的归一形态。
/// `None` = 未声明账号边界(每凭据独立,现状语义,回滚位);`Some(key)` =
/// 同 key 凭据共享账号级冷却窗。归一(hash)由持有方完成,核心只见不透明键。
pub type AccountKey = Option<String>;

/// V232 降级层级单点:失败类别 → 该次失败实际牵连的覆盖层键。
/// 判据单源 = `FailureClass::cool_down`(参数方言分歧不降级 —— 那是「这条腿
/// 不接受这个参数」,腿本身是健康的);层级选择唯一住址 = 本函数(禁第二份
/// 分派规则,YTTRIUM_V1 D1.2「禁双层连坐」的机制面)。
pub fn demote_key_for(
    class: FailureClass,
    channel_id: i64,
    endpoint_id: Option<i64>,
    credential_id: Option<i64>,
) -> LegKey {
    match class {
        FailureClass::Credential => (channel_id, None, credential_id),
        FailureClass::Transport | FailureClass::Parse | FailureClass::EnvelopeUnrecognized => {
            (channel_id, endpoint_id, None)
        }
        _ => (channel_id, None, None),
    }
}

/// 账号级冷却键(ADR-P4 覆盖层第四维):`(channel_id, account_key)`。
/// 命中 ⇒ 该 account_key 下**全部**凭据让位;凭证窗与三层覆盖键正交
/// (账号窗是资金/配额语义的连坐,不是传输层连坐 —— fail-closed 合法例外,
/// V-RG6)。键域 = `("account", channel_id, key)` 前缀防与腿键碰撞。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AccountWindowKey {
    pub channel_id: i64,
    pub account_key: String,
}

impl AccountWindowKey {
    pub fn new(channel_id: i64, account_key: &str) -> Self {
        Self {
            channel_id,
            account_key: account_key.to_string(),
        }
    }
}

/// 熔断器状态(三态闭环;HalfOpen = 已到期、放行了一个在途探测)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakerState {
    Closed,
    Open,
    HalfOpen,
}

impl BreakerState {
    /// 运维出参 wire 值(admin health 快照;稳定契约)。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Open => "open",
            Self::HalfOpen => "half_open",
        }
    }
}

/// 单腿熔断器记忆(进程内瞬态;streak = 连败计数,成功即清零)。
#[derive(Debug, Clone)]
struct Breaker {
    state: BreakerState,
    /// Open 到期时刻(HalfOpen 态下 = 过去时刻,仅作占位)
    open_until: Instant,
    streak: u32,
    /// HalfOpen 已放行一个探测(在途);其余请求视同 Open(不叠加并发探测)。
    probe_admitted: bool,
}

#[derive(Default)]
struct State {
    legs: HashMap<LegKey, Breaker>,
    /// 账号级冷却窗(D5 / ADR-P4):资金/配额类 429 的连坐域 —— 同 account_key
    /// 全部凭据让位。独立表(与腿键不混),TTL 语义同腿窗。
    accounts: HashMap<AccountWindowKey, Instant>,
    /// 账号禁用窗(资金/配额耗尽类):`None` = 无 TTL —— 人工解除
    /// (`reset_account`)是唯一出口(重试清不掉的资金语义,V-RG6 例外);
    /// `Some(until_epoch)` = 带到期时刻的窗(到期自动恢复候选)。
    ///
    /// HYDRARGYUM_V1 D5(第七十次业主令① / 审计 V-006):本表**DB 为准 + 内存为
    /// 缓存** —— 事实住 `upstream_account_blocks`(跨重启存活),本表只是读路径
    /// 的进程内缓存,由组合根装载/回灌(`seed_account_blocks`)。旧形「纯进程内
    /// 集合」= 重启即失效的隐性限制(界面不可见且无法解释为何恢复)。
    blocked: HashMap<AccountWindowKey, Option<i64>>,
    /// 剪枝节流时刻。过期项不删也只多占一个槽,但「长期只读不写」会让表体无界
    /// —— 本仓为同类泄漏修过 P0(见审计臂 AP8)。
    last_prune: Option<Instant>,
    /// 渠道级错误率滑动窗(PLATINUM_V2 D7 / AC-10):与三态熔断器正交,
    /// 防「不连续但高频」的慢速劣化。键 = channel_id(渠道级语义)。
    error_rates: HashMap<i64, ErrorRateWindow>,
}

#[derive(Default)]
pub struct LegHealth {
    /// 整张表一把锁:读路径只有一次哈希查找,写路径只在失败时发生。
    /// 此规模下拆细锁是负收益(与 Key 游标一把 Mutex 的同族判断)。
    state: parking_lot::Mutex<State>,
    /// 观测计数(D1.6/Y-11;/metrics 渲染边界读;锁外原子,量级 = 失败率)。
    hits: AtomicU64,
    probe_admitted: AtomicU64,
    probe_failed: AtomicU64,
}

impl LegHealth {
    pub fn key(channel_id: i64, endpoint_id: Option<i64>, credential_id: Option<i64>) -> LegKey {
        (channel_id, endpoint_id, credential_id)
    }

    /// 该腿此刻是否应被跳过(读侧,可迁移状态):
    /// * Closed = false(可尝试);
    /// * Open 未到期 = true(冷却跳过);
    /// * Open 已到期 = 转 HalfOpen 并**放行本次**(返回 false = 本次即探测);
    /// * HalfOpen 且探测未归 = true(不叠加并发探测;探测在途)。
    pub fn is_cooling(&self, key: LegKey) -> bool {
        let now = Instant::now();
        let mut st = self.state.lock();
        match st.legs.get_mut(&key) {
            None => false,
            Some(b) => match b.state {
                BreakerState::Closed => false,
                BreakerState::Open => {
                    if b.open_until > now {
                        self.hits.fetch_add(1, Ordering::Relaxed);
                        true
                    } else {
                        // 到期 → 半开放行一个探测(V231;不建后台探针)
                        b.state = BreakerState::HalfOpen;
                        b.probe_admitted = true;
                        self.probe_admitted.fetch_add(1, Ordering::Relaxed);
                        false
                    }
                }
                BreakerState::HalfOpen => {
                    self.hits.fetch_add(1, Ordering::Relaxed);
                    b.probe_admitted
                }
            },
        }
    }

    /// 失败降级(写侧):`base_secs` = settings 地板(≤0 = 关闭,不产生状态);
    /// `retry_after` = 上游明示秒数(取 `max(地板, retry_after)`);连败指数退避
    /// 倍率/封顶吃入参(params,V-RG2 参数单源 —— 缺省 `ResilienceParams` 与
    /// 旧常量形态逐字节等值)。HalfOpen 态的探测失败同径(重开)。
    pub fn demote(&self, key: LegKey, base_secs: i64, retry_after: Option<u64>) {
        self.demote_with(key, &ResilienceParams::default(), base_secs, retry_after);
    }

    /// 参数化降级(V-RG2):时长公式 = `max(地板, RA) × multiplier^(streak -
    /// threshold)` 封顶 `cap_secs`(缺省 params = 现状公式)。
    pub fn demote_with(
        &self,
        key: LegKey,
        params: &ResilienceParams,
        base_secs: i64,
        retry_after: Option<u64>,
    ) {
        if base_secs <= 0 {
            return;
        }
        let now = Instant::now();
        let mut st = self.state.lock();
        if st
            .legs
            .get(&key)
            .is_some_and(|b| b.state == BreakerState::HalfOpen)
        {
            self.probe_failed.fetch_add(1, Ordering::Relaxed);
        }
        let streak = st.legs.get(&key).map_or(0, |b| b.streak) + 1;
        let mut params = *params;
        params.cooldown_floor_secs = base_secs;
        let secs = params.backoff_secs(streak as i64, retry_after);
        st.legs.insert(
            key,
            Breaker {
                state: BreakerState::Open,
                open_until: now + Duration::from_secs(secs),
                streak,
                probe_admitted: false,
            },
        );
        if st
            .last_prune
            .is_none_or(|t| now - t >= Duration::from_secs(60))
        {
            st.last_prune = Some(now);
            st.legs
                .retain(|_, b| b.state != BreakerState::Open || b.open_until > now);
            // 账号 TTL 窗随剪枝一并清扫(同族纪律:过期项不留)
            st.accounts.retain(|_, until| *until > now);
            // HYDRARGYUM_V1 D5:带到期时刻的禁用窗同律清扫(永久窗 `None` 保留)
            let epoch = now_epoch();
            st.blocked
                .retain(|_, until| until.is_none_or(|t| t > epoch));
        }
    }

    /// 成功闭合(写侧):清该腿记忆(streak 归零,HalfOpen 探测成功 = Closed;
    /// Closed 态成功 = 无操作)。成功路径零写放大:仅 streak>0 或 HalfOpen 的腿落表。
    pub fn record_success(&self, key: LegKey) {
        let mut st = self.state.lock();
        if let Some(b) = st.legs.get_mut(&key) {
            if b.streak > 0 || b.state != BreakerState::Closed {
                st.legs.remove(&key);
            }
        }
    }

    /// 记录一次渠道级出站结果(错误率滑动窗;PLATINUM_V2 D7)。
    /// `window_secs <= 0` = 关闭位(零表写入)。
    pub fn note_channel_outcome(&self, channel_id: i64, success: bool, window_secs: i64) {
        if window_secs <= 0 {
            return;
        }
        let now = Instant::now();
        let mut st = self.state.lock();
        st.error_rates
            .entry(channel_id)
            .or_insert_with(|| ErrorRateWindow::new(window_secs))
            .record(now, success);
    }

    /// 渠道错误率窗是否 Open(读侧;窗口滑出即自动恢复)。
    pub fn is_channel_error_rate_open(
        &self,
        channel_id: i64,
        min_samples: i64,
        threshold_permille: i64,
    ) -> bool {
        let now = Instant::now();
        let mut st = self.state.lock();
        st.error_rates
            .get_mut(&channel_id)
            .is_some_and(|w| w.is_open(now, min_samples, threshold_permille))
    }

    // ─── 账号级冷却窗(D5 / ADR-P4;V-RG4 传播单点 = 本区块)────────────────

    /// 该账号窗此刻是否让位(TTL 窗)或已禁用(资金窗)。
    /// `None` account_key 恒 false(NULL = 每凭据独立,现状语义,AC-RG3)。
    pub fn is_account_cooling(&self, channel_id: i64, account_key: AccountKey) -> bool {
        let Some(key) = account_key else {
            return false;
        };
        let now = Instant::now();
        let st = self.state.lock();
        let k = AccountWindowKey::new(channel_id, &key);
        st.blocked.get(&k).is_some_and(|until| {
            // None = 永久窗;Some(epoch) = 到期即恢复候选(自动解除,零人工)
            until.is_none_or(|t| t > now_epoch())
        }) || st.accounts.get(&k).is_some_and(|until| *until > now)
    }

    /// 账号 TTL 冷却(限流类 429:瞬态,到期自愈)。
    /// `secs <= 0` = no-op(与腿窗地板语义同构)。
    pub fn cool_account(&self, channel_id: i64, account_key: AccountKey, secs: i64) {
        let Some(key) = account_key else {
            return;
        };
        if secs <= 0 {
            return;
        }
        let now = Instant::now();
        let mut st = self.state.lock();
        st.accounts.insert(
            AccountWindowKey::new(channel_id, &key),
            now + Duration::from_secs(u64::try_from(secs).unwrap_or(u64::MAX)),
        );
    }

    /// 账号禁用(资金/配额耗尽类 429:重试清不掉 → 人工解除唯一出口)。
    /// fail-closed 合法例外(V-RG6:账号窗是资金语义,不是运维硬拒绝)。
    /// HYDRARGYUM_V1 D5:本方法只写内存缓存;跨重启事实由调用方落
    /// `upstream_account_blocks`(DB 为准)。
    pub fn block_account(&self, channel_id: i64, account_key: AccountKey) {
        let Some(key) = account_key else {
            return;
        };
        let mut st = self.state.lock();
        st.blocked
            .insert(AccountWindowKey::new(channel_id, &key), None);
    }

    /// HYDRARGYUM_V1 D5:带到期时刻的账号禁用窗(epoch 秒;到期自动恢复候选)。
    /// 供 DB 装载路径使用(`blocked_until` 非空的行)。
    pub fn block_account_until(&self, channel_id: i64, account_key: &str, until_epoch: i64) {
        let mut st = self.state.lock();
        st.blocked.insert(
            AccountWindowKey::new(channel_id, account_key),
            Some(until_epoch),
        );
    }

    /// HYDRARGYUM_V1 D5:DB 为准 —— 用库内生效行**整表重灌**内存缓存。
    /// 组合根在启动时与维护闸各调一次:启动装载 ⇒ 重启后禁用窗仍在;
    /// 周期重灌 ⇒ `blocked_until` 到期自动成为恢复候选(库行由同闸标记 resolved)。
    pub fn seed_account_blocks(&self, rows: impl IntoIterator<Item = (i64, String, Option<i64>)>) {
        let mut st = self.state.lock();
        st.blocked.clear();
        for (channel_id, account_key, until) in rows {
            st.blocked
                .insert(AccountWindowKey::new(channel_id, &account_key), until);
        }
    }

    /// HYDRARGYUM_V1 D5:内存缓存快照(管理端列表;`None` = 永久窗)。
    pub fn account_blocks(&self) -> Vec<(i64, String, Option<i64>)> {
        let st = self.state.lock();
        st.blocked
            .iter()
            .map(|(k, until)| (k.channel_id, k.account_key.clone(), *until))
            .collect()
    }

    /// HYDRARGYUM_V1 D5:进程内 TTL 冷却窗快照(瞬态;**不在** DB 里 —— 管理端
    /// 必须如实标注「本实例视图,重启即清」,把不可见变成可见)。
    pub fn account_cooling_windows(&self) -> Vec<(i64, String)> {
        let now = Instant::now();
        let st = self.state.lock();
        st.accounts
            .iter()
            .filter(|(_, until)| **until > now)
            .map(|(k, _)| (k.channel_id, k.account_key.clone()))
            .collect()
    }

    /// 管理端人工解除(AC-RG4;同时清 TTL 窗与禁用窗)。
    /// 返回是否确有窗被清除(幂等;无窗 = false)。
    /// HYDRARGYUM_V1 D5:调用方负责同批把 DB 行标 resolved(事实源同步)。
    pub fn reset_account(&self, channel_id: i64, account_key: &str) -> bool {
        let mut st = self.state.lock();
        let k = AccountWindowKey::new(channel_id, account_key);
        let had_ttl = st.accounts.remove(&k).is_some();
        let had_block = st.blocked.remove(&k).is_some();
        had_ttl || had_block
    }

    /// 人工解除单个凭据相关的全部瞬态熔断腿（仅内存，无持久化）。
    pub fn reset_credential(&self, credential_id: i64) -> bool {
        let mut st = self.state.lock();
        let before = st.legs.len();
        st.legs.retain(|k, _| k.2 != Some(credential_id));
        st.legs.len() != before
    }

    /// 人工解除某渠道相关的全部瞬态熔断腿与错误率窗（仅内存，无持久化）。
    pub fn reset_channel(&self, channel_id: i64) -> bool {
        let mut st = self.state.lock();
        let before = st.legs.len();
        st.legs.retain(|k, _| k.0 != channel_id);
        st.error_rates.remove(&channel_id);
        st.legs.len() != before
    }

    /// 观测计数 (hits, probe_admitted, probe_failed)(D1.6;/metrics 渲染边界)。
    pub fn counters(&self) -> (u64, u64, u64) {
        (
            self.hits.load(Ordering::Relaxed),
            self.probe_admitted.load(Ordering::Relaxed),
            self.probe_failed.load(Ordering::Relaxed),
        )
    }

    /// 运维快照(非 Closed 的腿;宿主渠道健康端点 数据源,
    /// D1.6 观测面)。`until_epoch` = Open 到期时刻(Unix 秒;HalfOpen = 0)。
    pub fn snapshot(&self) -> Vec<LegHealthRow> {
        let now = Instant::now();
        let st = self.state.lock();
        let mut rows: Vec<LegHealthRow> = st
            .legs
            .iter()
            .map(|(k, b)| {
                let until_epoch = match b.state {
                    BreakerState::Open => {
                        let remain = b.open_until.saturating_duration_since(now).as_secs() as i64;
                        now_epoch() + remain
                    }
                    _ => 0,
                };
                LegHealthRow {
                    channel_id: k.0,
                    endpoint_id: k.1,
                    credential_id: k.2,
                    state: b.state,
                    streak: b.streak,
                    until_epoch,
                }
            })
            .collect();
        rows.sort_by(|a, b| {
            a.channel_id
                .cmp(&b.channel_id)
                .then_with(|| a.endpoint_id.cmp(&b.endpoint_id))
                .then_with(|| a.credential_id.cmp(&b.credential_id))
        });
        rows
    }
}

/// 单腿熔断快照行(D1.6;宿主渠道健康端点 出参)。
#[derive(Debug, Clone, serde::Serialize)]
pub struct LegHealthRow {
    pub channel_id: i64,
    pub endpoint_id: Option<i64>,
    pub credential_id: Option<i64>,
    pub state: BreakerState,
    pub streak: u32,
    /// Open 到期 Unix 秒(HalfOpen = 0 = 探测在途;V2:epoch 整数)
    pub until_epoch: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> LegKey {
        LegHealth::key(7, Some(3), Some(5))
    }

    /// V232 层级分派单点:凭据类 → 凭据层;传输/解析/信封类 → 接入点层;
    /// 其余 cool_down 类 → 渠道层(禁双层连坐的机制面钉死)。
    #[test]
    fn demote_key_for_routes_by_failure_class() {
        use FailureClass as F;
        assert_eq!(
            demote_key_for(F::Credential, 7, Some(3), Some(5)),
            (7, None, Some(5)),
            "凭据类只降凭据层"
        );
        assert_eq!(
            demote_key_for(F::Transport, 7, Some(3), Some(5)),
            (7, Some(3), None),
            "传输类只降接入点层"
        );
        assert_eq!(
            demote_key_for(F::Parse, 7, Some(3), Some(5)),
            (7, Some(3), None)
        );
        assert_eq!(
            demote_key_for(F::EnvelopeUnrecognized, 7, Some(3), Some(5)),
            (7, Some(3), None)
        );
        assert_eq!(
            demote_key_for(F::Quota, 7, Some(3), Some(5)),
            (7, None, None),
            "其余 cool_down 类降渠道层"
        );
        assert_eq!(
            demote_key_for(F::Capacity, 7, Some(3), Some(5)),
            (7, None, None)
        );
        assert_eq!(
            demote_key_for(F::ModelUnavailable, 7, Some(3), Some(5)),
            (7, None, None)
        );
    }

    /// 降级→命中;0 = 关闭(回滚位)必须真的不落任何状态。
    #[test]
    fn cadmium_demote_records_and_zero_disables_the_mechanism() {
        let h = LegHealth::default();
        let k = key();
        assert!(!h.is_cooling(k));
        h.demote(k, 60, None);
        assert!(h.is_cooling(k), "降级后必须被跳过");
        let off = LegHealth::default();
        off.demote(k, 0, None);
        assert!(!off.is_cooling(k), "secs=0 即回滚位,不得产生状态");
    }

    /// 三层覆盖键互不污染(V232):凭据层 / 接入点层 / 渠道层独立。
    #[test]
    fn yttrium_layers_are_independent() {
        let h = LegHealth::default();
        h.demote(LegHealth::key(7, None, Some(5)), 60, None); // 凭据层
        h.demote(LegHealth::key(7, Some(3), None), 60, None); // 接入点层
        assert!(h.is_cooling(LegHealth::key(7, None, Some(5))));
        assert!(h.is_cooling(LegHealth::key(7, Some(3), None)));
        assert!(
            !h.is_cooling(LegHealth::key(7, None, Some(6))),
            "别把 Key 不受同 Key 失败牵连"
        );
        assert!(
            !h.is_cooling(LegHealth::key(7, Some(4), None)),
            "健康接入点不受坏主机牵连"
        );
        assert!(
            !h.is_cooling(LegHealth::key(7, None, None)),
            "渠道层未被触碰"
        );
        assert!(!h.is_cooling(LegHealth::key(8, None, None)), "别渠道零污染");
    }

    /// 到期即放行,且放行即转 HalfOpen(第二个读者被挡 = 至多 1 在途探测,V231)。
    #[test]
    fn yttrium_expiry_admits_exactly_one_probe() {
        let h = LegHealth::default();
        let k = key();
        h.demote(k, 600, None);
        assert!(h.is_cooling(k));
        h.state.lock().legs.get_mut(&k).unwrap().open_until =
            Instant::now() - Duration::from_secs(1);
        assert!(!h.is_cooling(k), "到期放行第一个读者 = 探测");
        assert!(h.is_cooling(k), "HalfOpen 在途 ⇒ 其余读者视同 Open");
        assert!(h.is_cooling(k));
        // 探测成功 = 闭合(streak 清零,后续读者照常放行)
        h.record_success(k);
        assert!(!h.is_cooling(k), "探测成功闭合");
        assert!(!h.is_cooling(k));
    }

    /// 探测失败 = 指数退避重开(×2^(streak-1)),封顶 3600s(V231)。
    #[test]
    fn yttrium_probe_failure_backs_off_exponentially() {
        let h = LegHealth::default();
        let k = key();
        // 第一次失败:streak 1 → 地板 60s
        h.demote(k, 60, None);
        let first = h
            .state
            .lock()
            .legs
            .get(&k)
            .unwrap()
            .open_until
            .duration_since(Instant::now())
            .as_secs();
        assert!((58..=60).contains(&first), "首败 = 地板 60s,实测 {first}");
        // 模拟到期探测 → 探测失败(streak 2 → 120s)
        h.state.lock().legs.get_mut(&k).unwrap().open_until =
            Instant::now() - Duration::from_secs(1);
        assert!(!h.is_cooling(k), "到期放行探测");
        h.demote(k, 60, None);
        let second = h
            .state
            .lock()
            .legs
            .get(&k)
            .unwrap()
            .open_until
            .duration_since(Instant::now())
            .as_secs();
        assert!(
            (118..=120).contains(&second),
            "再败 = 60×2 = 120s,实测 {second}"
        );
        // 封顶:连败 20 次 → 60 × 2^19 ≫ 3600 ⇒ 钳 3600
        for _ in 0..20 {
            h.demote(k, 60, None);
        }
        let capped = h
            .state
            .lock()
            .legs
            .get(&k)
            .unwrap()
            .open_until
            .duration_since(Instant::now())
            .as_secs();
        assert!(
            (3590..=3600).contains(&capped),
            "退避封顶 3600s,实测 {capped}"
        );
    }

    /// Retry-After 感知:max(地板, 上游明示),仍受指数退避与封顶约束(V234)。
    #[test]
    fn yttrium_retry_after_extends_floor() {
        let h = LegHealth::default();
        let k = key();
        h.demote(k, 60, Some(300));
        let b = h.state.lock().legs.get(&k).unwrap().clone();
        let secs = b.open_until.duration_since(Instant::now()).as_secs();
        assert!(
            (290..=300).contains(&secs),
            "Retry-After 300 ≥ 地板 60 ⇒ 冷却 ≈ 300s,实测 {secs}"
        );
        // 关闭位优先:leg_cooldown_secs=0 时调用方根本不应调用(回滚位在调用侧断言)
    }

    /// 成功清账:streak 归零后再次失败从地板重新起步(不累计历史)。
    #[test]
    fn yttrium_success_resets_streak() {
        let h = LegHealth::default();
        let k = key();
        h.demote(k, 60, None);
        h.record_success(k);
        h.demote(k, 60, None);
        let b = h.state.lock().legs.get(&k).unwrap().clone();
        assert_eq!(b.streak, 1, "成功后连败从头计");
        assert!(b.open_until > Instant::now());
    }

    /// 快照:只含非 Closed 腿,含层键三维与 streak(Y-11 观测面数据源)。
    #[test]
    fn yttrium_snapshot_lists_non_closed_legs() {
        let h = LegHealth::default();
        assert!(h.snapshot().is_empty());
        h.demote(LegHealth::key(7, None, Some(5)), 60, None);
        h.demote(LegHealth::key(9, Some(2), None), 60, None);
        let rows = h.snapshot();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].channel_id, 7);
        assert_eq!(rows[0].credential_id, Some(5));
        assert_eq!(rows[0].state, BreakerState::Open);
        assert_eq!(rows[0].streak, 1);
        assert_eq!(rows[1].endpoint_id, Some(2));
        assert!(rows[0].until_epoch > 0);
    }

    // ─── PRASEODYMIUM_V1 D5:账号边界窗(AC-RG3 / AC-RG4 判据面)────────────

    /// AC-RG3:同 account_key 两把 Key,一把 429 限流 → 另一把同窗让位;
    /// NULL account_key 行为与现状逐字节等值(独立,零账号窗)。
    #[test]
    fn account_window_shares_across_credentials() {
        let h = LegHealth::default();
        // Key A(账号 "team-1")429 限流 → 账号窗 60s
        h.cool_account(7, Some("team-1".into()), 60);
        // Key B(同账号)让位
        assert!(h.is_account_cooling(7, Some("team-1".into())));
        // 别账号 / 别渠道不受牵连
        assert!(!h.is_account_cooling(7, Some("team-2".into())));
        assert!(!h.is_account_cooling(8, Some("team-1".into())));
        // NULL account_key = 现状语义(恒放行)
        assert!(!h.is_account_cooling(7, None));
        // TTL 到期自愈
        {
            let mut st = h.state.lock();
            let k = AccountWindowKey::new(7, "team-1");
            st.accounts
                .insert(k, Instant::now() - Duration::from_secs(1));
        }
        assert!(
            !h.is_account_cooling(7, Some("team-1".into())),
            "TTL 过期 = 放行"
        );
        // secs<=0 / None = no-op
        h.cool_account(7, Some("team-3".into()), 0);
        assert!(!h.is_account_cooling(7, Some("team-3".into())));
        h.cool_account(7, None, 60);
    }

    /// AC-RG4:资金/配额耗尽类 → 禁用窗(无 TTL),人工解除唯一出口。
    #[test]
    fn account_block_persists_until_manual_reset() {
        let h = LegHealth::default();
        h.block_account(7, Some("broke".into()));
        // TTL 无关:立即让位
        assert!(h.is_account_cooling(7, Some("broke".into())));
        // reset 是唯一出口
        assert!(h.reset_account(7, "broke"), "清除确有窗");
        assert!(!h.is_account_cooling(7, Some("broke".into())));
        // 幂等:无窗 reset = false
        assert!(!h.reset_account(7, "broke"));
        // None = no-op
        h.block_account(7, None);
    }

    /// HYDRARGYUM_V1 D5(第七十次业主令① / 审计 V-006):账号禁用窗 = DB 为准 +
    /// 内存为缓存 —— ① 重灌后窗仍在(重启不失忆);② `blocked_until` 到期即恢复
    /// 候选(不再需要人工);③ 永久窗(`None`)不受墙钟影响。
    #[test]
    fn account_blocks_survive_reseed_and_expire_by_deadline() {
        let h = LegHealth::default();
        let now = now_epoch();
        // ① 库内生效行(永久 + 未到期 TTL + 已到期 TTL)整表重灌
        h.seed_account_blocks(vec![
            (7, "broke".to_string(), None),
            (7, "slow".to_string(), Some(now + 3600)),
            (7, "stale".to_string(), Some(now - 1)),
        ]);
        assert!(
            h.is_account_cooling(7, Some("broke".into())),
            "永久窗重灌后仍在(重启不失忆)"
        );
        assert!(
            h.is_account_cooling(7, Some("slow".into())),
            "未到期 TTL 窗重灌后仍在"
        );
        assert!(
            !h.is_account_cooling(7, Some("stale".into())),
            "已到期 TTL 窗 = 恢复候选(自动解除)"
        );
        // ② 重灌是**整表替换**(DB 为准):库行消失 ⇒ 内存窗随之消失
        h.seed_account_blocks(vec![(7, "broke".to_string(), None)]);
        assert!(!h.is_account_cooling(7, Some("slow".into())));
        // ③ 快照可读回(管理端列表数据源)
        let snap = h.account_blocks();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0], (7, "broke".to_string(), None));
        // ④ 人工解除同时清内存与后续重灌源(调用方负责 DB 侧标 resolved)
        assert!(h.reset_account(7, "broke"));
        assert!(h.account_blocks().is_empty());
    }

    #[test]
    fn caller_cooldown_floor_is_not_discarded() {
        let health = LegHealth::default();
        let before = Instant::now();
        health.demote_with(key(), &ResilienceParams::default(), 7, None);
        let until = health.state.lock().legs[&key()].open_until;
        assert!(until >= before + Duration::from_secs(7));
        assert!(until < before + Duration::from_secs(8));
    }

    /// V-RG2:退避公式吃入参(缺省 params = 旧常量形态逐字节等值;自定义
    /// 倍率生效)。
    #[test]
    fn demote_with_params_matches_legacy_and_honors_custom() {
        let h = LegHealth::default();
        let k = key();
        // 缺省 params = 旧形态:首败 60s
        h.demote_with(k, &ResilienceParams::default(), 60, None);
        let first = h
            .state
            .lock()
            .legs
            .get(&k)
            .unwrap()
            .open_until
            .duration_since(Instant::now())
            .as_secs();
        assert!((58..=60).contains(&first), "缺省 = 地板 60s,实测 {first}");
        // 自定义倍率 ×3:再败 = 60×3 = 180s
        let p3 = ResilienceParams {
            backoff_multiplier_permille: 3000,
            ..ResilienceParams::default()
        };
        h.demote_with(k, &p3, 60, None);
        let second = h
            .state
            .lock()
            .legs
            .get(&k)
            .unwrap()
            .open_until
            .duration_since(Instant::now())
            .as_secs();
        assert!(
            (175..=180).contains(&second),
            "自定义 ×3 = 180s,实测 {second}"
        );
    }
}
