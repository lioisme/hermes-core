//! CADMIUM_V1 R6(V141/V142)—— 上游错误的**语义分类**单源。
//!
//! 病灶(生产取证 192.168.1.9 @28555c4,7 天窗口):路由的唯一重试判据是一枚
//! HTTP 状态码(`invoker.rs::is_retryable` = `5xx || 429`),而真实上游把**容量
//! 与可用性**事实写在 4xx 里送出来:
//! * `{"detail":{"error":{"message":"Model 'GLM-5.3-Flash' is at its concurrency limit (8)…"}}` ×131
//! * `This model is unavailable for free. … use this slug instead: z-ai/glm-5.2` ×98
//! * `No endpoints found that support tool use.` ×16
//! * `Requested model DeepSeek-V4.1-Flash not supported` ×22
//!
//!   四条全是「这条腿此刻服务不了」,却一律被当成客户端错误终结 —— 而客户端
//!   什么也没做错(它用的是被 advertise 的合法模型名)。
//!
//! 另一个半区是**形状**:非 OpenAI 信封体(反代 HTML 页 ×4、FastAPI `{"detail":…}`
//! ×131)被原样塞进 `error.message`,甚至空串 ×15 —— 客户端拿到「JSON 里套 HTML」,
//! 运维拿到一句无码无源的空失败(撞本仓不变量 V11「错误必归域」)。
//!
//! 判据来源(事实标准对照):**类型化错误来源**决定是否切腿,而不是只看状态码;
//! 显式白名单与按错误类收窄冷却均为常见做法。
//!
//!   共识 = 「只有凭据/配额/容量类信号让一条腿降级;通用客户端 4xx 不污染
//!   上游健康度」。本模块即该共识在本仓的单点实现。
//!
//! **零厂商名纪律(FND-5)**:分类输入只有状态码、上游 `code`、错误文本关键词,
//! 不含任何厂商标识 —— 分类器不知道也不该知道这是哪一家。

/// 一次上游失败的语义类别(路由据此决定「切下一腿 / 降级该腿 / 直接回客户端」)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureClass {
    /// 凭据本身不被接受(401/403)—— 切腿并降级该凭据
    Credential,
    /// 配额/速率(429,或文本明确表达的 per-account 限流)—— 切腿并降级
    Quota,
    /// 容量(过载/并发上限/超时/暂无可用后端)—— 切腿并降级
    Capacity,
    /// 这条腿没有这个模型(锚点漂移/模型下架/免费档位不可用)—— 切腿并降级
    ModelUnavailable,
    /// 该腿不接受请求里的某个参数(方言差异)—— **切腿但不降级**:
    /// 客户端参数对别的腿可能完全合法(不变量 V138:请求合法性不得由选路结果定义)
    UnsupportedParam,
    /// 请求体本身非法(schema/取值域)—— 终结,归客户端
    InvalidPayload,
    /// 上游 5xx —— 切腿并降级
    UpstreamServerError,
    /// 传输层失败(连接/超时/DNS)
    Transport,
    /// 上游响应无法解析
    Parse,
    /// 请求构建失败(平台侧缺陷)
    BuildRequest,
    /// 驱动声明不支持该能力/协议腿
    Unsupported,
    /// 上游错误体不是本方言的信封形状(HTML / FastAPI `{"detail":…}` / 空串)
    EnvelopeUnrecognized,
    /// 上游账号/余额问题(402 / `insufficient_quota` / 余额不足 / 欠费)——
    /// 切腿;**成功率分母扣除**(业主令⑨「应当调用成功但没有成功」的例外:
    /// 上游计费态不是「该成功而没成功」,但仍是真实失败,管理端单列可见)。
    /// UNBITRIUM_V1 D4(业主令⑤):`Unknown` 退役,闭集内不再有「未知」。
    Billing,
    /// 上游返回了错误但未收录任何语义措辞(兜底;原 `Unknown` 改判)——
    /// 切腿不降级(原因不明时不惩罚腿;裁决权仍在编排环)。
    UpstreamRejected,
}

/// WHO owns the failure. This is the single responsibility axis consumed by
/// routing (rematch), settlement (charge / no charge) and the host ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Responsibility {
    /// The caller's request cannot succeed anywhere: context length, max
    /// tokens, content policy, unsupported parameter/feature.
    User,
    /// The selected upstream leg/credential/account failed this attempt.
    Upstream,
    /// Gateway or driver built the request wrongly / cannot represent it.
    Gateway,
}

