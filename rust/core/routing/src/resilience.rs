//! 弹性参数与重试预算(ADR-P2 / ADR-P5;PRASEODYMIUM_V1 D3/D4)。
//!
//! 病灶(G-2):退避倍率 2、封顶 3600s、半开探测数 1、连败触发线 1 全部是
//! [`crate::health`] 内常量;管理员只有两枚全局标量可调,改任何一项 = 改代码
//! 重编。本模块把这些参数升格为**值对象**:
//! * [`ResilienceParams`]:弹性层参数面(判定在核心、查数经组合根 —— 与
//!   `leg_cooldown_secs` 地板同范式,快照随请求传入,核心零 I/O);
//! * [`RetryBudget`]:请求级三层预算栈(路由层尝试数 / 渠道层尝试数 /
//!   同腿瞬态重试数 / 总耗时硬上限);`total_time = 0` 不限(现状等值)。
//!
//! **换腿 0 等待(V-RG7)**:advance 路径不 sleep;Retry-After 尾等是编排环的
//! 单点决策(候选耗尽 + 瞬态类 + 时间预算允许才等),本模块只出判据
//! ([`RetryBudget::can_tail_wait`])。
//!
//! 缺省值 = 现状逐字节等值(multiplier 2000‰ = ×2.0 / cap 3600 / threshold 1 /
//! probes 1 / same_leg 0 / total_time 0)—— 绞杀者缺省参数下零行为漂移。

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// 渠道级错误率滑动窗(PLATINUM_V2 D7 / ADR-PT-08)。
///
/// 与三态熔断器正交:熔断器记忆**连续失败**(单腿级),本窗记忆**窗口内失败
/// 占比**(渠道级,防慢速劣化)。判据 = 窗口样本数 ≥ `min_samples` 且
/// `failures × 1000 ≥ samples × threshold_permille`;样本滑出窗口即恢复。
///
/// 纯结构 + 注入时钟(测试可用 `Instant + Duration` 推进,不 sleep)。
#[derive(Debug, Clone)]
pub struct ErrorRateWindow {
    window: Duration,
    samples: VecDeque<(Instant, bool)>,
}

impl ErrorRateWindow {
    pub fn new(window_secs: i64) -> Self {
        Self {
            window: Duration::from_secs(window_secs.max(0) as u64),
            samples: VecDeque::new(),
        }
    }

    fn prune(&mut self, now: Instant) {
        let cutoff = now.checked_sub(self.window).unwrap_or(now);
        while self.samples.front().is_some_and(|(at, _)| *at < cutoff) {
            self.samples.pop_front();
        }
    }

    /// 记一次出站结果(`success=false` = 失败)。同一时刻重复记录合法。
    pub fn record(&mut self, now: Instant, success: bool) {
        self.prune(now);
        self.samples.push_back((now, success));
    }

    /// 当前窗口是否应判 Open(会先剪枝;只读判定不改变语义状态)。
    pub fn is_open(&mut self, now: Instant, min_samples: i64, threshold_permille: i64) -> bool {
        self.prune(now);
        let samples = self.samples.len() as i64;
        if samples < min_samples.max(1) {
            return false;
        }
        let failures = self.samples.iter().filter(|(_, ok)| !*ok).count() as i64;
        failures * 1000 >= samples * threshold_permille.max(0)
    }

    /// 窗口内样本数(观测/测试)。
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }
}

/// 冷却增长形态(业主令⑤:首次 N、第二次 2N、第三次 3N……直至熔断)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackoffGrowth {
    /// N、2N、3N……(业主明示默认)。
    #[default]
    Linear,
    /// N、2N、4N……(旧 V231 指数形态,保留为可配置回退)。
    Exponential,
}

impl BackoffGrowth {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Exponential => "exponential",
        }
    }

    /// 未知/空串 = 线性(业主令⑤默认);显式 `exponential` 才走指数。
    pub fn from_setting(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("exponential") {
            Self::Exponential
        } else {
            Self::Linear
        }
    }
}

/// 一次健康决策(纯函数;宿主负责落库/进程内状态)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthAction {
    /// 未到容忍线:只记失败,不冷却。
    None,
    /// 进入/继续冷却;`count` = 本次是连续第几次冷却。
    Cool { secs: u64, count: i64 },
    /// 连续冷却达到上限:熔断停用,等待人工重新启用。
    Disable,
}

