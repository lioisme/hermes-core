//! 进程内限流原语(HARMONY_V1 D9 自网关 crate 下沉:iam 呈现层受组件边界
//! C12 约束不得依赖网关,auth 面 per-IP 节流需复用同一原语;本模块零业务
//! 依赖、零 tokio 依赖 —— 锁全部 parking_lot Mutex(无中毒语义:一次 panic 不会把
//! 限流器永久变成「每次调用都 panic」的机器),临界区内无 await 无阻塞调用)。
//!
//! ## 选型豁免登记(TUNGSTEN_V1 D6 修订;豁免条目 W-10)
//!
//! 本模块定性为**计量窗口**(metering window),非通用限流器:
//! 1. 推理 RPM 限额随**订阅计划按用户异构**(每 key 配额不同),而行业标准件
//!    `governor`/`tower_governor` 的配额是**每实例齐次**(Quota 定死在构造期,
//!    keyed store 只共享一个配额)—— 无法表达「限额即商品」;按限额值分桶
//!    会把 O(用户) 内存换成 O(限额值 × 用户) 且仍然手写;
//! 2. TPM 是**逐用量记账**(persist 边界按真实 usage 记账,FOUNDRY D2)——
//!    GCRA/令牌桶类标准件只有「准入时扣减」模型,与「事后按实际量记账」
//!    结构性不兼容(准入时 completion tokens 未知)。
//!    按 SKILL 五问 Q3/Q5:标准件与需求差得多 ⇒ 保留单实现 + 内存预算 +
//!    全路径测试 + 本登记。复评触发线:多实例部署(→ Redis 分布式计量)。
//!
//! * [`RateLimiter`]:通用内存滑动窗口(RPM/RPD/任意窗长;推理限流与
//!   auth per-IP 门共用);
//!
//! ## 基数上限(选型纪律整改)
//!
//! 两原语都是**真滑动窗**(逐记录时间戳/逐笔用量,非「计数 + 整窗清零」的
//! 固定窗粗保护),算法侧符合选型基线;自研保留的代价是必须自带内存预算 ——
//! 匿名面的 key 来自 `shared::net::resolve_client_ip` 语义:对端受信时 XFF
//! **右→左**取首个非受信跳,该跳值由调用方可控,故「每 60s 换一个伪值」即可让
//! 无上限的 HashMap 长期持有海量活跃键(`sweep` 只清空闲键,不约束活跃键基数)。
//!
//! 因此 [`Caps`] 给出双上限:**键基数** 与 **单键记录数**,溢出行为按键空间语义
//! 二选一([`Caps::anonymous_ip`] = 共享溢出桶,[`Caps::identity`] = 不记账放行):
//!
//! * **匿名面(IP 键)= [`OverflowPolicy::SharedBucket`]**:超出基数后新键并入
//!   单一溢出桶,与桶内其余调用方共享同一窗口额度。攻击者把桶填满 = 自己和
//!   所有未跟踪流量一起被同额度节流(内存硬上限,无逃逸路径)。
//! * **身份面(用户/密钥键)= [`OverflowPolicy::DropTracking`]**:键基数受用户表
//!   约束,达上限意味着部署规模已超出单进程形态;此时把互不相干的真实用户
//!   塞进同一桶去连坐节流是错误归因,故超额部分不记账(该键不限流)并计数告警。
//!
//! 溢出事件计数经 [`RateLimiter::overflow_events`]
//! 暴露,由限流关节的 60s 清扫汇聚为一条日志(见 `api/rates.rs`)。
//!
//! 进程内口径与并发闸一致(单进程部署形态,多实例限制已登记)。

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 键基数上限(身份面:受用户表约束;达上限即部署规模超出单进程形态)。
pub const IDENTITY_MAX_KEYS: usize = 200_000;
/// 键基数上限(匿名面:IP 可被伪造,取硬预算)。
pub const ANON_MAX_KEYS: usize = 50_000;
/// 单键窗口记录数预算:RPM 与 TPM 两侧一律是**合并阈值**(不是生效限额上界)——
/// 记录数越界即把最老若干笔合并成一条(计数求和保真),限额判定零丢失,仅时间戳
/// 分辨率退化。HYDRARGYUM_V1 D3(业主令① / INV-3):旧形态在 RPM 侧把它当「收紧
/// 上界」用 ⇒ 管理员录入 RPM 1_000_000 实际只生效 4096,且无任何可见性 = 隐性限制,
/// 该方向已退役(生效限额永不被实现细节改写)。
pub const MAX_ENTRIES_PER_KEY: usize = 4_096;