impl FailureClass {
    /// Stable responsibility of this class. The host must not re-derive it from
    /// status ranges or error-code lists.
    pub fn responsibility(self) -> Responsibility {
        match self {
            Self::InvalidPayload | Self::UnsupportedParam => Responsibility::User,
            Self::BuildRequest | Self::Unsupported => Responsibility::Gateway,
            _ => Responsibility::Upstream,
        }
    }

    /// Host ledger domain (`client|driver|upstream`). Offer/routing/platform
    /// domains are host-origin errors and never come from this classifier.
    pub fn source(self) -> &'static str {
        match self.responsibility() {
            Responsibility::User => "client",
            Responsibility::Gateway => "driver",
            Responsibility::Upstream => "upstream",
        }
    }

    /// Gateway-owned client status. Upstream status never leaks to the client.
    /// RFC 9110/6585: quota and capacity exhaustion are retryable "too many
    /// requests" facts for the caller (429 + Retry-After); transport and
    /// upstream 5xx are bad gateways (502); the rest stay 503.
    pub fn client_status(self) -> u16 {
        match self {
            Self::InvalidPayload | Self::UnsupportedParam => 400,
            Self::Parse
            | Self::EnvelopeUnrecognized
            | Self::Transport
            | Self::BuildRequest
            | Self::Unsupported
            | Self::UpstreamServerError => 502,
            Self::Quota | Self::Capacity => 429,
            _ => 503,
        }
    }

    /// 稳定码后缀(落账行错误码列时的前缀词表;ASCII,零中文串外泄)。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Credential => "credential",
            Self::Quota => "quota",
            Self::Capacity => "capacity",
            Self::ModelUnavailable => "model_unavailable",
            Self::UnsupportedParam => "unsupported_param",
            Self::InvalidPayload => "invalid_payload",
            Self::UpstreamServerError => "upstream_server_error",
            Self::Transport => "transport",
            Self::Parse => "parse",
            Self::BuildRequest => "build_request",
            Self::Unsupported => "unsupported",
            Self::EnvelopeUnrecognized => "envelope_unrecognized",
            Self::Billing => "billing",
            Self::UpstreamRejected => "upstream_rejected",
        }
    }

    /// 是否换下一条候选腿(路由判据;**不再等于「状态码是不是 5xx/429」**)。
    ///
    /// 2026-12-12 业主令②改判:**只有上游责任才重新撮合**。用户责任
    /// (上下文/推理强度/参数不支持等)和网关责任(驱动构建失败/不支持)不会
    /// 因为换一条腿而变好，必须终止并把可行动的结论交还客户端。
    pub fn advance(self) -> bool {
        self.responsibility() == Responsibility::Upstream
    }

    /// 是否把该腿降级一段时间(失败域记忆;不变量 V144)。
    ///
    /// `UnsupportedParam` **不降级**:那是「这条腿的方言不接受这个参数」,腿本身
    /// 是健康的,下一次不带该参数的请求完全能服务 —— 降级它会把一次参数分歧
    /// 放大成一段时间的整体不可用。`UpstreamRejected` 同理不降级(原因不明,
    /// 不惩罚);`Billing` 不降级(账号状态由账号窗管理,见 `maybe_demote_account`)。
    pub fn cool_down(self) -> bool {
        matches!(
            self,
            Self::Credential
                | Self::Quota
                | Self::Capacity
                | Self::ModelUnavailable
                | Self::UpstreamServerError
                | Self::Transport
                | Self::Parse
                | Self::EnvelopeUnrecognized
        )
    }
}

/// 非信封错误体的固定归域名(客户端与运维据此分诊;原文另置 `detail`)。
pub const ERROR_CODE_ENVELOPE_UNRECOGNIZED: &str = "upstream_envelope_unrecognized";

