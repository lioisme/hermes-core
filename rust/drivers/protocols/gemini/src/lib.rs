//! Google Gemini API 协议脚手架(SELENIUM_V1 D8,业主令⑦「四项主流协议」补齐)。
//!
//! 本 crate 是**协议方言适配层**,与 `openai-responses` / `anthropic-messages`
//! 同族同规:纯 wire ⇄ canonical 翻译,零计费 / 零日志 / 零权限 / 零厂商名
//! (宪法 C9/C10/FND-5 一律适用;脚手架自身不注册为厂商,见 AGENTS「驱动体系」)。
//!
//! 覆盖两面:
//! * **入口面**(`ingress`):客户端按 Gemini REST 方言调网关 ——
//!   `POST /v1beta/models/{model}:generateContent`(`:streamGenerateContent` +
//!   `?alt=sse` = 流式)。解码进 canonical,响应/流按 Gemini 信封回,
//!   鉴权/限流/计费/落账与另三条腿**完全同链**(V1/V117/V141 无例外腿)。
//! * **出口面**:`build_gemini_body` / `parse_gemini_response` 把 canonical
//!   请求翻成 Gemini wire 发往原生上游,再把上游应答翻回 canonical。
//!   **如实登记**:现网零厂商声明 `gemini` 出口(三厂商对该位给显式 `Unsupported`),
//!   故这两枚函数**当前生产路径无消费方**,只有单测在用 —— 它们是方言的双向契约
//!   (业主令⑧「完整」),等 Google 原生厂商 crate 落地即接,不为凑链路伪造厂商声明,
//!   也不为省代码把已验证的转换拆掉。
//!
//! 方言映射依据 Gemini `generateContent` 官方 REST 形状(P1 · 厂商公开契约):
//! `contents[].role ∈ {user, model}`(`model` = 助手位)、`parts[].text`、
//! `systemInstruction`、`generationConfig{temperature, topP, maxOutputTokens,
//! stopSequences, candidateCount, thinkingConfig.thinkingBudget}`、
//! `tools[].functionDeclarations[]`、`usageMetadata{promptTokenCount,
//! candidatesTokenCount, totalTokenCount, cachedContentTokenCount}`。
//! **刻意不做**的:安全设置/搜索增强/缓存 TTL 等 Gemini 专有参数原样进 `extra`
//! 透传给上游(V9 能力无关:网关不判定上游支持什么,上游拒绝即错误透传)。

pub mod ingress;
pub mod internal;

pub use ingress::{
    build_gemini_body, decode_gemini_request, encode_gemini_response, gemini_finish_reason,
    parse_gemini_response, GeminiEgressTranslator,
};
pub use internal::{
    build_gemini_internal_body, sort_json_keys, unwrap_internal_frame, unwrap_internal_response,
    GeminiInternalParams, GeminiInternalStream,
};