/// 键基数溢出策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowPolicy {
    /// 新键并入单一共享桶(与桶内其余调用方共用额度)—— 匿名面。
    SharedBucket,
    /// 新键不记账(该键不受本窗约束)并计数 —— 身份面。
    DropTracking,
}

/// 基数预算(键数 / 单键记录数 / 溢出策略)。
#[derive(Debug, Clone, Copy)]
pub struct Caps {
    pub max_keys: usize,
    pub max_entries_per_key: usize,
    pub overflow: OverflowPolicy,
}

impl Default for Caps {
    fn default() -> Self {
        Self::identity()
    }
}

impl Caps {
    /// 身份键空间(已鉴权用户 / API 密钥):上限内不连坐,超额不记账。
    pub fn identity() -> Self {
        Self {
            max_keys: IDENTITY_MAX_KEYS,
            max_entries_per_key: MAX_ENTRIES_PER_KEY,
            overflow: OverflowPolicy::DropTracking,
        }
    }

    /// 匿名键空间(客户端 IP,可伪造):超额并入共享桶硬节流。
    pub fn anonymous_ip() -> Self {
        Self {
            max_keys: ANON_MAX_KEYS,
            max_entries_per_key: MAX_ENTRIES_PER_KEY,
            overflow: OverflowPolicy::SharedBucket,
        }
    }
}

/// 滑动窗口限流器(RPM / auth per-IP 门等;APOGEE_V1 D6.3-G2:旧 `check`
/// 双窗死半区与 rpd 存储物理退役 —— 全仓零调用者,现消费面单窗 =
/// [`RateLimiter::check_single_window`])。
///
/// 每个 key 独立记录窗口(逐次时间戳);返回 `Some(wait_secs)` 表示被限流,
/// `wait_secs` = 最老记录出窗的建议重试秒数。键基数与单键记录数受 [`Caps`]
/// 硬约束(匿名面见 [`Caps::anonymous_ip`])。
#[derive(Debug, Clone)]
pub struct RateLimiter<K: Hash + Eq + Clone + Send + Sync + 'static> {
    inner: Arc<RpmStore<K>>,
    caps: Caps,
}

/// 复杂度收敛别名:parking_lot Mutex 承载(临界区零 await,无 tokio 锁面)。
/// 窗条目 = (时刻, 该时刻累计请求数)——与 TPM 侧 `Window` 同形,预算越界即合并。
type RpmMap<K> = parking_lot::Mutex<HashMap<K, Vec<(Instant, u32)>>>;

/// 限流桶集合:逐键时间戳窗 + 匿名面共享溢出桶 + 溢出计数。
#[derive(Debug)]
struct RpmStore<K: Hash + Eq + Clone + Send + Sync + 'static> {
    windows: RpmMap<K>,
    /// `OverflowPolicy::SharedBucket` 的落点:所有未跟踪键共用这一窗。
    overflow_bucket: parking_lot::Mutex<Vec<Instant>>,
    last_prune: parking_lot::Mutex<Option<Instant>>,
    overflow: AtomicU64,
}

impl<K: Hash + Eq + Clone + Send + Sync + 'static> RpmStore<K> {
    fn new() -> Self {
        Self {
            windows: parking_lot::Mutex::new(HashMap::new()),
            overflow_bucket: parking_lot::Mutex::new(Vec::new()),
            last_prune: parking_lot::Mutex::new(None),
            overflow: AtomicU64::new(0),
        }
    }

    fn bump_overflow(&self) {
        self.overflow.fetch_add(1, Ordering::Relaxed);
    }

    /// 累计溢出事件数(读后不清零)。
    fn overflow_events(&self) -> u64 {
        self.overflow.load(Ordering::Relaxed)
    }

    /// 满表按键龄收缩(节拍 = 窗长);返回收缩后**是否仍有空位**。
    fn make_room(
        &self,
        map: &mut HashMap<K, Vec<(Instant, u32)>>,
        cutoff: Option<Instant>,
        interval: Duration,
        max_keys: usize,
    ) -> bool {
        let now = Instant::now();
        let due = {
            let mut last = self.last_prune.lock();
            match *last {
                Some(at) if now.duration_since(at) < interval => false,
                _ => {
                    *last = Some(now);
                    true
                }
            }
        };
        if due {
            if let Some(c) = cutoff {
                map.retain(|_, v| v.last().is_some_and(|e| e.0 > c));
            }
        }
        map.len() < max_keys
    }

    /// 共享溢出桶判定:与逐键窗同限额、同窗长。
    fn check_overflow_bucket(
        &self,
        limit: u32,
        window: Duration,
        cutoff: Option<Instant>,
    ) -> Option<u64> {
        let now = Instant::now();
        self.bump_overflow();
        let mut bucket = self.overflow_bucket.lock();
        if let Some(c) = cutoff {
            bucket.retain(|t| *t > c);
        }
        if bucket.len() >= limit as usize {
            let oldest = bucket.first().copied().unwrap_or(now);
            let wait = window
                .saturating_sub(now.saturating_duration_since(oldest))
                .as_secs()
                .max(1);
            Some(wait)
        } else {
            bucket.push(now);
            None
        }
    }
}