/// 上游错误体原文的**摄入上限**(字符数)。
///
/// HYDRARGYUM_V1 D7b(第七十次业主令③ / 审计 V-016):原为 500 字符 —— 上游
/// 返回的长 JSON / 大 HTML 错误页后半在**摄入点**即丢失,管理端取证面
/// (台账的上游原文列,完整不截断)随之残废。现放宽到 8 KiB
/// (≈ 一整张反代 HTML 错误页 + 余量)。
///
/// 为什么仍要有上限:上游响应体是**外部输入**(长度不可信),无界留存 =
/// 内存/磁盘 DoS 面。本常量是**安全边界**,不是呈现口径 —— 落账侧不再做
/// 任何二次截断(本层不得指名计费域表,边界止于「原文交给调用方」)。
pub const UPSTREAM_BODY_MAX_CHARS: usize = 8_192;
/// 信封在但 `message` 为空串时的回落文案(V-008:一句空白的错误 = 零信息)。
pub const MESSAGE_UPSTREAM_ERROR_FALLBACK: &str = "upstream returned an error without a message";

/// 非信封错误体的统一归域(V142 / 审计 V-008)。
///
/// 生产实证:反代 HTML 错误页 ×4 与 FastAPI 形 `{"detail":{"error":{…}}}` ×131
/// 被原样塞进 `error.message`,另有 15 条 message 为空串 —— 客户端拿到「JSON 里
/// 套 HTML」,运维拿到一句无码无源的空失败。归域后:
/// * `message` = 平台固定英文串(可机判、可本地化,零上游原文泄漏);
/// * `code` = [`ERROR_CODE_ENVELOPE_UNRECOGNIZED`](客户端可据此分诊);
/// * 原文进 `raw_error.detail`(诊断价值保留,但不占语义位)。
pub fn unrecognized_envelope(
    status: u16,
    body: &[u8],
    parsed: Option<serde_json::Value>,
    request_id: Option<String>,
    retry_after: Option<u32>,
) -> crate::DriverError {
    let detail = match parsed {
        Some(v) => v.to_string(),
        None => String::from_utf8_lossy(body)
            .chars()
            .take(UPSTREAM_BODY_MAX_CHARS)
            .collect(),
    };
    crate::DriverError::Upstream {
        status,
        message: "upstream returned an error body that is not a recognized error envelope"
            .to_string(),
        error_type: "api_error".to_string(),
        param: None,
        code: Some(ERROR_CODE_ENVELOPE_UNRECOGNIZED.to_string()),
        raw_error: Some(Box::new(serde_json::json!({ "detail": detail }))),
        request_id: request_id.map(Box::new),
        retry_after,
    }
}

/// UNTRIOCTIUM_V1 T2(WO-136 令②「同途同归」):上游非 2xx **错误归一单点**。
/// 语义 = zcode 先例逐字上收(附录 §11.10):`code` 数字串与数字同取、
/// `data.code` 兜底、`"0"` 视为成功非拒绝;文案 `msg|message` 双形取首;
/// 无业务码(反代 HTML/空体/纯 `{error}` 外形状)⇒ [`unrecognized_envelope`]
/// 归域,原文进 detail。`{error:{message,type,code}}`(OpenAI 家族)经
/// `error_envelope_error` 臂先行提取。此前六家驱动各自手写同形函数,收编后驱动零手写归一;
/// minimax(base_resp 私有信封)/qoder(code family 映射)/gemini(Google
/// `status` 族)为登记例外——wire 形状不同,非实现殊途。
pub fn upstream_error(
    status: u16,
    body: &[u8],
    request_id: Option<String>,
    retry_after: Option<u32>,
) -> crate::DriverError {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
        return unrecognized_envelope(status, body, None, request_id, retry_after);
    };
    // OpenAI/Anthropic 家族 `{error:{message,type,code}}` 先行(信封在位即取)。
    if let Some(err) = v.get("error").filter(|e| e.is_object()) {
        return crate::DriverError::Upstream {
            status,
            message: envelope_message(err, "message"),
            error_type: err
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("api_error")
                .to_string(),
            param: None,
            code: err.get("code").and_then(|c| {
                c.as_str()
                    .map(str::to_string)
                    .or_else(|| c.as_i64().map(|n| n.to_string()))
            }),
            raw_error: Some(Box::new(err.clone())),
            request_id: request_id.map(Box::new),
            retry_after,
        };
    }
    // 数字串与数字同取:`{"code":"3012"}` 不得被只认数字的解析器丢掉。
    let code = v
        .get("code")
        .or_else(|| v.pointer("/data/code"))
        .and_then(|c| {
            c.as_str()
                .map(str::to_string)
                .or_else(|| c.as_i64().map(|n| n.to_string()))
        })
        .filter(|c| c != "0");
    let message = v
        .get("msg")
        .or_else(|| v.get("message"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MESSAGE_UPSTREAM_ERROR_FALLBACK)
        .to_string();
    match code {
        Some(code) => crate::DriverError::Upstream {
            status,
            message,
            error_type: "api_error".to_string(),
            param: None,
            code: Some(code),
            raw_error: Some(Box::new(v)),
            request_id: request_id.map(Box::new),
            retry_after,
        },
        // 无业务码(如反代 HTML / 空体)⇒ 归域,原文进 detail(V142)。
        None => unrecognized_envelope(status, body, Some(v), request_id, retry_after),
    }
}