/// 弹性层参数面(ADR-P2;settings 键组快照,核心零 DB 依赖)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResilienceParams {
    /// 冷却地板(秒;0 = 关闭 = 回滚位,现 `leg_cooldown_secs` 同语义)。
    pub cooldown_floor_secs: i64,
    /// 退避倍率(千分;2000 = ×2.0;域 1000..=10000)。
    pub backoff_multiplier_permille: i64,
    /// 退避封顶(秒;域 60..=86400)。
    pub backoff_cap_secs: i64,
    /// 冷却增长形态(默认线性)。
    pub growth: BackoffGrowth,
    /// 连续冷却达到该次数即熔断停用(默认 5;域 1..=20)。
    pub max_cooldowns: i64,
    /// 进入冷却的连续失败数(1 = 现状:首败即冷;>1 = 容忍窗)。
    pub failure_threshold: i64,
    /// 半开在途探测数(1 = 现状;>1 允许并发探测)。
    pub half_open_probes: i64,
    /// 错误率滑动窗时长(秒;0 = 关闭 = 回滚位,PLATINUM_V2 D7 / AC-10)。
    pub error_rate_window_secs: i64,
    /// 错误率窗最少样本数(不足不判 Open,避免小样本误杀)。
    pub error_rate_min_samples: i64,
    /// 错误率触发线(千分比;650 = 65%)。
    pub error_rate_threshold_permille: i64,
}

impl Default for ResilienceParams {
    fn default() -> Self {
        Self {
            cooldown_floor_secs: 60,
            backoff_multiplier_permille: 2000,
            backoff_cap_secs: 3600,
            growth: BackoffGrowth::Linear,
            max_cooldowns: 5,
            failure_threshold: 1,
            half_open_probes: 1,
            error_rate_window_secs: 60,
            error_rate_min_samples: 20,
            error_rate_threshold_permille: 650,
        }
    }
}

impl ResilienceParams {
    /// 退避时长(ADR-P5/V231 公式的参数化形态):
    /// `max(地板, Retry-After) × multiplier^(streak - threshold)`,封顶 cap。
    ///
    /// 等值锚:`multiplier = 2000`、`threshold = 1` 时
    /// = `max(地板, RA) × 2^(streak-1)`(V231 现状公式逐字节同值)。
    /// `failure_threshold > 1` = 容忍窗:前 threshold-1 次失败不冷却(编排环
    /// 消费 `should_cool_down`),冷却起步时 streak 已 ≥ threshold ⇒ 指数零起点。
    pub fn backoff_secs(&self, streak: i64, retry_after_secs: Option<u64>) -> u64 {
        let floor = self.cooldown_floor_secs.max(0) as u64;
        let base = floor.max(retry_after_secs.unwrap_or(0));
        let exponent = (streak - self.failure_threshold.max(1)).max(0) as u32;
        // 千分倍率的整数幂:base × (permille/1000)^n,逐次乘 + 舍入远离零由
        // saturating 承担(超域即封顶,无精度损失敏感点 —— 秒级粒度)。
        let mut secs: u64 = base;
        let mult = self.backoff_multiplier_permille.max(1000) as u64;
        for _ in 0..exponent.min(16) {
            secs = match secs.checked_mul(mult) {
                Some(v) => v / 1000,
                None => return self.backoff_cap_secs.max(0) as u64,
            };
        }
        secs.min(self.backoff_cap_secs.max(0) as u64)
    }

    /// 该次失败(第 `streak_in_flight` 次 = 含本次)是否触发冷却。
    /// 现状等值:threshold = 1 ⇒ 恒真(与旧 `FailureClass::cool_down` 判据
    /// 叠加后的行为一致 —— 类别先行,次数只做容忍窗放宽)。
    pub fn should_cool_down(&self, streak_in_flight: i64) -> bool {
        streak_in_flight >= self.failure_threshold.max(1)
    }