impl<K: Hash + Eq + Clone + Send + Sync + 'static> Default for RateLimiter<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Hash + Eq + Clone + Send + Sync + 'static> RateLimiter<K> {
    /// 缺省预算 = 身份面(不连坐);匿名面请用 [`RateLimiter::with_caps`]。
    pub fn new() -> Self {
        Self::with_caps(Caps::identity())
    }

    pub fn with_caps(caps: Caps) -> Self {
        Self {
            inner: Arc::new(RpmStore::new()),
            caps,
        }
    }

    /// 仅按窗口检查(如 auth per-IP 门:60s 窗;登录 IP 限流等自定义窗长)。
    /// `limit = 0` = 不限(原语内零值守卫;调用方可直接传 settings 解析值)。
    pub async fn check_single_window(&self, key: K, limit: u32, window_secs: u64) -> Option<u64> {
        if limit == 0 {
            return None;
        }
        // HYDRARGYUM_V1 D3(令① / INV-3):管理员录入的限额逐字生效,
        // 单键记录数预算只决定「何时合并」,绝不参与生效限额计算。
        let window = Duration::from_secs(window_secs);
        // IRIDIUM_V1 D1.6(IR-A10):窗口可能大于进程 uptime(Instant 自启动计时)
        // ⇒ 无有效 cutoff。旧形 `?` 在此**直接放行且不记账**(fail-open,与注释
        // 「保留全部记录」相反);现行 = cutoff 缺省时跳过裁剪、照常记账 ——
        // 等价「窗口自进程启动起算」,限额语义不因 uptime 短而失效。
        let now = Instant::now();
        let cutoff = now.checked_sub(window);
        let mut map = self.inner.windows.lock();
        match map.get_mut(&key) {
            Some(entries) => {
                if let Some(c) = cutoff {
                    entries.retain(|(t, _)| *t > c);
                }
                let used: u64 = entries.iter().map(|(_, n)| u64::from(*n)).sum();
                if used >= u64::from(limit) {
                    let oldest = entries.first().map(|(t, _)| *t).unwrap_or(now);
                    let wait = window
                        .saturating_sub(now.saturating_duration_since(oldest))
                        .as_secs()
                        .max(1);
                    return Some(wait);
                }
                entries.push((now, 1));
                // 记录数预算 = 合并阈值(求和保真)
                let budget = self.caps.max_entries_per_key.max(2);
                if entries.len() > budget {
                    let surplus = entries.len() - budget + 1;
                    let oldest = entries[0].0;
                    let merged: u32 = entries.drain(0..surplus).map(|(_, n)| n).sum();
                    entries.insert(0, (oldest, merged));
                    // UNTRIBIUM_V1 F2:合并后收缩容量 —— drain 只缩 len 不缩
                    // capacity,高 RPM 键的 Vec 容量棘轮化(4096 槽位永久驻留)。
                    entries.shrink_to_fit();
                }
                None
            }
            None => {
                if map.len() >= self.caps.max_keys
                    && !self
                        .inner
                        .make_room(&mut map, cutoff, window, self.caps.max_keys)
                {
                    drop(map);
                    return match self.caps.overflow {
                        OverflowPolicy::SharedBucket => {
                            self.inner.check_overflow_bucket(limit, window, cutoff)
                        }
                        OverflowPolicy::DropTracking => {
                            self.inner.bump_overflow();
                            None
                        }
                    };
                }
                map.insert(key, vec![(now, 1)]);
                None
            }
        }
    }