/// `Retry-After` 秒数及 HTTP-date(RFC 9110 §10.2.3)，共用当前 UTC 时钟。
pub fn parse_retry_after(value: Option<&str>) -> Option<u32> {
    parse_retry_after_at(value, hermes_core_primitives::time::now_epoch())
}

fn parse_retry_after_at(value: Option<&str>, now: i64) -> Option<u32> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    let seconds = if value.bytes().all(|b| b.is_ascii_digit()) {
        value.parse::<u64>().ok()?
    } else {
        let date = httpdate::parse_http_date(value).ok()?;
        let epoch =
            i64::try_from(date.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs()).ok()?;
        u64::try_from(epoch.saturating_sub(now).max(0)).ok()?
    };
    u32::try_from(seconds).ok()
}

/// 信封在位但 `message` 缺失/空白时的回落文案(V-008:一句空白的错误 = 零信息)。
///
/// 旧写法 `unwrap_or("upstream error")` 只在**键缺失**时生效,上游给
/// `{"error":{"message":""}}` 就原样透传空串 —— 本函数把两种情况一并收口。
pub fn envelope_message(err: &serde_json::Value, key: &str) -> String {
    err.get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| MESSAGE_UPSTREAM_ERROR_FALLBACK.to_string())
}

/// 小写关键词表:上游把容量/可用性写在 4xx 里的那些形状(生产实证的四种措辞
/// 与常见同义词)。**刻意保守**:宁可少判成容量(少降级),不可把客户端的
/// 真实参数错当容量(那会无谓切腿并掩盖问题)。
const CAPACITY_HINTS: [&str; 8] = [
    "concurrency limit",
    "capacity",
    "overloaded",
    "busy right now",
    "no available",
    "please retry later",
    "try again later",
    "temporarily unavailable",
];
const QUOTA_HINTS: [&str; 4] = [
    "rate limit",
    "free tier allows",
    "per-minute limit",
    "requests per day",
];
/// UNBITRIUM_V1 D4(业主令⑨):余额/额度耗尽措辞(成功率分母例外;上游账号态)。
/// 保守取词:只收「耗尽/不足/欠费」类,不收裸 "quota"(限流措辞常含它)。
const BILLING_HINTS: [&str; 10] = [
    "insufficient_quota",
    "exceeded your current quota",
    "quota exceeded",
    "billing",
    "insufficient balance",
    "balance is too low",
    "out of credits",
    "no credit",
    "欠费",
    "余额不足",
];
const MODEL_HINTS: [&str; 5] = [
    "not supported",
    "does not exist",
    "no endpoints found",
    "unavailable for free",
    "unknown model",
];
const PARAM_HINTS: [&str; 3] = [
    "unsupported parameter",
    "unsupported param",
    "invalid parameter",
];
/// 请求体/字段缺失类措辞：上游偶尔先于网关 schema 校验返回 400。
const INVALID_PAYLOAD_HINTS: [&str; 6] = [
    "field required",
    "is required",
    "missing required",
    "invalid request body",
    "invalid json",
    "malformed",
];

/// HTTP 状态类别覆盖全部有效状态码；非法值不伪归入服务端故障。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpStatusClass {
    Informational,
    Successful,
    Redirection,
    ClientError,
    ServerError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpStatusPolicy {
    pub class: HttpStatusClass,
    pub rematch_failed_attempt: bool,
    pub failure_class: FailureClass,
}