    /// 连续第 `count` 次冷却的时长(业主令⑤):
    /// * Linear: `max(N, Retry-After) × count` → N、2N、3N……
    /// * Exponential: `max(N, Retry-After) × multiplier^(count-1)`(旧形态)。
    ///   封顶 `backoff_cap_secs`;`count` 从 1 起。
    pub fn cooldown_secs(&self, count: i64, retry_after_secs: Option<u64>) -> u64 {
        let floor = self.cooldown_floor_secs.max(0) as u64;
        let base = floor.max(retry_after_secs.unwrap_or(0));
        if base == 0 {
            return 0;
        }
        let count = count.max(1) as u64;
        let secs = match self.growth {
            BackoffGrowth::Linear => base.saturating_mul(count),
            BackoffGrowth::Exponential => {
                let mult = self.backoff_multiplier_permille.max(1000) as u64;
                let mut secs = base;
                for _ in 0..(count - 1).min(16) {
                    secs = match secs.checked_mul(mult) {
                        Some(v) => v / 1000,
                        None => return self.backoff_cap_secs.max(0) as u64,
                    };
                }
                secs
            }
        };
        secs.min(self.backoff_cap_secs.max(0) as u64)
    }

    /// 一次失败的完整健康动作(纯函数;宿主只负责落库/内存状态)。
    ///
    /// * `failure_streak` = 含本次的连续失败数;
    /// * `cooldown_count` = 此前已连续冷却次数;
    /// * `cooldown_floor_secs <= 0` = 机制关闭,恒 `None`(回滚位)。
    pub fn health_action(
        &self,
        failure_streak: i64,
        cooldown_count: i64,
        retry_after_secs: Option<u64>,
    ) -> HealthAction {
        if self.cooldown_floor_secs <= 0 {
            return HealthAction::None;
        }
        if failure_streak < self.failure_threshold.max(1) {
            return HealthAction::None;
        }
        let count = cooldown_count.max(0) + 1;
        if count >= self.max_cooldowns.max(1) {
            return HealthAction::Disable;
        }
        HealthAction::Cool {
            secs: self.cooldown_secs(count, retry_after_secs),
            count,
        }
    }
}

/// 请求级三层重试预算(ADR-P5;纯计数,零时钟依赖 — 时间由调用方注入)。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RetryBudget {
    /// 路由层预算:本请求最多跨多少个路由候选(0 = 不限,现状等值)。
    pub route_layer_max: i64,
    /// 渠道层预算:单渠道最多多少次出站尝试(0 = 不限;与
    /// 宿主尝试上限设置 叠加取小,该 cap 仍是序列截断闸)。
    pub channel_layer_max: i64,
    /// 同腿瞬态重试上限(0 = 关,现状等值;同类实现的第三动作)。
    pub same_leg_max: i64,
    /// 请求级总耗时预算(毫秒;0 = 不限,现状等值)。
    pub total_time_budget_ms: i64,
}

impl RetryBudget {
    /// 全零预算 = 现状行为(绞杀者缺省;唯一仍生效的闸 = 既有
    /// 宿主尝试上限设置,预算栈缺省不增设)。
    pub fn legacy() -> Self {
        Self::default()
    }

    /// 路由层是否还有候选预算(0 = 不限)。
    pub fn route_allowed(&self, consumed: i64) -> bool {
        self.route_layer_max <= 0 || consumed < self.route_layer_max
    }

    /// 渠道层是否还有尝试预算(0 = 不限)。
    pub fn channel_allowed(&self, consumed: i64) -> bool {
        self.channel_layer_max <= 0 || consumed < self.channel_layer_max
    }

    /// 同腿瞬态重试是否还允许(0 = 关)。
    pub fn same_leg_allowed(&self, consumed: i64) -> bool {
        self.same_leg_max > 0 && consumed < self.same_leg_max
    }

    /// 时间预算是否仍允许继续(0 = 不限;`elapsed_ms` = 本请求已耗时)。
    pub fn time_allowed(&self, elapsed_ms: i64) -> bool {
        self.total_time_budget_ms <= 0 || elapsed_ms < self.total_time_budget_ms
    }