    /// 累计溢出事件数(读后不清零;清扫位做差值出日志)。
    pub fn overflow_events(&self) -> u64 {
        self.inner.overflow_events()
    }

    /// 周期性清理过期条目,防止内存泄漏(每 window_secs 周期执行)
    pub async fn sweep(&self, window_secs: u64) {
        let now = Instant::now();
        let Some(cutoff) = now.checked_sub(Duration::from_secs(window_secs)) else {
            return; // 窗口大于开机时长:无过期条目可清
        };
        {
            let mut windows = self.inner.windows.lock();
            windows.retain(|_, v| {
                let keep = v.last().is_some_and(|e| e.0 > cutoff);
                // UNTRIBIUM_V1 F2:清扫位同步收缩容量(合并棘轮的兜底回收;
                // retain 本就逐键访问,增量成本为零)
                if keep {
                    v.shrink_to_fit();
                }
                keep
            });
        }
        let mut bucket = self.inner.overflow_bucket.lock();
        bucket.retain(|t| *t > cutoff);
    }

    /// 键基数(UNTRIBIUM_V1 F2 可观测面;60s 维护 tick 采样,非热路径)。
    pub fn keys_len(&self) -> usize {
        self.inner.windows.lock().len()
    }

    /// 窗内记录总数(含共享溢出桶;采样面)。
    pub fn entries_len(&self) -> usize {
        let map = self.inner.windows.lock();
        let n: usize = map.values().map(|v| v.len()).sum();
        n + self.inner.overflow_bucket.lock().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用小预算(生产值 5 万/20 万,单测不可能填满)。
    fn tiny_ip(max_keys: usize) -> Caps {
        Caps {
            max_keys,
            max_entries_per_key: 4,
            overflow: OverflowPolicy::SharedBucket,
        }
    }

    fn tiny_identity(max_keys: usize) -> Caps {
        Caps {
            max_keys,
            max_entries_per_key: 4,
            overflow: OverflowPolicy::DropTracking,
        }
    }

    #[tokio::test]
    async fn rpm_blocks_and_reports_retry_after() {
        let limiter = RateLimiter::<i64>::new();
        assert!(limiter.check_single_window(1, 2, 60).await.is_none());
        assert!(limiter.check_single_window(1, 2, 60).await.is_none());
        let wait = limiter.check_single_window(1, 2, 60).await;
        assert!(wait.is_some());
        assert!(wait.unwrap() >= 1);
        // 不同 key 互不影响
        assert!(limiter.check_single_window(2, 2, 60).await.is_none());
    }

    #[tokio::test]
    async fn zero_means_unlimited() {
        let limiter = RateLimiter::<i64>::new();
        for _ in 0..100 {
            assert!(limiter.check_single_window(1, 0, 60).await.is_none());
        }
    }

    #[tokio::test]
    async fn single_window_limiting_works_for_ip_keys() {
        let limiter = RateLimiter::<String>::new();
        assert!(limiter
            .check_single_window("1.2.3.4".into(), 3, 600)
            .await
            .is_none());
        assert!(limiter
            .check_single_window("1.2.3.4".into(), 3, 600)
            .await
            .is_none());
        assert!(limiter
            .check_single_window("1.2.3.4".into(), 3, 600)
            .await
            .is_none());
        assert!(limiter
            .check_single_window("1.2.3.4".into(), 3, 600)
            .await
            .is_some());
        // 不同 IP 不受影响
        assert!(limiter
            .check_single_window("5.6.7.8".into(), 3, 600)
            .await
            .is_none());
    }

    /// 基数治理(匿名面):满表后新键并入共享桶 —— 内存有硬上限,且攻击者
    /// 无法靠「一直换 IP」逃逸节流(桶内共享同一额度)。
    #[tokio::test]
    async fn ip_store_is_bounded_and_overflow_bucket_throttles() {
        let limiter = RateLimiter::<String>::with_caps(tiny_ip(3));
        // 三个真实键正常占用槽位
        for i in 0..3 {
            assert!(limiter
                .check_single_window(format!("10.0.0.{i}"), 2, 60)
                .await
                .is_none());
        }
        assert_eq!(limiter.inner.windows.lock().len(), 3);
        // 第 4 个起:不再新增键(基数硬上限),改走共享桶
        assert!(limiter
            .check_single_window("attacker-1".into(), 2, 60)
            .await
            .is_none());
        assert!(limiter
            .check_single_window("attacker-2".into(), 2, 60)
            .await
            .is_none());
        let third = limiter
            .check_single_window("attacker-3".into(), 2, 60)
            .await;
        assert!(third.is_some(), "共享桶达限额后必须拒绝(换 IP 无逃逸路径)");
        assert_eq!(
            limiter.inner.windows.lock().len(),
            3,
            "溢出键绝不得进入主表(基数即上限)"
        );
        assert!(limiter.overflow_events() >= 3);
    }

    /// 基数治理(身份面):满表后新键不记账放行 —— 真实用户不因他人刷量连坐。
    #[tokio::test]
    async fn identity_overflow_admits_without_tracking() {
        let limiter = RateLimiter::<String>::with_caps(tiny_identity(2));
        assert!(limiter
            .check_single_window("u1".into(), 1, 60)
            .await
            .is_none());
        assert!(limiter
            .check_single_window("u2".into(), 1, 60)
            .await
            .is_none());
        // 满表:新键放行且不建键(不连坐),并计数
        for i in 3..8 {
            assert!(
                limiter
                    .check_single_window(format!("u{i}"), 1, 60)
                    .await
                    .is_none(),
                "身份面超额键必须放行(不共享桶)"
            );
        }
        assert_eq!(limiter.inner.windows.lock().len(), 2);
        assert!(limiter.overflow_events() >= 5);
        // 已跟踪键的限额不受溢出影响
        assert!(limiter
            .check_single_window("u1".into(), 1, 60)
            .await
            .is_some());
    }

    /// HYDRARGYUM_V1 D3(令① / INV-3):预算 < 配置限额时**不得裁小生效限额** ——
    /// 前 10 次逐字放行,第 11 次才拒;同时单键记录数仍被预算约束(合并保真)。
    #[tokio::test]
    async fn per_key_budget_merges_without_tightening_the_limit() {
        let limiter = RateLimiter::<String>::with_caps(Caps {
            max_keys: 100,
            max_entries_per_key: 4,
            overflow: OverflowPolicy::SharedBucket,
        });
        // limit=10 > 预算 4:生效限额恒为 10(旧形态会在第 5 次误拒)
        for i in 0..10 {
            assert!(
                limiter
                    .check_single_window("k".into(), 10, 60)
                    .await
                    .is_none(),
                "第 {} 次在录入限额内,必须放行(预算只合并、不收紧)",
                i + 1
            );
        }
        assert!(
            limiter
                .check_single_window("k".into(), 10, 60)
                .await
                .is_some(),
            "第 11 次越过录入限额 10,必须拒"
        );
        let win = limiter
            .inner
            .windows
            .lock()
            .get("k")
            .cloned()
            .unwrap_or_default();
        assert!(win.len() <= 5, "记录数须被预算约束(实际 {})", win.len());
        let sum: u32 = win.iter().map(|(_, n)| *n).sum();
        assert_eq!(sum, 10, "合并必须保真:窗内计数之和 = 已放行请求数");
    }

    #[tokio::test]
    async fn sweep_prunes_idle_keys_and_bucket() {
        let limiter = RateLimiter::<String>::with_caps(tiny_ip(3));
        // 窗长 1s,便于制造过期
        assert!(limiter
            .check_single_window("1.1.1.1".into(), 5, 1)
            .await
            .is_none());
        assert!(limiter
            .check_single_window("2.2.2.2".into(), 5, 1)
            .await
            .is_none());
        tokio::time::sleep(Duration::from_millis(1_100)).await;
        limiter.sweep(1).await;
        assert_eq!(
            limiter.inner.windows.lock().len(),
            0,
            "sweep 必须清空过期键"
        );
    }

    /// UNTRIBIUM_V1 F2:keys_len/entries_len 可观测面 + sweep 全量回收。
    #[tokio::test]
    async fn counters_track_and_sweep_reclaims_all() {
        let limiter = RateLimiter::<i64>::new();
        for i in 0..5 {
            assert!(limiter.check_single_window(i, 10, 60).await.is_none());
        }
        assert_eq!(limiter.keys_len(), 5);
        assert_eq!(limiter.entries_len(), 5);
        // 窗长 0 ⇒ cutoff = now,全部条目出窗
        limiter.sweep(0).await;
        assert_eq!(limiter.keys_len(), 0, "sweep(0) 必须清空全部键");
        assert_eq!(limiter.entries_len(), 0, "sweep(0) 必须清空全部记录");
    }
}
