//! OpenAI wire-contract types shared by the gateway and drivers.
//!
//! The OpenAI-compatible surface always speaks the official OpenAI REST
//! dialect. Error messages are canonical fixed-English strings (never
//! localized), matching the official API contract.

use serde::{Deserialize, Serialize};
use serde_json::Value;

// ─── Error type / code constants (official semantics) ───────────────────────

pub const ERROR_TYPE_INVALID_REQUEST: &str = "invalid_request_error";
pub const ERROR_TYPE_SERVER: &str = "server_error";
pub const ERROR_TYPE_RATE_LIMIT: &str = "requests";
pub const ERROR_TYPE_INSUFFICIENT_QUOTA: &str = "insufficient_quota";

pub const ERROR_CODE_INVALID_API_KEY: &str = "invalid_api_key";
pub const ERROR_CODE_MODEL_NOT_FOUND: &str = "model_not_found";
pub const ERROR_CODE_RATE_LIMIT_EXCEEDED: &str = "rate_limit_exceeded";
pub const ERROR_CODE_INSUFFICIENT_QUOTA: &str = "insufficient_quota";

/// OpenAI error object. All four official fields are always emitted on the
/// wire; `param` and `code` are `null` when absent.
///
/// `pricing_url` 是**方言容忍多余键**的额外成员(QUARTZ_V1 D9/V298):参考实现
/// 在限流/配额错误体里携带 `pricingUrl`(前端可跳转引导),HTTP 错误由
/// `raw_error` 透传携带;本字段供**流内错误行**(非 OpenAI 流错误渲染
/// 走 `api_err` 而非 raw 透传)挂载同语义 —— `None`(绝大多数提供商)时
/// 序列化零输出 ⇒ 官方四字段形状不变。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApiError {
    pub message: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub param: Option<String>,
    pub code: Option<String>,
    #[serde(
        rename = "pricingUrl",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub pricing_url: Option<String>,
}