const HTTP_CLASS_POLICIES: [HttpStatusPolicy; 5] = [
    HttpStatusPolicy {
        class: HttpStatusClass::Informational,
        rematch_failed_attempt: false,
        failure_class: FailureClass::UpstreamRejected,
    },
    HttpStatusPolicy {
        class: HttpStatusClass::Successful,
        rematch_failed_attempt: false,
        failure_class: FailureClass::UpstreamRejected,
    },
    HttpStatusPolicy {
        class: HttpStatusClass::Redirection,
        rematch_failed_attempt: true,
        failure_class: FailureClass::UpstreamRejected,
    },
    HttpStatusPolicy {
        class: HttpStatusClass::ClientError,
        rematch_failed_attempt: true,
        failure_class: FailureClass::UpstreamRejected,
    },
    HttpStatusPolicy {
        class: HttpStatusClass::ServerError,
        rematch_failed_attempt: true,
        failure_class: FailureClass::UpstreamServerError,
    },
];

const HTTP_FAILURE_OVERRIDES: [(u16, FailureClass); 5] = [
    (401, FailureClass::Credential),
    (403, FailureClass::Credential),
    // TELLURIUM_V1:上游 408 = 请求超时(传输面),不是客户端可修请求错。
    (408, FailureClass::Transport),
    (429, FailureClass::Quota),
    // UNBITRIUM_V1 D4(业主令⑨):上游 402 = 账号余额态,单列 billing 类
    // (成功率分母扣除,管理端可见;仍是真实失败,不隐藏)。
    (402, FailureClass::Billing),
];

pub fn http_status_policy(status: u16) -> Option<HttpStatusPolicy> {
    let category = usize::from(status / 100);
    let mut policy = *HTTP_CLASS_POLICIES.get(category.checked_sub(1)?)?;
    if let Some((_, failure)) = HTTP_FAILURE_OVERRIDES
        .iter()
        .find(|(code, _)| *code == status)
    {
        policy.failure_class = *failure;
    }
    Some(policy)
}

impl HttpStatusPolicy {
    /// 单一责任派生：状态码类别 → FailureClass → Responsibility。
    pub fn responsibility(self) -> Responsibility {
        self.failure_class.responsibility()
    }
}

/// 分类单入口。`code` = 上游稳定码(可缺);`message` = 已解析出的错误文本。
///
/// 序:**文本语义优先于状态码**(病灶正是「4xx 里装着容量事实」),但 429/5xx/402
/// 这类无歧义状态码直接定档,避免关键词表无限膨胀。
/// UNBITRIUM_V1 D4:兜底 = `UpstreamRejected`(闭集内不再有「未知」)。
/// RHENIUM_V1 T3.1:客户端可归因的**细信号**闭集。
///
/// 与 [`FailureClass`] 正交:FailureClass 服务路由/冷却,本信号只服务
/// 「客户端能不能自己修」。4xx 里只有这几类要告诉用户**具体**原因
/// (上下文超限/输出超限/内容策略/功能不支持),其余 4xx 仍走网关通用文案。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientSignal {
    ContextLength,
    MaxTokens,
    ContentPolicy,
    UnsupportedFeature,
}

/// 结构化字段优先:上游 `error.code`/`error.param` 闭集;文本只作二级判据
/// (精确短语,零厂商名)。`None` = 不是客户端可自修的细信号。
pub fn client_signal(
    status: u16,
    code: Option<&str>,
    param: Option<&str>,
    message: &str,
) -> Option<ClientSignal> {
    let c = code.unwrap_or_default().to_ascii_lowercase();
    let p = param.unwrap_or_default().to_ascii_lowercase();
    let m = message.to_ascii_lowercase();
    // 2026-12-12 业主令②:推理强度/思考参数不支持 = 用户责任。结构化 param
    // 优先；文本只认明确短语，避免把普通 "reasoning" 内容误判成参数错误。
    if p.contains("reasoning")
        || p == "thinking"
        || m.contains("reasoning effort")
        || m.contains("reasoning_effort")
        || m.contains("thinking is not supported")
    {
        return Some(ClientSignal::UnsupportedFeature);
    }
    if matches!(
        c.as_str(),
        "context_length_exceeded" | "context_length_exceeded_error" | "string_above_max_length"
    ) {
        return Some(ClientSignal::ContextLength);
    }
    if c == "max_tokens"
        || c == "max_output_tokens"
        || p == "max_tokens"
        || p == "max_completion_tokens"
    {
        return Some(ClientSignal::MaxTokens);
    }
    if matches!(c.as_str(), "content_policy_violation" | "content_filter") {
        return Some(ClientSignal::ContentPolicy);
    }
    if matches!(
        c.as_str(),
        "unsupported_value" | "unsupported_parameter" | "unsupported_media_type"
    ) {
        return Some(ClientSignal::UnsupportedFeature);
    }
    // 文本二级判据(结构化字段缺失时的已知措辞;仍是闭集短语,不做任意匹配)。
    if m.contains("context length")
        || m.contains("context window")
        || m.contains("maximum context")
        || m.contains("too many tokens")
    {
        return Some(ClientSignal::ContextLength);
    }
    if m.contains("max_tokens") || m.contains("max output tokens") || m.contains("maximum output") {
        return Some(ClientSignal::MaxTokens);
    }
    if m.contains("content policy") || m.contains("content_filter") {
        return Some(ClientSignal::ContentPolicy);
    }
    if status == 415 {
        return Some(ClientSignal::UnsupportedFeature);
    }
    None
}

