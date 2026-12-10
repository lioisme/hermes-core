/// 统一错误封套(OpenAI 四字段)单点构造(CURIUM CU-21):`GatewayError`(平台)
/// 与 `IamError::coded`(身份域)共用同一构造,字段序 = message/type/param/code
/// (serde_json preserve_order 保证 wire 序)。两域各自的附加成员
/// (如平台 `pricingUrl`、上游透传原文)由调用方在返回的 `error` 对象上追加,
/// 本函数不感知域;`/v1/*` 方言面与 `/admin`/`/auth` 域面封套同构 =
/// 单一 builder 的硬约束(改此处即全站生效,parity 由 contract tests 钉)。
///
/// (UNHEXQUADIUM_V1 TH-WP-06:自 primitives/message_template 迁入;同模块的
/// `render_message_template` 是零 AI 语义的通用占位渲染,留 primitives。)
pub fn openai_error_envelope(
    message: &str,
    err_type: &str,
    param: Option<&str>,
    code: Option<&str>,
) -> serde_json::Value {
    serde_json::json!({
        "error": {
            "message": message,
            "type": err_type,
            "param": param,
            "code": code,
        }
    })
}