    /// Retry-After 尾等判据(ADR-P5 单点):候选已耗尽 + 时间预算允许 + 等待
    /// 不超封顶(60s,z.md §4.5)。等待时长 = min(RA, 60s, 剩余预算);
    /// None = 不等(立即返回最后错误)。
    pub fn tail_wait(&self, elapsed_ms: i64, retry_after_secs: u64) -> Option<std::time::Duration> {
        if self.total_time_budget_ms <= 0 {
            return Some(std::time::Duration::from_secs(retry_after_secs.min(60)));
        }
        let remaining_ms = self.total_time_budget_ms - elapsed_ms;
        if remaining_ms <= 0 {
            return None;
        }
        let wait_ms = (retry_after_secs.min(60) as i64 * 1000).min(remaining_ms);
        (wait_ms > 0).then(|| std::time::Duration::from_millis(wait_ms as u64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 等值锚:缺省参数下 backoff_secs 与 V231 现状公式逐字节同值
    /// (max(60, RA) × 2^(streak-1) 封顶 3600)。
    #[test]
    fn default_params_match_legacy_backoff() {
        let p = ResilienceParams::default();
        assert_eq!(p.backoff_secs(1, None), 60);
        assert_eq!(p.backoff_secs(2, None), 120);
        assert_eq!(p.backoff_secs(3, None), 240);
        assert_eq!(p.backoff_secs(1, Some(300)), 300);
        assert_eq!(p.backoff_secs(2, Some(300)), 600);
        // 封顶:60 × 2^19 ≫ 3600 ⇒ 钳 3600
        assert_eq!(p.backoff_secs(20, None), 3600);
    }

    /// 自定义倍率:×3.0(3000‰)在 streak 2 时 = 地板 × 3(AC-RG2 形态)。
    #[test]
    fn custom_multiplier_and_floor() {
        let p = ResilienceParams {
            cooldown_floor_secs: 10,
            backoff_multiplier_permille: 3000,
            ..ResilienceParams::default()
        };
        assert_eq!(p.backoff_secs(1, None), 10);
        assert_eq!(p.backoff_secs(2, None), 30, "10 × 3.0");
        assert_eq!(p.backoff_secs(3, None), 90, "10 × 9.0");
    }

    /// 业主令⑤:线性增长 = N、2N、3N……
    #[test]
    fn linear_growth_is_n_2n_3n() {
        let p = ResilienceParams::default();
        assert_eq!(p.cooldown_secs(1, None), 60);
        assert_eq!(p.cooldown_secs(2, None), 120);
        assert_eq!(p.cooldown_secs(3, None), 180);
        assert_eq!(p.cooldown_secs(4, None), 240);
        // Retry-After 参与基数:max(N, RA) × count
        assert_eq!(p.cooldown_secs(2, Some(300)), 600);
        // 封顶
        assert_eq!(p.cooldown_secs(100, None), 3600);
    }

    /// 指数形态保留为可配置回退:N、2N、4N……
    #[test]
    fn exponential_growth_option_preserved() {
        let p = ResilienceParams {
            growth: BackoffGrowth::Exponential,
            ..ResilienceParams::default()
        };
        assert_eq!(p.cooldown_secs(1, None), 60);
        assert_eq!(p.cooldown_secs(2, None), 120);
        assert_eq!(p.cooldown_secs(3, None), 240);
        assert_eq!(p.cooldown_secs(20, None), 3600);
    }

    /// 连续冷却达到上限 → 熔断;前几次按 N/2N/3N 冷却。
    #[test]
    fn repeated_cooling_escalates_to_breaker() {
        let p = ResilienceParams::default();
        assert_eq!(
            p.health_action(1, 0, None),
            HealthAction::Cool { secs: 60, count: 1 }
        );
        assert_eq!(
            p.health_action(1, 1, None),
            HealthAction::Cool {
                secs: 120,
                count: 2
            }
        );
        assert_eq!(
            p.health_action(1, 3, None),
            HealthAction::Cool {
                secs: 240,
                count: 4
            }
        );
        assert_eq!(
            p.health_action(1, 4, None),
            HealthAction::Disable,
            "第 5 次连续冷却 = 熔断"
        );
    }

    /// threshold > 1 = 前几次只记失败;0 地板 = 机制关闭。
    #[test]
    fn health_action_respects_threshold_and_off_switch() {
        let p = ResilienceParams {
            failure_threshold: 3,
            ..ResilienceParams::default()
        };
        assert_eq!(p.health_action(1, 0, None), HealthAction::None);
        assert_eq!(p.health_action(2, 0, None), HealthAction::None);
        assert!(matches!(
            p.health_action(3, 0, None),
            HealthAction::Cool { count: 1, .. }
        ));
        let off = ResilienceParams {
            cooldown_floor_secs: 0,
            ..ResilienceParams::default()
        };
        assert_eq!(off.health_action(9, 9, None), HealthAction::None);
    }

    /// 容忍窗:threshold = 3 时前两败不冷却(编排环消费 should_cool_down),
    /// 第三败冷却起步且指数零起点(= 地板,非地板 × 4)。
    #[test]
    fn failure_threshold_gives_tolerance_window() {
        let p = ResilienceParams {
            failure_threshold: 3,
            ..ResilienceParams::default()
        };
        assert!(!p.should_cool_down(1));
        assert!(!p.should_cool_down(2));
        assert!(p.should_cool_down(3));
        assert_eq!(p.backoff_secs(3, None), 60, "容忍窗内指数零起点");
        assert_eq!(p.backoff_secs(4, None), 120);
    }

    /// 预算栈全零 = 现状(绞杀者缺省):所有 allowed 恒真、tail_wait 不等。
    #[test]
    fn legacy_budget_is_all_unlimited() {
        let b = RetryBudget::legacy();
        assert!(b.route_allowed(1000));
        assert!(b.channel_allowed(1000));
        assert!(!b.same_leg_allowed(0), "same_leg 0 = 关");
        assert!(b.time_allowed(i64::MAX));
        assert_eq!(
            b.tail_wait(0, 30),
            Some(std::time::Duration::from_secs(30)),
            "RA < 封顶 = 原值"
        );
        assert_eq!(
            b.tail_wait(0, 120),
            Some(std::time::Duration::from_secs(60)),
            "尾等封顶 60s"
        );
    }

    /// 时间预算:耗尽后 tail_wait = None;部分剩余 = min(RA, 60s, 剩余)。
    #[test]
    fn time_budget_caps_tail_wait() {
        let b = RetryBudget {
            total_time_budget_ms: 5000,
            ..RetryBudget::default()
        };
        assert_eq!(
            b.tail_wait(4000, 300),
            Some(std::time::Duration::from_millis(1000))
        );
        assert_eq!(b.tail_wait(5000, 300), None, "预算耗尽 = 不等");
        assert!(!b.time_allowed(6000));
    }

    /// 分层计数闸。
    #[test]
    fn layered_budgets_count_consumption() {
        let b = RetryBudget {
            route_layer_max: 2,
            channel_layer_max: 3,
            same_leg_max: 1,
            ..RetryBudget::default()
        };
        assert!(b.route_allowed(1));
        assert!(!b.route_allowed(2));
        assert!(b.channel_allowed(2));
        assert!(!b.channel_allowed(3));
        assert!(b.same_leg_allowed(0));
        assert!(!b.same_leg_allowed(1));
    }

    /// AC-10:60s 窗内 20 请求 13 失败 ⇒ Open;窗口滑出后恢复。
    #[test]
    fn error_rate_window_opens_at_threshold_and_recovers() {
        let mut w = ErrorRateWindow::new(60);
        let t0 = Instant::now();
        for i in 0..20 {
            w.record(t0 + Duration::from_millis(i * 100), i >= 13);
        }
        assert!(
            w.is_open(t0 + Duration::from_secs(3), 20, 650),
            "13/20 = 65% ⇒ Open"
        );

        // 12/20 = 60% < 65% ⇒ 不触发
        let mut below = ErrorRateWindow::new(60);
        for i in 0..20 {
            below.record(t0 + Duration::from_millis(i * 100), i >= 12);
        }
        assert!(!below.is_open(t0 + Duration::from_secs(3), 20, 650));

        // 滑出 60s(留 1s 余量)⇒ 窗清空 ⇒ 恢复
        assert!(
            !w.is_open(t0 + Duration::from_secs(62), 20, 650),
            "窗口滑出后必须恢复"
        );
        assert!(w.is_empty());
    }

    /// 小样本不判 Open(防 1/1 秒开秒关)。
    #[test]
    fn error_rate_window_respects_min_samples() {
        let mut w = ErrorRateWindow::new(60);
        let t0 = Instant::now();
        w.record(t0, false);
        w.record(t0 + Duration::from_millis(1), false);
        assert!(!w.is_open(t0 + Duration::from_millis(2), 20, 650));
    }
}