impl ClientSignal {
    pub fn code(self) -> &'static str {
        match self {
            Self::ContextLength => "context_length_exceeded",
            Self::MaxTokens => "max_tokens_exceeded",
            Self::ContentPolicy => "content_policy_violation",
            Self::UnsupportedFeature => "unsupported_feature",
        }
    }
}

pub fn classify(status: u16, code: Option<&str>, message: &str) -> FailureClass {
    classify_full(status, code, None, message)
}

/// 唯一完整分类入口（含结构化 `param`）。宿主必须用本函数，不得在调用侧
/// 再写一套状态码/文本判据。
pub fn classify_full(
    status: u16,
    code: Option<&str>,
    param: Option<&str>,
    message: &str,
) -> FailureClass {
    let lower = message.to_ascii_lowercase();
    let hay_code = code.unwrap_or_default();
    // 三协议解析器的单点归域(ERROR_CODE_ENVELOPE_UNRECOGNIZED)先于状态码:错误体
    // 形状不是本方言信封时,「哪一类」无从判起 —— 类别即「看不懂」本身。
    if hay_code.contains("envelope_unrecognized") {
        return FailureClass::EnvelopeUnrecognized;
    }
    if hay_code.contains("invalid_api_key") {
        return FailureClass::Credential;
    }
    // UNBITRIUM_V1 D4(业主令⑨):余额/额度耗尽(常见于 429 `insufficient_quota`
    // 与 402)单列 billing —— 成功率分母的「应当成功」例外面。**文本先于状态码**:
    // 429 里装着「额度用尽」不是限流,是账号态。
    if contains_any(&lower, &BILLING_HINTS) {
        return FailureClass::Billing;
    }
    if let Some(policy) = http_status_policy(status) {
        if policy.failure_class != FailureClass::UpstreamRejected {
            return policy.failure_class;
        }
    }
    // 请求侧可自修事实先于通用文本:"reasoning_effort is not supported" 不能被
    // MODEL_HINTS 的 "not supported" 吞成 ModelUnavailable。
    if status == 413 {
        return FailureClass::InvalidPayload;
    }
    if let Some(signal) = client_signal(status, code, param, message) {
        return match signal {
            ClientSignal::ContextLength | ClientSignal::ContentPolicy => {
                FailureClass::InvalidPayload
            }
            ClientSignal::MaxTokens | ClientSignal::UnsupportedFeature => {
                FailureClass::UnsupportedParam
            }
        };
    }
    if contains_any(&lower, &INVALID_PAYLOAD_HINTS) {
        return FailureClass::InvalidPayload;
    }
    if contains_any(&lower, &QUOTA_HINTS) {
        return FailureClass::Quota;
    }
    if contains_any(&lower, &CAPACITY_HINTS) {
        return FailureClass::Capacity;
    }
    // 参数方言错误先于模型可用性:两者都可能含 "not supported"。
    if contains_any(&lower, &PARAM_HINTS) {
        return FailureClass::UnsupportedParam;
    }
    if contains_any(&lower, &MODEL_HINTS) {
        return FailureClass::ModelUnavailable;
    }
    FailureClass::UpstreamRejected
}

// MOSCOVIUM_V1 D3(令③)改判留痕:旧 `advance_fallback`(5xx/429/408 白名单)
// 随「上游有应答 ⇒ 非 200 一律重匹配」退役,裁决单源 = 核心
// `routing::rematch::rematch_after`(令⑫单一实现;白名单矩阵测试随迁核心)。

