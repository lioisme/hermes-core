//! `RateGovernor` —— IP/用户限流关节枢纽(APOGEE_V1 D5;UNBIENNIUM P4-⑥ 自 core/routing 迁入
//! shared 限流原语族 —— 限流关节属平台中立技术底座,routing 只留路由决策原语;,业主④「统一限流
//! 关节,管理员可控,禁散点实现」;NEODYMIUM_V1 ADR-ND-1 迁址 D-15)。
//!
//! 四把 `RateLimiter` 实例(auth 面 per-IP / 兑换码 per-user /
//! 支付回调 per-IP / 排行榜匿名面 per-IP;推理面 RPM/TPM 已随业主令⑨ 物理删除)
//! 的**实例持有、清扫与窗口判定唯一聚合点**:
//! * 实例单源:组合根(AppState)一次构造,iam 经投影共享同一桶集;
//! * 清扫单源:[`RateGovernor::sweep_all`](P0 内存泄漏修复的汇聚位);
//! * 窗口判定单源:[`RateGovernor::rpm_window_wait`] —— 判定在核心;
//!   429 信封构造(文案渲染 + Retry-After 头)属呈现面,留组合根
//!   (auth/models/redeem 三处历史上不吃文案键的散点收口在 AP9 单点)。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tracing::warn;

use crate::ratelimit::{Caps, RateLimiter};

/// 限流关节枢纽(状态字段唯一聚合;调用方不再直接持有单实例。
/// 全实例内部 `Arc` 语义,Clone 廉价 —— AppState/iam 投影共享同一桶集)。
#[derive(Clone)]
pub struct RateGovernor {
    /// auth 面 per-IP 节流(login/register/password/oauth;settings
    /// `auth_rate_limit_rpm`,admin 不豁免)
    pub auth: RateLimiter<String>,
    /// 键基数溢出计数快照(清扫位做差值出一条日志,不在请求路径刷屏)
    overflow_seen: Arc<AtomicU64>,
}

impl RateGovernor {
    pub fn new() -> Self {
        Self {
            // 匿名面(键 = 客户端 IP,XFF 右→左首非受信 = 调用方可控):
            // 超额并入共享桶硬节流 —— 内存有硬上限且无逃逸路径
            auth: RateLimiter::with_caps(Caps::anonymous_ip()),
            overflow_seen: Arc::new(AtomicU64::new(0)),
        }
    }

    /// 全实例周期清扫(60s 维护 tick 单点调用;修 AP8 守护的泄漏汇聚位)。
    pub async fn sweep_all(&self) {
        self.auth.sweep(60).await;
        // 基数溢出观测:达到 max_keys 即告警(容量规划信号,非请求路径日志)
        let total = self.auth.overflow_events();
        let seen = self.overflow_seen.swap(total, Ordering::Relaxed);
        if total > seen {
            warn!(
                overflow_events = total - seen,
                total,
                "rate-limit key cardinality hit its cap (anon keys lump into a shared \
                 bucket; identity keys are admitted untracked)"
            );
        }
    }

    /// RPM 窗口判定单源:超限 → `Some(建议重试秒数)`;放行 → `None`。
    /// `limit_rpm <= 0` = 不限(调用方门禁;此处零窗口写入零开销)。
    /// 429 信封构造(文案 + `X-RateLimit-*` 头)在组合根呈现面 ——
    /// 本函数只回答「等多久」这一个事实(判定在核心,STACK_V1 S5.2 口径不变)。
    pub async fn rpm_window_wait(
        &self,
        limiter: &RateLimiter<String>,
        id: String,
        limit_rpm: i64,
    ) -> Option<u64> {
        Self::rpm_window_wait_ref(limiter, id, limit_rpm).await
    }

    /// 同 [`Self::rpm_window_wait`](自由函数形态:呈现面 429 构造单点只需
    /// 判定本身,无需持枢纽引用 —— 窗口判定不吃枢纽状态)。
    pub async fn rpm_window_wait_ref(
        limiter: &RateLimiter<String>,
        id: String,
        limit_rpm: i64,
    ) -> Option<u64> {
        if limit_rpm <= 0 {
            return None;
        }
        limiter
            .check_single_window(id, limit_rpm.min(i64::from(u32::MAX)) as u32, 60)
            .await
    }
}

impl Default for RateGovernor {
    fn default() -> Self {
        Self::new()
    }
}
