//! 重匹配策略单源(MOSCOVIUM_V1 D3;WO-114 令③)。
//!
//! 业主令③(2026-11-07):「消费模型是,只要是没有 200,都应当有重新匹配的
//! 机会」—— 判定**在核心**(编排环调用点禁内联第二实现,令⑫单一实现纪律):
//!
//! * 已分类腿(`FailureClass` 命中)⇒ 沿用既有类别裁决(`advance()`,含
//!   Credential/Quota/Capacity/Transport/Parse/…;类别语义由驱动契约册承载,
//!   本策略不改写)。
//! * 未分类腿(分类器 `Unknown`/缺类)⇒ 旧状态码白名单(5xx/429/408)退役:
//!   **上游有应答(带上游码)⇒ 非 200 一律给重匹配机会**(换下一候选;
//!   4xx 透传面按令③退役,终端错误 = 候选耗尽后的最后一个上游错误)。
//! * 无上游应答(平台自产/传输无码;候选循环内正常不发生)⇒ 保守不重匹配。
//!
//! 硬例外(不入参,编排环结构性保证,列此备查):客户端断连不重匹配(响应
//! 契约已灭);流式响应已建立不重匹配(`wrap_stream` 接管);候选耗尽不重匹配
//! (循环自然终止);重匹配受 宿主尝试上限设置 与同腿重试预算约束。

/// 重匹配裁决(编排环 `should_advance` 唯一消费点)。
///
/// * `classified`:已分类腿的既有裁决(`None` = 分类器未命中)。
/// * `upstream_status`:上游应答码(编排环错误载体的上游码投影;
///   `None` = 无上游应答)。
pub fn rematch_after(classified: Option<bool>, upstream_status: Option<i64>) -> bool {
    match classified {
        Some(advance) => advance,
        None => upstream_status
            .and_then(|status| u16::try_from(status).ok())
            .and_then(hermes_core_drivers::fault::http_status_policy)
            .is_some_and(|policy| policy.rematch_failed_attempt),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classified_legs_keep_existing_verdict() {
        assert!(rematch_after(Some(true), None));
        assert!(!rematch_after(Some(false), Some(503)));
        // 分类裁决优先于上游码(类别语义不改写)
        assert!(!rematch_after(Some(false), Some(500)));
    }

    #[test]
    fn unclassified_upstream_answer_remarch_on_any_non_200() {
        // 令③矩阵:4xx/429/5xx 全量重匹配;200 维持不重匹配
        for s in [400, 401, 403, 404, 408, 422, 429, 500, 502, 503, 504] {
            assert!(rematch_after(None, Some(s)), "status {s} must rematch");
        }
        for s in 100..=599 {
            assert_eq!(rematch_after(None, Some(s)), s >= 300, "status {s}");
        }
        for s in [-1, 0, 99, 600, 70000] {
            assert!(!rematch_after(None, Some(s)));
        }
    }

    #[test]
    fn no_upstream_answer_stays_conservative() {
        assert!(!rematch_after(None, None));
    }
}
