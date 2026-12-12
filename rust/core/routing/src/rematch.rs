//! 重匹配策略单源(MOSCOVIUM_V1 D3;2026-12-12 业主令②改判)。
//!
//! 业主令②:「基于 HTTP 状态码确定上游、网关和用户的责任……如果是用户的责任
//! 如上下文、推理强度等参数是不支持的就不应当继续撮合」。
//!
//! 判定**在核心**(编排环调用点禁内联第二实现,令⑫单一实现纪律):
//!
//! * 已分类腿(`FailureClass` 命中)⇒ `advance()` 唯一裁决；只有
//!   [`FailureClass::responsibility`](hermes_core_drivers::fault::FailureClass::responsibility)
//!   = `Upstream` 才换下一条候选。用户责任(上下文/参数/内容策略)与网关责任
//!   (驱动构建失败/不支持)换腿不会变好，必须终止。
//! * 未分类腿 ⇒ 保守不重匹配。旧「上游有应答(带上游码)⇒ 非 200 一律重匹配」
//!   白名单已随本令退役：状态码本身不再能证明责任在上游。
//!
//! 硬例外(不入参,编排环结构性保证,列此备查):客户端断连不重匹配(响应
//! 契约已灭);流式响应已建立不重匹配(`wrap_stream` 接管);候选耗尽不重匹配
//! (循环自然终止);重匹配受宿主尝试上限设置与同腿重试预算约束。

use hermes_core_drivers::fault::FailureClass;

/// 重匹配裁决(编排环 `should_advance` 唯一消费点)。
///
/// `classified` = 本次失败的语义类别；`None` = 分类器未命中 ⇒ 不重匹配。
pub fn rematch_after(classified: Option<FailureClass>) -> bool {
    classified.is_some_and(FailureClass::advance)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core_drivers::fault::FailureClass;

    #[test]
    fn upstream_responsibility_rematches() {
        for class in [
            FailureClass::Credential,
            FailureClass::Quota,
            FailureClass::Billing,
            FailureClass::Capacity,
            FailureClass::ModelUnavailable,
            FailureClass::UpstreamServerError,
            FailureClass::Transport,
            FailureClass::Parse,
            FailureClass::EnvelopeUnrecognized,
            FailureClass::UpstreamRejected,
        ] {
            assert!(rematch_after(Some(class)), "{class:?}");
        }
    }

    #[test]
    fn user_and_gateway_responsibility_terminate() {
        for class in [
            FailureClass::InvalidPayload,
            FailureClass::UnsupportedParam,
            FailureClass::BuildRequest,
            FailureClass::Unsupported,
        ] {
            assert!(!rematch_after(Some(class)), "{class:?}");
        }
    }

    #[test]
    fn unclassified_stays_conservative() {
        assert!(!rematch_after(None));
    }
}