impl ApiError {
    pub fn new(message: impl Into<String>, type_: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            type_: type_.into(),
            param: None,
            code: None,
            pricing_url: None,
        }
    }

    pub fn with_param(mut self, param: impl Into<String>) -> Self {
        self.param = Some(param.into());
        self
    }

    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    /// 随错误对象下发的上游定价跳转链接(QUARTZ_V1 D9/V298)。参考实现语义:
    /// 配额/限流块带 `pricingUrl` ⇒ 前端可「去了解资费」而非仅报错。
    pub fn with_pricing_url(mut self, url: impl Into<String>) -> Self {
        self.pricing_url = Some(url.into());
        self
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ApiError {}

// ─── Canonical error builders (fixed English, official wording) ─────────────

pub fn err_missing_api_key() -> ApiError {
    ApiError::new(
        "You didn't provide an API key. You need to provide your API key in an \
         Authorization header using Bearer auth (i.e. Authorization: Bearer YOUR_KEY).",
        ERROR_TYPE_INVALID_REQUEST,
    )
    .with_code(ERROR_CODE_INVALID_API_KEY)
}

pub fn err_invalid_api_key(redacted: &str) -> ApiError {
    ApiError::new(
        format!(
            "Incorrect API key provided: {}. You can find your API key at \
             https://platform.openai.com/account/api-keys.",
            hermes_core_primitives::crypto::redact_key(redacted)
        ),
        ERROR_TYPE_INVALID_REQUEST,
    )
    .with_code(ERROR_CODE_INVALID_API_KEY)
}

pub fn err_model_not_found(model: &str) -> ApiError {
    ApiError::new(
        format!(
            "The model `{}` does not exist or you do not have access to it.",
            model
        ),
        ERROR_TYPE_INVALID_REQUEST,
    )
    .with_param("model")
    .with_code(ERROR_CODE_MODEL_NOT_FOUND)
}

pub fn err_unknown_parameter(name: &str) -> ApiError {
    ApiError::new(
        format!("Unknown parameter: `{}`.", name),
        ERROR_TYPE_INVALID_REQUEST,
    )
    .with_param(name)
}

pub fn err_invalid_role(role: &str) -> ApiError {
    ApiError::new(
        format!(
            "Invalid role: `{}`. Expected one of: system, developer, user, assistant, tool.",
            role
        ),
        ERROR_TYPE_INVALID_REQUEST,
    )
    .with_param("messages")
}

pub fn err_invalid_content() -> ApiError {
    ApiError::new(
        "Invalid value for 'content': must be a string, an array of content parts, or null.",
        ERROR_TYPE_INVALID_REQUEST,
    )
    .with_param("messages")
}

pub fn err_invalid_json(detail: &str) -> ApiError {
    ApiError::new(
        format!(
            "We could not parse the JSON body of your request: {}.",
            detail
        ),
        ERROR_TYPE_INVALID_REQUEST,
    )
}

pub fn err_missing_content_type() -> ApiError {
    ApiError::new(
        "The 'Content-Type' header must be 'application/json'.",
        ERROR_TYPE_INVALID_REQUEST,
    )
}

pub fn err_server() -> ApiError {
    // VELUM_V1 D4(VE-04,V11):网关自有 5xx 必带稳定码 —— 无码出参在前端
    // 连 `(code)` 尾巴都不带,只落「操作失败」(hermes-web `src/api/http.ts`)。
    ApiError::new(
        "The server had an error while processing your request.",
        ERROR_TYPE_SERVER,
    )
    .with_code("internal_error")
}

/// UNBITRIUM_V1 D4(业主令⑥):固定文案单源(detail 只进日志,不进客户端信封)。
pub fn err_bad_gateway(detail: &str) -> ApiError {
    let _ = detail;
    ApiError::new(
        "The upstream service returned an invalid response.",
        ERROR_TYPE_SERVER,
    )
    .with_code("upstream_unavailable")
}

pub fn err_no_routing() -> ApiError {
    ApiError::new(
        "The requested model has no physical models routed; contact the administrator.",
        ERROR_TYPE_SERVER,
    )
    .with_code("no_physical_models_routed")
}

/// 429 限流信封(维度化,GRANITE_V1 D2):`type` 沿 OpenAI 惯例双值 ——
/// requests(请求数/分钟,RPM)与 tokens(tokens/分钟,TPM)。
pub const ERROR_TYPE_RATE_LIMIT_TOKENS: &str = "tokens";

pub fn err_rate_limited(retry_after_secs: u64) -> ApiError {
    err_rate_limited_requests(retry_after_secs)
}

pub fn err_rate_limited_requests(retry_after_secs: u64) -> ApiError {
    ApiError::new(
        format!(
            "Rate limit exceeded for this user (requests per minute); retry after {retry_after_secs} seconds."
        ),
        ERROR_TYPE_RATE_LIMIT,
    )
    .with_code(ERROR_CODE_RATE_LIMIT_EXCEEDED)
}

pub fn err_rate_limited_tokens(retry_after_secs: u64) -> ApiError {
    ApiError::new(
        format!(
            "Rate limit exceeded for this user (tokens per minute); retry after {retry_after_secs} seconds."
        ),
        ERROR_TYPE_RATE_LIMIT_TOKENS,
    )
    .with_code(ERROR_CODE_RATE_LIMIT_EXCEEDED)
}

pub fn err_unrecognized_request_url(method: &str, path: &str) -> ApiError {
    ApiError::new(
        format!(
            "Unrecognized request URL ({}: {}). Please see \
             https://platform.openai.com/docs for a list of supported endpoints.",
            method, path
        ),
        ERROR_TYPE_INVALID_REQUEST,
    )
}

// ─── Chat completion request (full official parameter surface) ──────────────

/// Known official request parameter names. Every unknown top-level field is
/// rejected with `Unknown parameter: '<name>'.` exactly like the official API.
const KNOWN_PARAMS: &[&str] = &[
    "model",
    "messages",
    "stream",
    "stream_options",
    "temperature",
    "top_p",
    "n",
    "stop",
    "max_tokens",
    "max_completion_tokens",
    "presence_penalty",
    "frequency_penalty",
    "logit_bias",
    "user",
    "seed",
    "logprobs",
    "top_logprobs",
    "response_format",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "modalities",
    "audio",
    "reasoning_effort",
    "service_tier",
    "web_search_options",
    "prediction",
    "verbosity",
    "store",
    "metadata",
    // Official-but-untyped parameters (forwarded verbatim via `extra`).
    "function_call",
    "functions",
    "prompt_cache_options",
    "safety_identifier",
    "prompt_cache_key",
    "prompt_cache_retention",
    "moderation",
];

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ChatCompletionRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_options: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_completion_tokens: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presence_penalty: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frequency_penalty: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logit_bias: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logprobs: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_logprobs: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modalities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_search_options: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prediction: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verbosity: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(flatten)]
    pub extra: Value,
}

impl ChatCompletionRequest {
    /// Returns the first unknown top-level parameter name, if any.
    pub fn unknown_param(&self) -> Option<String> {
        self.extra.as_object().and_then(|obj| {
            obj.keys()
                .find(|k| !KNOWN_PARAMS.contains(&k.as_str()))
                .cloned()
        })
    }