fn contains_any(hay: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| hay.contains(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_http_statuses_have_one_standard_class_policy() {
        for status in 100..=599 {
            let policy = http_status_policy(status).unwrap();
            let expected = HTTP_CLASS_POLICIES[usize::from(status / 100 - 1)];
            assert_eq!(policy.class, expected.class, "status {status}");
            assert_eq!(
                policy.rematch_failed_attempt,
                expected.rematch_failed_attempt
            );
        }
        for status in [0, 99, 600, u16::MAX] {
            assert!(http_status_policy(status).is_none(), "invalid {status}");
        }
        for (status, class) in HTTP_FAILURE_OVERRIDES {
            assert_eq!(http_status_policy(status).unwrap().failure_class, class);
        }
    }

    #[test]
    fn retry_after_accepts_seconds_and_all_http_date_forms() {
        let now = 1_445_412_470;
        for (value, expected) in [
            ("120", 120),
            ("Wed, 21 Oct 2015 07:28:00 GMT", 10),
            ("Wednesday, 21-Oct-15 07:28:00 GMT", 10),
            ("Wed Oct 21 07:28:00 2015", 10),
        ] {
            assert_eq!(
                parse_retry_after_at(Some(value), now),
                Some(expected),
                "{value}"
            );
        }
        assert_eq!(
            parse_retry_after_at(Some("Wed, 21 Oct 2015 07:28:00 GMT"), now + 20),
            Some(0)
        );
        assert_eq!(parse_retry_after_at(Some("0"), now), Some(0));
        assert_eq!(parse_retry_after_at(Some("86401"), now), Some(86_401));
        assert_eq!(parse_retry_after_at(Some("4294967296"), now), None);
        for value in [
            None,
            Some(""),
            Some("-1"),
            Some("1.5"),
            Some("later"),
            Some("18446744073709551616"),
        ] {
            assert_eq!(parse_retry_after_at(value, now), None, "{value:?}");
        }
    }

    /// 生产实证的三条 4xx 必须被判成「换腿」—— 旧形态(只看状态码)对三者
    /// 一律判不重试,这是 V-005 的行为级反证。
    #[test]
    fn cadmium_capacity_shaped_4xx_advances() {
        let cases = [
            (400, "Model 'GLM-5.3-Flash' is at its concurrency limit (8); please retry later or use another model."),
            (400, "All providers for model \"x:free\" are busy right now (they hit their rate limit)."),
            (404, "Requested model DeepSeek-V4.1-Flash not supported"),
            (400, "This model is unavailable for free. The paid version is available now - use this slug instead: z-ai/glm-5.2"),
            (400, "No endpoints found that support tool use."),
        ];
        for (status, msg) in cases {
            let c = classify(status, None, msg);
            assert!(
                c.advance(),
                "status={status} class={} must advance",
                c.as_str()
            );
            assert!(
                c.cool_down(),
                "status={status} class={} must cool",
                c.as_str()
            );
        }
    }

    /// 参数方言差异:2026-12-12 业主令②后 = 用户责任，不换腿、不降级。
    #[test]
    fn cadmium_unsupported_param_is_user_responsibility() {
        let c = classify(
            400,
            None,
            "Validation: Unsupported parameter(s): `enable_thinking`",
        );
        assert_eq!(c, FailureClass::UnsupportedParam);
        assert_eq!(c.responsibility(), Responsibility::User);
        assert_eq!(c.source(), "client");
        assert_eq!(c.client_status(), 400);
        assert!(!c.advance());
        assert!(!c.cool_down());
    }

    /// 请求体/字段缺失 = 用户责任，不换腿。
    #[test]
    fn invalid_payload_is_user_responsibility() {
        let c = classify(400, None, "messages: field required");
        assert_eq!(c, FailureClass::InvalidPayload);
        assert_eq!(c.responsibility(), Responsibility::User);
        assert_eq!(c.client_status(), 400);
        assert!(!c.advance());
        assert!(!c.cool_down());
    }

    /// 上下文/输出超限、内容策略 = 用户责任；旧形态会换腿。
    #[test]
    fn context_and_content_are_user_responsibility() {
        for (status, message) in [
            (400, "This model's maximum context length is 128000 tokens"),
            (400, "context length exceeded"),
            (400, "The response was filtered due to content policy"),
            (413, "payload too large"),
        ] {
            let c = classify(status, None, message);
            assert_eq!(
                c,
                FailureClass::InvalidPayload,
                "status={status} msg={message}"
            );
            assert!(!c.advance(), "status={status} msg={message}");
            assert!(!c.cool_down(), "status={status} msg={message}");
        }
    }

    /// reasoning effort / 功能不支持 = 用户责任；不得被 MODEL_HINTS 的
    /// "not supported" 吞成 ModelUnavailable。
    #[test]
    fn reasoning_effort_is_user_responsibility() {
        let c = classify_full(
            400,
            Some("unsupported_parameter"),
            Some("reasoning_effort"),
            "reasoning effort is not supported",
        );
        assert_eq!(c, FailureClass::UnsupportedParam);
        assert!(!c.advance());
        let text = classify(400, None, "reasoning effort is not supported");
        assert_eq!(text, FailureClass::UnsupportedParam);
        assert!(!text.advance());
    }

    /// 上游责任：凭据/配额/账单/服务端/传输仍换腿。
    #[test]
    fn upstream_responsibility_keeps_rematch() {
        for (status, class) in [
            (401, FailureClass::Credential),
            (403, FailureClass::Credential),
            (402, FailureClass::Billing),
            (408, FailureClass::Transport),
            (429, FailureClass::Quota),
            (500, FailureClass::UpstreamServerError),
            (503, FailureClass::UpstreamServerError),
        ] {
            let c = classify(status, None, "upstream failure");
            assert_eq!(c, class, "status={status}");
            assert_eq!(c.responsibility(), Responsibility::Upstream);
            assert!(c.advance(), "status={status}");
        }
    }

    /// 网关责任：驱动构建/不支持属于平台侧缺陷，不换腿。
    #[test]
    fn gateway_responsibility_does_not_rematch() {
        for class in [FailureClass::BuildRequest, FailureClass::Unsupported] {
            assert_eq!(class.responsibility(), Responsibility::Gateway);
            assert_eq!(class.source(), "driver");
            assert_eq!(class.client_status(), 502);
            assert!(!class.advance());
        }
    }

    // MOSCOVIUM_V1 D3 改判留痕:旧 `cadmium_status_fallback_matches_legacy_rule`
    // 随 `advance_fallback` 退役(状态码白名单语义被令③「非 200 重匹配」取代;
    // 矩阵 = 核心 `routing::rematch::tests`)。
    /// 未分类别(措辞未收录)= `UpstreamRejected`(UNBITRIUM D4:`Unknown` 退役;
    /// 切腿不降级,业主令⑤「非 200 必须重撮合」)。
    #[test]
    fn cadmium_unclassified_falls_back_to_upstream_rejected() {
        let unknown = classify(418, None, "teapot");
        assert_eq!(unknown, FailureClass::UpstreamRejected);
        assert!(unknown.advance() && !unknown.cool_down());
        let srv = classify(503, None, "teapot");
        assert_eq!(srv, FailureClass::UpstreamServerError);
        assert!(srv.advance() && srv.cool_down());
    }

    /// UNBITRIUM D4(业主令⑨):余额/额度耗尽 = `Billing`(文本先于状态码;
    /// 402 状态覆盖;不降级账号态由账号窗管理)。
    #[test]
    fn billing_class_from_text_and_402() {
        let q = classify(429, None, "You exceeded your current quota");
        assert_eq!(q, FailureClass::Billing);
        assert!(q.advance() && !q.cool_down());
        let s = classify(402, None, "payment required");
        assert_eq!(s, FailureClass::Billing);
        let zh = classify(400, None, "账户余额不足，请充值");
        assert_eq!(zh, FailureClass::Billing);
        // 限流(不含耗尽措辞)仍是 Quota。
        let rl = classify(429, None, "rate limit exceeded, please retry later");
        assert_eq!(rl, FailureClass::Quota);
    }

    /// 解析器归域名必须赢过状态码:400 的非信封体(生产实证 FastAPI `{"detail":…}`
    /// ×131、反代 HTML ×4)既不是客户端错也不是容量,类别 = 「看不懂这形状」。
    #[test]
    fn cadmium_envelope_code_wins_over_status() {
        let c = classify(
            400,
            Some(ERROR_CODE_ENVELOPE_UNRECOGNIZED),
            "upstream returned an error body that is not a recognized error envelope",
        );
        assert_eq!(c, FailureClass::EnvelopeUnrecognized);
        assert!(c.advance() && c.cool_down());
    }
}