    pub fn validate(&self) -> Result<(), ApiError> {
        for msg in &self.messages {
            msg.validate()?;
        }
        Ok(())
    }
}

// ─── Chat message (full official field surface) ─────────────────────────────

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function_call: Option<Value>,
    #[serde(flatten)]
    pub extra: Value,
}

impl ChatMessage {
    pub fn validate(&self) -> Result<(), ApiError> {
        if !matches!(
            self.role.as_str(),
            "system" | "developer" | "user" | "assistant" | "tool"
        ) {
            return Err(err_invalid_role(&self.role));
        }
        if let Some(content) = &self.content {
            if !content.is_string() && !content.is_array() && !content.is_null() {
                return Err(err_invalid_content());
            }
        }
        Ok(())
    }
}

// ─── Images generation (PORTAL_V1 §7.1, official OpenAI Images wire) ────────

/// 官方 Images API 已知参数(PORTAL_V1 D6:严格白名单,同 chat 未知参数策略)。
const KNOWN_IMAGE_PARAMS: &[&str] = &[
    "model",
    "prompt",
    "n",
    "size",
    "quality",
    "style",
    "response_format",
    "user",
];

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ImagesGenerationRequest {
    pub model: String,
    /// 缺省/空串由 `validate` 拒绝(官方信封;反序列化不拦,便于统一报错)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(flatten)]
    pub extra: Value,
}

impl ImagesGenerationRequest {
    /// Returns the first unknown top-level parameter name, if any.
    pub fn unknown_param(&self) -> Option<String> {
        self.extra.as_object().and_then(|obj| {
            obj.keys()
                .find(|k| !KNOWN_IMAGE_PARAMS.contains(&k.as_str()))
                .cloned()
        })
    }

    /// 官方约束:prompt 必填 1..=4000 字符;n 1..=10;response_format 枚举。
    pub fn validate(&self) -> Result<(), ApiError> {
        let prompt_len = self
            .prompt
            .as_deref()
            .map(str::chars)
            .map(|c| c.count())
            .unwrap_or(0);
        if prompt_len == 0 || prompt_len > 4000 {
            return Err(ApiError::new(
                "you must provide a 'prompt' parameter between 1 and 4000 characters.",
                ERROR_TYPE_INVALID_REQUEST,
            )
            .with_param("prompt"));
        }
        if let Some(n) = self.n {
            if !(1..=10).contains(&n) {
                return Err(ApiError::new(
                    "'n' must be between 1 and 10.",
                    ERROR_TYPE_INVALID_REQUEST,
                )
                .with_param("n"));
            }
        }
        if let Some(rf) = &self.response_format {
            if rf != "url" && rf != "b64_json" {
                return Err(ApiError::new(
                    "Invalid value for 'response_format': must be one of 'url' or 'b64_json'.",
                    ERROR_TYPE_INVALID_REQUEST,
                )
                .with_param("response_format"));
            }
        }
        Ok(())
    }
}

// ─── Audio speech (OpenAI /v1/audio/speech) ─────────────────────────────────

/// Official OpenAI Audio Speech request. Unknown fields are preserved in
/// `extra` so a driver can decide whether to reject or support them.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SpeechRequest {
    pub model: String,
    pub input: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(flatten)]
    pub extra: Value,
}

impl SpeechRequest {
    /// Official constraints: input 1..=4096 chars; voice required; format enum;
    /// speed 0.25..=4.0. Drivers may impose narrower upstream limits.
    pub fn validate(&self) -> Result<(), ApiError> {
        let input_len = self.input.chars().count();
        if input_len == 0 || input_len > 4096 {
            return Err(ApiError::new(
                "you must provide an 'input' parameter between 1 and 4096 characters.",
                ERROR_TYPE_INVALID_REQUEST,
            )
            .with_param("input"));
        }
        let voice_missing = self
            .voice
            .as_deref()
            .map(str::trim)
            .map(str::is_empty)
            .unwrap_or(true);
        if voice_missing {
            return Err(ApiError::new(
                "you must provide a 'voice' parameter.",
                ERROR_TYPE_INVALID_REQUEST,
            )
            .with_param("voice"));
        }
        if let Some(format) = self.response_format.as_deref() {
            if !matches!(format, "mp3" | "opus" | "aac" | "flac" | "wav" | "pcm") {
                return Err(ApiError::new(
                    "Invalid value for 'response_format': must be one of 'mp3', 'opus', 'aac', 'flac', 'wav' or 'pcm'.",
                    ERROR_TYPE_INVALID_REQUEST,
                )
                .with_param("response_format"));
            }
        }
        if let Some(speed) = self.speed {
            if !speed.is_finite() || !(0.25..=4.0).contains(&speed) {
                return Err(ApiError::new(
                    "'speed' must be between 0.25 and 4.0.",
                    ERROR_TYPE_INVALID_REQUEST,
                )
                .with_param("speed"));
            }
        }
        Ok(())
    }
}

// ─── Model list endpoints ────────────────────────────────────────────────────

/// `GET /v1/models` 条目 —— **官方 OpenAI Model 对象**(VERTEX_V1 D2,REQ-05)。
/// 旧非标扩展(`shutdown_date` / `supported_protocols` / 模态声明)整体退役:
/// 网关不感知模型能力与协议可见性(V9),目录零私有字段。
#[derive(Debug, Clone, Serialize)]
pub struct Model {
    pub id: String,
    pub object: String,
    pub created: i64,
    pub owned_by: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ListModelsResponse {
    pub object: String,
    pub data: Vec<Model>,
}

// ─── 视频任务(UNPENTSEPTIUM_V1 / WO-155 D5/T4;OpenAI Videos API 形态)───────────
//
// 契约设计第一性:视频是**异步任务** —— 建单返回任务 id,查询轮询状态,内容另取。
// 驱动无状态律(DRIVER_CONTRACT C9/C10)⇒ 任务持久化归网关(`video_tasks`),
// 驱动只做单次无状态调用。状态闭集四值;未知状态一律按失败处理(诚实门控)。

/// 视频任务状态闭集(queued → in_progress → completed | failed)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoTaskStatus {
    Queued,
    InProgress,
    Completed,
    Failed,
}

impl VideoTaskStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    /// 终态判定(completed/failed);queued/in_progress 仍在途。
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed)
    }
}

/// 建单请求(OpenAI 兼容;`input_reference` = 图生视频的参考图 base64,
/// 文生视频为 None)。未知字段经 `extra` 透传。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoCreateRequest {
    pub model: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_reference: Option<String>,
    #[serde(flatten)]
    pub extra: Value,
}

/// 任务快照(驱动 → 网关;id 为**上游**任务 id,网关签发 id 另行持久化)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoTask {
    pub id: String,
    pub status: VideoTaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
}

/// 内容下载结果(二进制 + MIME;上游 Content-Type 为 None 时网关回
/// `video/mp4` 缺省)。
#[derive(Debug, Clone)]
pub struct VideoContent {
    pub content_type: Option<String>,
    pub bytes: bytes::Bytes,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_error_always_emits_all_four_fields() {
        // VELUM_V1 D4(VE-04/V99):网关自有 5xx **必带稳定码** —— 无码出参在前端
        // 连 `(code)` 尾巴都不带,只落「操作失败」。旧断言钉的是 `code: null`,
        // 本令反转(门禁随载体改判,不以「测试原来这么写」为由放宽)。
        let err = err_server();
        let json = serde_json::to_value(&err).unwrap();
        assert!(json.get("message").is_some());
        assert_eq!(json.get("type").unwrap(), "server_error");
        assert_eq!(json.get("param").unwrap(), &Value::Null);
        assert_eq!(
            json.get("code").unwrap(),
            &Value::String("internal_error".into())
        );
        let bgw = err_bad_gateway("boom");
        assert_eq!(
            serde_json::to_value(&bgw).unwrap().get("code").unwrap(),
            &Value::String("upstream_unavailable".into())
        );
    }

    #[test]
    fn unknown_param_detection() {
        let req: ChatCompletionRequest = serde_json::from_value(serde_json::json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "hi"}],
            "temparature": 0.7,
        }))
        .unwrap();
        assert_eq!(req.unknown_param().as_deref(), Some("temparature"));

        let req: ChatCompletionRequest = serde_json::from_value(serde_json::json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "hi"}],
            "function_call": "auto",
            "moderation": null,
        }))
        .unwrap();
        assert!(req.unknown_param().is_none());
    }

    /// PORTAL_V1 T2.1:Images wire 白名单与校验。
    #[test]
    fn images_request_unknown_param_and_validation() {
        let req: ImagesGenerationRequest = serde_json::from_value(serde_json::json!({
            "model": "my-image", "prompt": "a cat", "n": 2,
            "quality": "hd", "bogus_param": 1,
        }))
        .unwrap();
        assert_eq!(req.unknown_param().as_deref(), Some("bogus_param"));

        let req: ImagesGenerationRequest = serde_json::from_value(serde_json::json!({
            "model": "my-image", "prompt": "a cat", "n": 3,
            "size": "1024x1024", "response_format": "b64_json",
        }))
        .unwrap();
        assert!(req.unknown_param().is_none());
        assert!(req.validate().is_ok());
        // prompt 必填(缺失时反序列化即失败;为便于网关返回官方信封,
        // prompt 允许反序列化通过、由 validate 拒绝空串)
        let req: ImagesGenerationRequest = serde_json::from_value(serde_json::json!({
            "model": "m", "prompt": "",
        }))
        .unwrap();
        assert!(req.validate().is_err());
        // n 越界
        let req: ImagesGenerationRequest = serde_json::from_value(serde_json::json!({
            "model": "m", "prompt": "x", "n": 11,
        }))
        .unwrap();
        assert!(req.validate().is_err());
        // response_format 枚举
        let req: ImagesGenerationRequest = serde_json::from_value(serde_json::json!({
            "model": "m", "prompt": "x", "response_format": "raw",
        }))
        .unwrap();
        assert!(req.validate().is_err());
    }

    #[test]
    fn role_and_content_validation() {
        let req: ChatCompletionRequest = serde_json::from_value(serde_json::json!({
            "model": "gpt-4o",
            "messages": [{"role": "narrator", "content": "hi"}],
        }))
        .unwrap();
        assert!(req.validate().is_err());

        let req: ChatCompletionRequest = serde_json::from_value(serde_json::json!({
            "model": "gpt-4o",
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "hi"}]},
                {"role": "tool", "content": "result", "tool_call_id": "call_1"},
            ],
        }))
        .unwrap();
        assert!(req.validate().is_ok());
    }

    #[test]
    fn redact_key_is_short() {
        let redacted =
            hermes_core_primitives::crypto::redact_key("ok_0123456789abcdef0123456789abcdef");
        assert!(!redacted.contains("0123456789abcdef0123456789"));
        assert!(redacted.starts_with("ok_0"));
    }

    /// OpenAI audio speech wire: standard limits are validated before egress.
    #[test]
    fn speech_request_validation() {
        let base = SpeechRequest {
            model: "tts".into(),
            input: "hello".into(),
            voice: Some("alloy".into()),
            response_format: Some("mp3".into()),
            speed: None,
            instructions: None,
            extra: Value::Null,
        };
        assert!(base.validate().is_ok());

        let empty = SpeechRequest {
            input: String::new(),
            ..base.clone()
        };
        assert!(empty.validate().is_err());

        let no_voice = SpeechRequest {
            voice: None,
            ..base.clone()
        };
        assert!(no_voice.validate().is_err());

        let bad_format = SpeechRequest {
            response_format: Some("raw".into()),
            ..base.clone()
        };
        assert!(bad_format.validate().is_err());

        let bad_speed = SpeechRequest {
            speed: Some(0.1),
            ..base.clone()
        };
        assert!(bad_speed.validate().is_err());
    }

    /// Video wire round-trips task state and preserves unknown create fields.
    #[test]
    fn video_wire_roundtrip() {
        let req: VideoCreateRequest = serde_json::from_value(serde_json::json!({
            "model": "m",
            "prompt": "p",
            "seconds": 4,
            "size": "1280x720",
            "seed": 7,
        }))
        .unwrap();
        assert_eq!(req.extra.get("seed").and_then(Value::as_u64), Some(7));

        let task = VideoTask {
            id: "minimax:x".into(),
            status: VideoTaskStatus::InProgress,
            progress: Some(25),
            created_at: Some(1),
            completed_at: None,
            error: None,
            model: Some("m".into()),
            seconds: Some(4),
            size: None,
        };
        let json = serde_json::to_value(&task).unwrap();
        assert_eq!(json.get("status").unwrap(), "in_progress");
        let back: VideoTask = serde_json::from_value(json).unwrap();
        assert_eq!(back.id, "minimax:x");
        assert_eq!(back.progress, Some(25));
    }

    /// WO-155 D5/T4:视频任务状态闭集四值 + 终态判定 + 未知值拒绝(诚实门控)。
    #[test]
    fn video_task_status_is_closed_set() {
        for raw in ["queued", "in_progress", "completed", "failed"] {
            let st: VideoTaskStatus =
                serde_json::from_value(serde_json::json!(raw)).expect("闭集内状态必须可解");
            assert_eq!(st.as_str(), raw);
        }
        assert!(serde_json::from_value::<VideoTaskStatus>(serde_json::json!("unknown")).is_err());
        assert!(VideoTaskStatus::Completed.is_terminal());
        assert!(VideoTaskStatus::Failed.is_terminal());
        assert!(!VideoTaskStatus::Queued.is_terminal());
        assert!(!VideoTaskStatus::InProgress.is_terminal());
    }
}
