//! OpenAI 线格式与统一请求/响应契约(PLATINUM_V1 D3 自 `hermes-core-primitives`
//! 迁入):业务域的协议词汇表属于驱动层,不属平台原语 —— 其他项目复用
//! `hermes-core-primitives` 时不再拖入 OpenAI wire。类型/序列化行为与原位逐字节
//! 一致(纯迁移,零语义变更)。

use bytes::Bytes;
use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

pub mod compat;
pub mod openai;

pub use openai::{
    ApiError, ImagesGenerationRequest, SpeechRequest, VideoContent, VideoCreateRequest, VideoTask,
    VideoTaskStatus,
};

/// 消息角色(官方支持 system/developer/user/assistant/tool)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    Developer,
    User,
    Assistant,
    Tool,
}

/// 单条消息(全字段保真,未知字段经 `extra` 透传)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    /// 恒输出:官方语义中 content 可为 null(assistant 带 tool_calls 时),
    /// 显式 null 必须保真,不能省略。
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
    #[serde(default)]
    #[serde(flatten)]
    pub extra: Value,
}

impl Default for Message {
    /// 全字段 None 的便利默认(role 由调用方填充)。
    fn default() -> Self {
        Self {
            role: Role::User,
            content: None,
            name: None,
            tool_call_id: None,
            tool_calls: None,
            refusal: None,
            audio: None,
            function_call: None,
            extra: Value::Null,
        }
    }
}

impl Message {
    /// 将 wire 消息转换为驱动层消息(role 已在网关校验过,这里兜底报错)。
    pub fn from_chat_message(m: &openai::ChatMessage) -> Result<Self, ApiError> {
        let role = match m.role.as_str() {
            "system" => Role::System,
            "developer" => Role::Developer,
            "user" => Role::User,
            "assistant" => Role::Assistant,
            "tool" => Role::Tool,
            other => return Err(openai::err_invalid_role(other)),
        };
        Ok(Self {
            role,
            content: m.content.clone(),
            name: m.name.clone(),
            tool_call_id: m.tool_call_id.clone(),
            tool_calls: m.tool_calls.clone(),
            refusal: m.refusal.clone(),
            audio: m.audio.clone(),
            function_call: m.function_call.clone(),
            extra: m.extra.clone(),
        })
    }

    /// 提取纯文本内容(string 形态;多模态数组返回 None)
    pub fn text_content(&self) -> Option<&str> {
        self.content.as_ref().and_then(|c| c.as_str())
    }
}

/// 物理模型(BP §4 `physical_models` 行):驱动层调用的目标实体。
/// 仅携带驱动需要的技术字段,不含任何计费/日志逻辑(BP §5)。
/// NOBELIUM_V1 D3:上游模型零参数 —— 价格字段退役(计价唯一住址 = 平台模型)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhysicalModel {
    pub id: i64,
    /// 归属厂商驱动名(= `vendors.name`,匹配 `Driver::name()`;VENDOR_V1 D2 正名)
    pub vendor_name: String,
    /// 上游真实模型名(如 gpt-4o)
    pub name: String,
    /// 服务商特有参数 JSON(BP §4 关键约束;如 `{"base_url": "..."}`)
    #[serde(default)]
    pub config: Value,
    // NOVA_V1 D4:出口协议字段退役 —— 模型协议集 = 提供商有效集(运行时派生,
    // api::protocols::effective_protocols 单源),出站协议经 Driver::invoke 的
    // `egress` 形参显式传递(单值列随迁移 025 退役)。
}

impl PhysicalModel {
    /// config.base_url 覆盖(允许同一驱动指向不同接入点;空 = 用驱动默认)
    pub fn base_url_override(&self) -> Option<&str> {
        self.config.get("base_url").and_then(Value::as_str)
    }
}

/// UNHEXHEXIUM_V1 W8(令⑤):出站思考参数的**方言形态声明**。
///
/// `thinking` 不是 OpenAI 标准字段,各上游形态互不兼容(布尔 / 对象 /
/// `enable_thinking` / 完全不接受)。驱动在声明位表态,协议出站按声明投影;
/// 未表态 = `PassThrough`(客户端原形字节透传,零回归)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingParam {
    /// 原样透传(缺省;既有行为)
    #[default]
    PassThrough,
    /// 剥离 `thinking` / `enable_thinking`(上游不接受思考参数)
    Drop,
    /// `thinking: true|false`
    Bool,
    /// `thinking: {"type": "enabled"|"disabled"}`
    Object,
    /// `enable_thinking: true|false`
    EnableThinking,
}

impl ThinkingParam {
    /// 客户端思考原值 → 是否开启。认布尔 / 对象 `type` / 字符串 / 数字;
    /// 不可解读 = `None`(不是「关闭」)。
    pub fn intent_of(value: &Value) -> Option<bool> {
        match value {
            Value::Bool(b) => Some(*b),
            Value::Number(n) => Some(n.as_i64().is_some_and(|v| v != 0)),
            Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                "enabled" | "enable" | "true" | "on" | "1" => Some(true),
                "disabled" | "disable" | "false" | "off" | "none" | "0" => Some(false),
                _ => None,
            },
            Value::Object(o) => {
                let ty = o
                    .get("type")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase());
                match ty.as_deref() {
                    Some("enabled" | "enable" | "adaptive" | "on" | "true") => Some(true),
                    Some("disabled" | "disable" | "off" | "false" | "none") => Some(false),
                    _ => o.get("enable").and_then(Value::as_bool),
                }
            }
            _ => None,
        }
    }

    /// canonical 推理意图(客户端未显式给 thinking 时的兜底)。
    pub fn reasoning_intent(req: &UnifiedRequest) -> Option<bool> {
        if let Some(effort) = req.reasoning_effort.as_deref() {
            let e = effort.trim().to_ascii_lowercase();
            if !e.is_empty() {
                return Some(!matches!(e.as_str(), "none" | "disabled" | "off" | "0"));
            }
        }
        req.reasoning_budget_tokens.map(|b| b > 0)
    }
}

/// 按 [`UnifiedRequest::thinking_param`] 投影出站 body 的思考字段。
///
/// 同协议 `raw_body` 路径 = 客户端原值;结构化路径 = canonical 推理意图。
/// `PassThrough` 恒 no-op;其余形态即使客户端原值不可解读也会移除原字段
/// (避免把不兼容形态发给上游)。
pub fn apply_thinking_param(body: &mut Value, request: &UnifiedRequest) {
    let policy = request.thinking_param;
    if policy == ThinkingParam::PassThrough {
        return;
    }
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    let intent = obj
        .get("thinking")
        .and_then(ThinkingParam::intent_of)
        .or_else(|| {
            obj.get("enable_thinking")
                .and_then(ThinkingParam::intent_of)
        })
        .or_else(|| ThinkingParam::reasoning_intent(request));
    match policy {
        ThinkingParam::PassThrough => {}
        ThinkingParam::Drop => {
            obj.remove("thinking");
            obj.remove("enable_thinking");
        }
        ThinkingParam::Bool => {
            obj.remove("enable_thinking");
            match intent {
                Some(enabled) => {
                    obj.insert("thinking".into(), Value::Bool(enabled));
                }
                None => {
                    obj.remove("thinking");
                }
            }
        }
        ThinkingParam::Object => {
            obj.remove("enable_thinking");
            match intent {
                Some(enabled) => {
                    let ty = if enabled { "enabled" } else { "disabled" };
                    obj.insert("thinking".into(), serde_json::json!({"type": ty}));
                }
                None => {
                    obj.remove("thinking");
                }
            }
        }
        ThinkingParam::EnableThinking => {
            obj.remove("thinking");
            match intent {
                Some(enabled) => {
                    obj.insert("enable_thinking".into(), Value::Bool(enabled));
                }
                None => {
                    obj.remove("enable_thinking");
                }
            }
        }
    }
}

/// 统一请求(BP §5.1):网关 → 驱动的方言无关请求。
/// `model` 由 ModelInvoker 置为物理模型真实名称。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedRequest {
    pub model: String,
    /// V117:回程模型标识的唯一回显值 = 客户端请求的平台模型名(V10 明文允许改写的位)。
    /// 上游按自己的身份回报 `model`(= `model` 上行值 = 物理名),流式腿若原样透传
    /// 即把内部锚泄漏出网关,与非流式腿(`build_chat_response` 改写)两套值。
    /// `None` = 零改写(测试/内部构造路径;反向不变有测试)。
    /// 恒不上行:`model` 才是发往上游的那一枚。
    #[serde(skip)]
    pub echo_model: Option<String>,
    pub messages: Vec<Message>,
    #[serde(default)]
    pub stream: bool,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    // ── 其他通用参数(BP §5.1 "...")──────────────────────────────────────
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    /// UNBITRIUM_V1 D3:Anthropic / Gemini 的 `top_k`(chat/Responses 无对应物,
    /// 出口按目标方言决定保留或 D6 丢弃)。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presence_penalty: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frequency_penalty: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logit_bias: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// PLATINUM_V2 D7(AC-11):客户端会话标识(六类头 + body metadata 归一的
    /// 上游缓存亲和键)。**仅用于声明腿的 `prompt_cache_key` 注入**,恒不作为
    /// 会话头上行;生成 UUID 永不写入本字段(缺省 None = 旧行为)。
    #[serde(skip)]
    pub session_id: Option<String>,
    /// RHENIUM_V1 T2.1:宿主白名单化的客户端协议头(已校验,传输面事实)。
    /// 驱动只负责附到出站请求;鉴权/逐跳/转发链由 Core 再挡一次。
    #[serde(skip)]
    pub forward_headers: Vec<(String, String)>,
    /// RHENIUM_V1 T2.2:宿主白名单化的客户端 query(以 `?` 起头),仅同方言附加。
    #[serde(skip)]
    pub forward_query: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// UNBITRIUM_V1 D3:精确思考预算(Anthropic `thinking.budget_tokens` /
    /// Gemini `thinkingConfig.thinkingBudget`)。与 `reasoning_effort` 的关系 =
    /// 「预算优先、档位兜底」:有预算时按目标方言换算(OpenAI 系按阈值降档,
    /// Anthropic/Gemini 直传数值);无预算时才用档位映射。
    /// **恒不上行**:canonical 私有位,序列化到上游由各方言 builder 自行投影。
    #[serde(skip)]
    pub reasoning_budget_tokens: Option<u32>,
    // ── 官方参数命名面其余字段(与 wire 层 ChatCompletionRequest/KNOWN_PARAMS
    //    对齐,FULL_V1 D5):纯透传驱动可整体序列化,方言转换驱动可逐字段决策 ──
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logprobs: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_logprobs: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_options: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modalities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<Value>,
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
    /// 未识别参数原样透传给上游(BP 沉默,兼容性扩展)
    #[serde(default)]
    #[serde(flatten)]
    pub extra: Value,
    /// 原始请求体(网关捕获的客户端 JSON,`model` 字段已由 invoker 改写为物理
    /// 模型名)。同协议透传驱动(openai)据此做**字节级透传**:保留
    /// `max_completion_tokens` 等别名、显式 `null`、数值精度与键序等一切字段,
    /// 杜绝 struct 重建造成的功能损耗(TRANSPARENT_V1 A2)。方言翻译驱动
    /// (anthropic / openai-responses)忽略此字段,走结构化逐字段翻译。
    #[serde(skip)]
    pub raw_body: Option<Value>,
    /// UNHEXHEXIUM_V1 W8(令⑤):出站思考参数形态(驱动策略设置;
    /// `PassThrough` = 客户端原形透传,零回归)。恒不上行,仅出站投影消费。
    #[serde(skip)]
    pub thinking_param: ThinkingParam,
}

impl Default for UnifiedRequest {
    /// 测试与内部构造的便利默认(model/messages 由调用方填充)。
    fn default() -> Self {
        Self {
            echo_model: None,
            forward_headers: Vec::new(),
            forward_query: None,
            model: String::new(),
            messages: Vec::new(),
            stream: false,
            max_tokens: None,
            temperature: None,
            top_p: None,
            top_k: None,
            n: None,
            stop: None,
            presence_penalty: None,
            frequency_penalty: None,
            logit_bias: None,
            seed: None,
            user: None,
            session_id: None,
            response_format: None,
            tools: None,
            tool_choice: None,
            parallel_tool_calls: None,
            reasoning_effort: None,
            reasoning_budget_tokens: None,
            logprobs: None,
            top_logprobs: None,
            stream_options: None,
            modalities: None,
            audio: None,
            service_tier: None,
            web_search_options: None,
            prediction: None,
            verbosity: None,
            store: None,
            metadata: None,
            extra: Value::Null,
            raw_body: None,
            thinking_param: ThinkingParam::PassThrough,
        }
    }
}

impl UnifiedRequest {
    /// 从 OpenAI 线格式请求构建(messages 已校验)。
    pub fn from_chat_request(req: &openai::ChatCompletionRequest) -> Result<Self, ApiError> {
        let messages = req
            .messages
            .iter()
            .map(Message::from_chat_message)
            .collect::<Result<Vec<_>, _>>()?;
        // 负值错误的 param 归属实际字段(POLISH_V1 T1.4):max_completion_tokens
        // 的越界不得误报为 max_tokens。
        let max_tokens = match req.max_tokens {
            Some(v) => {
                Some(u32::try_from(v).map_err(|_| openai::err_unknown_parameter("max_tokens"))?)
            }
            None => match req.max_completion_tokens {
                Some(v) => Some(
                    u32::try_from(v)
                        .map_err(|_| openai::err_unknown_parameter("max_completion_tokens"))?,
                ),
                None => None,
            },
        };
        Ok(Self {
            forward_headers: Vec::new(),
            forward_query: None,
            // V117:客户端请求的那一枚模型名 = 回程唯一回显值。invoker 随后只覆写
            // `model`(= 上游物理锚),本字段穿过 clone 存活,故流式腿拿得到真名。
            echo_model: Some(req.model.clone()),
            model: req.model.clone(),
            messages,
            stream: req.stream,
            max_tokens,
            temperature: req.temperature,
            top_p: req.top_p,
            top_k: req
                .extra
                .get("top_k")
                .and_then(serde_json::Value::as_u64)
                .and_then(|v| u32::try_from(v).ok()),
            n: req.n,
            stop: req.stop.clone(),
            presence_penalty: req.presence_penalty,
            frequency_penalty: req.frequency_penalty,
            logit_bias: req.logit_bias.clone(),
            seed: req.seed,
            user: req.user.clone(),
            session_id: None,
            response_format: req.response_format.clone(),
            tools: req.tools.clone(),
            tool_choice: req.tool_choice.clone(),
            parallel_tool_calls: req.parallel_tool_calls,
            reasoning_effort: req.reasoning_effort.clone(),
            reasoning_budget_tokens: None,
            logprobs: req.logprobs,
            top_logprobs: req.top_logprobs,
            stream_options: req.stream_options.clone(),
            modalities: req.modalities.clone(),
            audio: req.audio.clone(),
            service_tier: req.service_tier.clone(),
            web_search_options: req.web_search_options.clone(),
            prediction: req.prediction.clone(),
            verbosity: req.verbosity.clone(),
            store: req.store,
            metadata: req.metadata.clone(),
            extra: req.extra.clone(),
            // raw_body 由网关端点在捕获原始 JSON 后填充(此处无原始字节)
            raw_body: None,
            thinking_param: ThinkingParam::PassThrough,
        })
    }
}

/// 按出站方言选择请求:同方言才允许 `raw_body` 字节直传;跨方言必须清空,
/// 防止宿主漏清时把入口方言的原始体发给另一协议上游。
pub fn request_for_egress<'a>(
    request: &'a UnifiedRequest,
    egress: crate::Protocol,
    policy: &crate::OutboundPolicy,
) -> Cow<'a, UnifiedRequest> {
    if request.raw_body.is_some() && policy.ingress.is_some_and(|ingress| ingress != egress) {
        let mut req = request.clone();
        req.raw_body = None;
        Cow::Owned(req)
    } else {
        Cow::Borrowed(request)
    }
}

/// 统一响应(BP §5.1):驱动解析上游后的最小结果。
/// `tool_calls`/`envelope` 为兼容性扩展(BP §5.1 注释"其他通用参数"精神):
/// envelope 携带上游 id/created/model/system_fingerprint 供网关重建 OpenAI 信封。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedResponse {
    #[serde(default)]
    pub usage_estimated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_status: Option<u16>,
    pub content: String,
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    /// 缓存命中 tokens(PORTAL_V2 §5.3:上游 prompt_tokens_details.cached_tokens /
    /// Anthropic cache_read_input_tokens / Responses input_tokens_details.cached_tokens;
    /// 缺省 0,仅展示口径,不参与计费)
    #[serde(default)]
    pub cached_tokens: u32,
    /// 缓存写入 tokens(PLATINUM_V2 D6;canonical prompt 包含)
    #[serde(default)]
    pub cache_write_tokens: u32,
    /// 其中按 1 小时 TTL 计费的子集(仅 Anthropic 上报)
    #[serde(default)]
    pub cache_write_1h_tokens: u32,
    /// 思考 tokens(已含在 completion 内;仅观测)
    #[serde(default)]
    pub reasoning_tokens: u32,
    pub finish_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envelope: Option<Value>,
    /// UNBITRIUM_V1 D2(业主令②③):上游**原始应答 JSON**(非流式;仅协议
    /// 驱动的原生腿填充)。入口方言 == 出站方言时,网关据此直传原始信封,
    /// 不再经 canonical chat envelope 重建 —— 原生字段(annotations /
    /// 原生 output item / incomplete_details / 自定义工具)零丢失。
    /// `None` = 无原生体可直传(转换路径/内部构造)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_envelope: Option<Value>,
    /// 与 `raw_envelope` 配对的方言标识;`Some(p)` 且 `p == ingress` 才可直传。
    /// 恒 `None` = 不直传(chat 腿的 `envelope` 本身就是原生体,不走本通道)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_protocol: Option<crate::Protocol>,
    /// 上游自报的请求单号(GERMANIUM_V1 D1/V156,业主令①):取
    /// [`upstream_request_id_of`] 命中的应答头。零厂商名感知(候选头是
    /// RFC 9110 式的通用追踪头),缺失即 None ⇒ 不伪造。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_request_id: Option<String>,
}

/// 上游追踪头的**候选序**(单源;首个非空者胜)。
///
/// `x-request-id` = OpenAI/Azure/多数代理的惯例;`request-id` = Anthropic 官方;
/// `x-amzn-requestid` = Bedrock 系。刻意**不**按厂商名分支(V9 能力无关 / FND-5)。
pub const UPSTREAM_REQUEST_ID_HEADERS: [&str; 3] =
    ["x-request-id", "request-id", "x-amzn-requestid"];

/// 上游单号列的硬上限(客户端可控面 ⇒ 信任边界;超长串只截不断)。
pub const UPSTREAM_REQUEST_ID_MAX: usize = 128;

/// 从上游应答头取请求单号(GERMANIUM_V1 D1 / V156)。
///
/// 只接受可见 ASCII 字符(头值可含 `\n` 注入形态 ⇒ 过滤后入库,展示面
/// `break-all` 之外再有一道写入侧清洗);非 ASCII 或全空 = None(宁缺毋造)。
pub fn upstream_request_id_of(headers: &reqwest::header::HeaderMap) -> Option<String> {
    for name in UPSTREAM_REQUEST_ID_HEADERS {
        let Some(raw) = headers.get(name) else {
            continue;
        };
        let Some(value) = raw.to_str().ok() else {
            continue;
        };
        let cut: String = value
            .trim()
            .chars()
            .filter(|c| c.is_ascii_graphic())
            .take(UPSTREAM_REQUEST_ID_MAX)
            .collect();
        if !cut.is_empty() {
            return Some(cut);
        }
    }
    None
}

/// 上游未自报 usage 时的**唯一**估算档:输出字符 / 4。
///
/// 三条流式腿与网关非流式落账共用这一处规则。旧形态是五份 `(chars / 4)` 手抄,
/// 而**非流式腿根本没有这一档** ⇒ 免费/边缘上游不回 usage 时按 0 计费 0 落账:
/// 客户端拿到整篇回答,账单却说这次什么也没产生(CADMIUM_V1 V-017 / V1 用量零丢失)。
/// prompt 侧不估(网关无分词器,宁缺毋造)。
/// MENDELEVIUM_V1 D5(令⑪):请求是否携带**音频输入** —— 判据 = 请求级/消息级
/// `audio` 字段,或消息内容部件 `type ∈ {input_audio, audio}`。
///
/// 用途:不能承载音频的出站方言(anthropic-messages / gemini)在驱动入口
/// **显式拒绝**(422 `modality_unsupported`),禁静默文本化降级(令⑪「模态
/// 端到端」的诚实面:不支持就说,不假装转换)。
pub fn has_audio_input(req: &UnifiedRequest) -> bool {
    if req.audio.is_some() {
        return true;
    }
    req.messages.iter().any(|m| {
        m.audio.is_some()
            || match m.content.as_ref() {
                Some(Value::Array(parts)) => parts.iter().any(|p| {
                    matches!(
                        p.get("type").and_then(Value::as_str),
                        Some("input_audio" | "audio")
                    )
                }),
                _ => false,
            }
    })
}

/// MENDELEVIUM_V1 D8(MD-G3):请求是否携带**视频输入** —— 判据 = 内容部件
/// `type ∈ {input_video, video_url, video}`(与音频同律:模态端到端,
/// 不能承载的方言显式 422,禁文本化)。
pub fn has_video_input(req: &UnifiedRequest) -> bool {
    req.messages.iter().any(|m| match m.content.as_ref() {
        Some(Value::Array(parts)) => parts.iter().any(|p| {
            matches!(
                p.get("type").and_then(Value::as_str),
                Some("input_video" | "video_url" | "video")
            )
        }),
        _ => false,
    })
}

/// 视频跨方言不可承载的稳定错误(同 `modality_unsupported` 前缀 → 422)。
pub fn video_unsupported_error(protocol: &str) -> crate::DriverError {
    crate::DriverError::Unsupported(format!(
        "modality_unsupported: video input is not representable in the {protocol} wire"
    ))
}

/// 音频跨方言不可承载的稳定错误(网关映射 → 422 `modality_unsupported`;
/// 新错误码先登记 error registry)。
pub fn modality_unsupported_error(protocol: &str) -> crate::DriverError {
    crate::DriverError::Unsupported(format!(
        "modality_unsupported: audio input is not representable in the {protocol} wire"
    ))
}

pub fn estimated_completion_tokens(chars: usize) -> u32 {
    (chars / 4) as u32
}

/// T11 上限明示（协议固有行为，不改实现）：档位量化是粗粒度映射——
/// `xhigh|max` 的预算域上限为 32768，但转 OpenAI 档位名时钳为 `high`
/// （见 [`normalize_reasoning_effort`]）；数值预算跨方言时按阈值降档
/// （见 [`reasoning_effort_from_budget`]），精确预算不跨 OpenAI wire 保真。
/// UNBITRIUM_V1 D3:档位 → 思考预算(Anthropic/Gemini 数值域)。
///
/// 输入可以是 OpenAI 档位名或**数值预算串**(Anthropic ingress 把
/// `thinking.budget_tokens` 存为数值串;Gemini 同理)。未知档位 = None,
/// 调用方按「无思考参数」处理(不伪造)。
pub fn reasoning_budget_from_effort(effort: &str) -> Option<u32> {
    match effort.trim().to_ascii_lowercase().as_str() {
        "minimal" => Some(1024),
        "low" => Some(2048),
        "medium" => Some(8192),
        "high" => Some(16384),
        "xhigh" | "max" => Some(32768),
        other => other.parse::<u32>().ok(),
    }
}

/// UNBITRIUM_V1 D3:预算 → OpenAI 档位(阈值与 [`reasoning_budget_from_effort`]
/// 同一组边界;数值预算跨到 OpenAI 系时降档,不伪造精确预算)。
pub fn reasoning_effort_from_budget(budget: u32) -> &'static str {
    if budget <= 2048 {
        "low"
    } else if budget <= 8192 {
        "medium"
    } else if budget <= 16384 {
        "high"
    } else {
        "xhigh"
    }
}

/// UNBITRIUM_V1 D3:思考档位归一 —— 数值预算串 → OpenAI 档位;已知档位保留;
/// 未知值 = None(调用方丢弃并记 D6)。
pub fn normalize_reasoning_effort(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(budget) = s.parse::<u32>() {
        return Some(reasoning_effort_from_budget(budget).to_string());
    }
    match s.to_ascii_lowercase().as_str() {
        "minimal" | "low" | "medium" | "high" => Some(s.to_ascii_lowercase()),
        "xhigh" | "max" => Some("high".into()),
        _ => None,
    }
}

/// UNBITRIUM_V1 D3:canonical 请求的精确思考预算(显式预算优先,档位兜底)。
pub fn reasoning_budget_of(req: &UnifiedRequest) -> Option<u32> {
    req.reasoning_budget_tokens.or_else(|| {
        req.reasoning_effort
            .as_deref()
            .and_then(reasoning_budget_from_effort)
    })
}

impl UnifiedResponse {
    pub fn total_tokens(&self) -> u32 {
        self.prompt_tokens + self.completion_tokens
    }

    /// CADMIUM_V1 V-017:上游**整份**未报量时按已交付文本补估算档。
    ///
    /// 只在 prompt 与 completion 全为 0(= 响应里压根没有 usage)时生效;
    /// 上游只报一半(如只给 prompt)属它的口径,网关不猜第二半。
    /// 响应体保持上游原样(同协议直传,V10)—— 估算只进账本与计费。
    /// 返回是否施加了估算(GALLIUM_V1 D9 / V150:`usage_estimated` 诚实位唯一判据)。
    pub fn estimate_completion_when_unreported(&mut self) -> bool {
        if self.prompt_tokens == 0 && self.completion_tokens == 0 {
            self.completion_tokens = estimated_completion_tokens(self.content.chars().count());
            return true;
        }
        false
    }
}

/// 图片生成用量(部分上游返回;经典 DALL-E 无)。
/// 官方 gpt-image-1 用 `input_tokens/output_tokens`,部分聚合商用
/// `prompt_tokens/completion_tokens` —— 解析时两者兼容(PORTAL_V1 D12)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
}

/// MENDELEVIUM_V1 D8(MD-G4):Embeddings 计量(OpenAI `usage.prompt_tokens`)。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddingUsage {
    pub prompt_tokens: u32,
}

/// Embeddings 统一响应:上游信封(`{object:"list", data:[…], usage}`)原样保真
/// + 计量旁路提取(token 统一计费轨道;无 usage = 0 成本语义,不猜)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedEmbeddingsResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_status: Option<u16>,
    pub envelope: Value,
    pub usage: Option<EmbeddingUsage>,
    pub upstream_request_id: Option<String>,
}

impl UnifiedEmbeddingsResponse {
    pub fn with_upstream_status(mut self, status: u16) -> Self {
        self.upstream_status = Some(status);
        self
    }
    pub fn from_envelope(envelope: Value, request_id: Option<String>) -> Self {
        let usage = envelope.get("usage").filter(|u| !u.is_null()).map(|u| {
            let pick = |keys: &[&str]| {
                keys.iter()
                    .find_map(|k| u.get(*k).and_then(Value::as_u64))
                    .unwrap_or(0) as u32
            };
            EmbeddingUsage {
                prompt_tokens: pick(&["prompt_tokens", "input_tokens", "total_tokens"]),
            }
        });
        Self {
            envelope,
            usage,
            upstream_status: None,
            upstream_request_id: request_id,
        }
    }
}

/// RHENIUM_V1 T4.1:原样中继请求体(multipart 或 JSON)+ 客户端 content-type。
///
/// Core 不解析、不重编码 —— 宿主已完成 model 映射与字段改写。
#[derive(Debug, Clone)]
pub struct RawMediaRequest {
    pub body: Bytes,
    pub content_type: String,
}

/// 原样中继响应:上游字节 + content-type(宿主直接下发)。
#[derive(Debug, Clone)]
pub struct RawMediaResponse {
    pub upstream_status: u16,
    pub content_type: Option<String>,
    pub bytes: Bytes,
    pub upstream_request_id: Option<String>,
}

/// Audio speech unified response (OpenAI `/v1/audio/speech`): binary payload,
/// MIME type and upstream trace id. Speech has no token usage on the standard
/// wire; the host bills it with its per-request pricing mode.
#[derive(Debug, Clone)]
pub struct SpeechResponse {
    pub upstream_status: Option<u16>,
    pub content_type: Option<String>,
    pub bytes: Bytes,
    pub upstream_request_id: Option<String>,
}

/// 图片生成统一响应(PORTAL_V1 §7.2):上游信封原样保真 + 计量旁路提取。
/// GRANITE_V1 D1:「张数」计量退役(022 删列)—— 系统完全以
/// token 计费/计量,图片张数概念不再存在;usage token 提取保留(计费口径)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedImagesResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_status: Option<u16>,
    /// 上游 JSON 信封(`{created, data:[...]}`),网关原样透传
    pub envelope: Value,
    /// 上游 token usage(可能缺省)
    pub usage: Option<ImageUsage>,
    /// 上游追踪单号(GERMANIUM_V1 D1 / V156;图片行同样是使用记录)。
    pub upstream_request_id: Option<String>,
}

impl UnifiedImagesResponse {
    pub fn with_upstream_status(mut self, status: u16) -> Self {
        self.upstream_status = Some(status);
        self
    }
    /// 从上游 JSON 信封解析计量旁路。`request_id` = 应答头追踪单号(D1)。
    pub fn from_envelope(envelope: Value, request_id: Option<String>) -> Self {
        let usage = envelope.get("usage").filter(|u| !u.is_null()).map(|u| {
            let pick = |keys: &[&str]| {
                keys.iter()
                    .find_map(|k| u.get(*k).and_then(Value::as_u64))
                    .unwrap_or(0) as u32
            };
            let prompt = pick(&["prompt_tokens", "input_tokens"]);
            let completion = pick(&["completion_tokens", "output_tokens"]);
            let total = pick(&["total_tokens"]).max(prompt + completion);
            ImageUsage {
                prompt_tokens: prompt,
                completion_tokens: completion,
                total_tokens: total,
            }
        });
        Self {
            envelope,
            usage,
            upstream_status: None,
            upstream_request_id: request_id,
        }
    }
}

/// 流式用量槽:驱动在流结束时写入最终 usage,invoker 在流耗尽后读取。
#[derive(Debug, Clone, Default)]
pub struct UsageSlot(pub Arc<Mutex<Option<StreamUsage>>>);

#[derive(Debug, Clone, Copy, Default)]
pub struct StreamUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    /// 缓存命中 tokens(PORTAL_V2 §5.3;缺省 0,计费维度)
    pub cached_tokens: u32,
    /// 缓存写入 tokens(PLATINUM_V2 D6;canonical prompt 包含)
    pub cache_write_tokens: u32,
    /// 1 小时 TTL 缓存写入子集(仅 Anthropic)
    pub cache_write_1h_tokens: u32,
    /// 思考 tokens(已含在 completion;仅观测)
    pub reasoning_tokens: u32,
    /// 估算诚实位(GALLIUM_V1 D9 / V150):completion 是否经估算档
    /// (`estimated_completion_tokens`)补全 —— 网关据此落账行用量估算位。
    pub estimated: bool,
}

impl UsageSlot {
    pub fn record(&self, usage: StreamUsage) {
        *self.0.lock().expect("usage slot lock") = Some(usage);
    }
    pub fn take(&self) -> Option<StreamUsage> {
        self.0.lock().expect("usage slot lock").take()
    }
}

/// 流式句柄(BP 沉默的扩展:流式计费仍强制经 ModelInvoker):
/// 驱动完成上游 HTTP 后输出 SSE 字节流 + 用量槽。字节形态由 `passthrough` 声明:
/// 入口方言直通(`true`)或 canonical chat chunk(`false`)。
pub struct StreamHandle {
    /// 上游 HTTP 状态(驱动已确认可流式)
    pub status: u16,
    /// SSE 字节流;形态见 `passthrough`。直通流含上游自己的终帧,
    /// canonical 流含 `data: [DONE]`。
    pub body: Pin<Box<dyn Stream<Item = Result<Bytes, ApiError>> + Send + 'static>>,
    /// 流结束时的最终 usage(上游未提供时由驱动估算)
    pub usage: UsageSlot,
    /// 上游追踪单号(GERMANIUM_V1 D1 / V156):建流时从应答头取,与 `status`
    /// 同一点采集(流耗尽后已无响应头可读)。
    pub upstream_request_id: Option<String>,
    /// 首个**含内容**帧的置位哨(INDIUM_V1 D3 / 不变量 V212)。判据由真正解析
    /// 帧的协议腿给出(`delta.content`/`reasoning_content`/`tool_calls.arguments`
    /// 非空,与 `delta_chars` 同一语义)—— 旧形由网关对原始字节做帧级启发,
    /// 把 OpenAI 流的 `delta:{role}` 空内容首帧判成首字 ⇒ `ttft_ms` 系统性谎报
    /// 为「首帧时刻」。网关持有自己的计时锚,置位即可 latch,零时间语义耦合。
    /// 请求级状态(随 handle 生灭),非跨请求共享态;载体 = set-once
    /// `AtomicBool`(C9 臂按类禁「一次性置位容器」字面量,语义等价:swap 幂等)。
    pub first_content: Arc<AtomicBool>,
    /// `Some(p)` = `body` 已是方言 `p` 自己的 SSE 字节(egress == ingress = p),
    /// 网关必须原样转发、禁再经出口翻译器;`None` = canonical chat chunk 形态,
    /// 由网关按入口方言语义转换(RHENIUM_V1 T1.1)。
    ///
    /// 必须携带方言身份:同一网关进程里 chat 出口天然是 chat 字节,而对 Gemini
    /// 入口必须按 canonical 再转换 —— 布尔值会把两者混为一谈。
    pub passthrough: Option<crate::Protocol>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UNHEXHEXIUM_V1 W8(令⑤):声明式思考形态投影(对象/布尔/未知三态 + 同协议原值)。
    #[test]
    fn thinking_param_projection_shapes() {
        use serde_json::json;
        let mut req = UnifiedRequest {
            thinking_param: ThinkingParam::Bool,
            ..UnifiedRequest::default()
        };
        let mut body = json!({"thinking": {"type": "enabled", "budget_tokens": 4096}});
        apply_thinking_param(&mut body, &req);
        assert_eq!(body["thinking"], json!(true));

        req.thinking_param = ThinkingParam::Object;
        req.reasoning_effort = Some("high".into());
        let mut body = json!({"thinking": true});
        apply_thinking_param(&mut body, &req);
        assert_eq!(body["thinking"], json!({"type": "enabled"}));

        req.thinking_param = ThinkingParam::EnableThinking;
        req.reasoning_effort = None;
        let mut body = json!({"thinking": false});
        apply_thinking_param(&mut body, &req);
        assert!(body.get("thinking").is_none());
        assert_eq!(body["enable_thinking"], json!(false));

        req.thinking_param = ThinkingParam::Drop;
        let mut body = json!({"thinking": {"type": "enabled"}, "enable_thinking": true});
        apply_thinking_param(&mut body, &req);
        assert!(body.get("thinking").is_none() && body.get("enable_thinking").is_none());

        req.thinking_param = ThinkingParam::PassThrough;
        let mut body = json!({"thinking": {"type": "enabled"}});
        apply_thinking_param(&mut body, &req);
        assert_eq!(body["thinking"], json!({"type": "enabled"}));

        // 不可解读形态 + 强形态声明 ⇒ 移除原字段(不把不兼容形态发给上游)。
        req.thinking_param = ThinkingParam::Bool;
        let mut body = json!({"thinking": {"type": "weird"}});
        apply_thinking_param(&mut body, &req);
        assert!(body.get("thinking").is_none());
    }

    /// MENDELEVIUM_V1 D5(令⑪):音频输入判据 —— 顶层 / 消息级 / 内容部件三形态,
    /// 且不可承载错误带稳定前缀(网关据此映射 422 `modality_unsupported`)。
    #[test]
    fn mendelevium_audio_input_detection() {
        let msg = |content: Option<Value>, audio: Option<Value>| Message {
            role: Role::User,
            content,
            name: None,
            tool_call_id: None,
            tool_calls: None,
            refusal: None,
            audio,
            function_call: None,
            extra: Value::Null,
        };
        let req = |messages: Vec<Message>| UnifiedRequest {
            thinking_param: Default::default(),
            messages,
            ..UnifiedRequest::default()
        };
        assert!(!has_audio_input(&req(vec![])));
        assert!(!has_audio_input(&req(vec![msg(
            Some(serde_json::json!("hi")),
            None
        )])));
        assert!(!has_audio_input(&req(vec![msg(
            Some(serde_json::json!([{"type":"text","text":"hi"}])),
            None,
        )])));
        assert!(has_audio_input(&UnifiedRequest {
            thinking_param: Default::default(),
            audio: Some(serde_json::json!({"format": "wav"})),
            ..UnifiedRequest::default()
        }));
        assert!(has_audio_input(&req(vec![msg(
            None,
            Some(serde_json::json!({"data": "AAA"})),
        )])));
        assert!(has_audio_input(&req(vec![msg(
            Some(serde_json::json!([
                {"type":"text","text":"hi"},
                {"type":"input_audio","input_audio":{"data":"AAA","format":"wav"}}
            ])),
            None,
        )])));
        match modality_unsupported_error("anthropic-messages") {
            crate::DriverError::Unsupported(m) => {
                assert!(m.starts_with("modality_unsupported"), "{m}");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// MENDELEVIUM_V1 D8(MD-G3):视频输入判据三形态 + 稳定错误前缀。
    #[test]
    fn mendelevium_video_input_detection() {
        let msg = |content: Value| Message {
            role: Role::User,
            content: Some(content),
            name: None,
            tool_call_id: None,
            tool_calls: None,
            refusal: None,
            audio: None,
            function_call: None,
            extra: Value::Null,
        };
        let req = |messages: Vec<Message>| UnifiedRequest {
            thinking_param: Default::default(),
            messages,
            ..UnifiedRequest::default()
        };
        assert!(!has_video_input(&req(vec![msg(serde_json::json!("hi"))])));
        assert!(!has_video_input(&req(vec![msg(serde_json::json!([
            {"type":"input_audio","input_audio":{"data":"AAA","format":"wav"}}
        ]))])));
        for ty in ["input_video", "video_url", "video"] {
            assert!(
                has_video_input(&req(vec![msg(serde_json::json!([
                    {"type": ty, "video_url": {"url": "data:video/mp4;base64,AAA"}}
                ]))])),
                "{ty}"
            );
        }
        match video_unsupported_error("anthropic-messages") {
            crate::DriverError::Unsupported(m) => {
                assert!(m.starts_with("modality_unsupported"), "{m}");
                assert!(m.contains("video"), "{m}");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn unified_request_from_chat_request_maps_fields() {
        let wire: openai::ChatCompletionRequest = serde_json::from_value(serde_json::json!({
            "model": "my-gpt-4",
            "messages": [
                {"role": "user", "content": "hi", "name": "alice"},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "f", "arguments": "{}"}}
                ]},
                {"role": "tool", "content": "ok", "tool_call_id": "call_1"},
            ],
            "max_completion_tokens": 100,
            "temperature": 0.7,
            "tools": [{"type": "function", "function": {"name": "f", "parameters": {"type": "object"}}}],
            "function_call": "auto",
        }))
        .unwrap();

        let unified = UnifiedRequest::from_chat_request(&wire).unwrap();
        assert_eq!(unified.max_tokens, Some(100));
        assert_eq!(unified.temperature, Some(0.7));
        assert_eq!(unified.messages.len(), 3);
        assert_eq!(unified.messages[0].name.as_deref(), Some("alice"));
        // assistant 的 content 为 null 时保持 null(官方语义,不能省略)
        let json = serde_json::to_value(&unified.messages[1]).unwrap();
        assert!(json.get("content").is_some());
        assert!(json["content"].is_null());
        assert_eq!(unified.messages[2].tool_call_id.as_deref(), Some("call_1"));
        // 未识别参数经 extra 透传
        assert_eq!(unified.extra["function_call"], "auto");
    }

    /// POLISH_V1 T1.4:extra flatten 序列化行为固化。
    /// 线格式契约:驱动把 UnifiedRequest 整体序列化为上游请求体,
    /// ① 未识别参数必须展开为顶层键(flatten 语义),不得出现 `"extra"` 包装键;
    /// ② 无未识别参数时,请求体中不得出现任何 `"extra"` 键(严格上游会拒收未知字段)。
    #[test]
    fn unified_request_extra_wire_shape() {
        // ② 默认构造(extra = Value::Null)不得上线 "extra" 键
        let empty = UnifiedRequest {
            thinking_param: Default::default(),
            echo_model: None,
            model: "m".into(),
            ..Default::default()
        };
        let v = serde_json::to_value(&empty).unwrap();
        assert!(
            v.get("extra").is_none(),
            "null extra must not serialize into the wire body, got: {v}"
        );

        // ① 有未识别参数时展开为顶层键,且无 "extra" 包装键
        let wire: openai::ChatCompletionRequest = serde_json::from_value(serde_json::json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "function_call": "auto"
        }))
        .unwrap();
        let unified = UnifiedRequest::from_chat_request(&wire).unwrap();
        let v = serde_json::to_value(&unified).unwrap();
        assert_eq!(v["function_call"], "auto");
        assert!(
            v.get("extra").is_none(),
            "flatten must expand extra, got: {v}"
        );
    }

    #[test]
    fn physical_model_base_url_override() {
        let pm = PhysicalModel {
            id: 1,
            vendor_name: "custom".into(),
            name: "gpt-4o".into(),
            config: serde_json::json!({"base_url": "https://example.com/v1"}),
        };
        assert_eq!(pm.base_url_override(), Some("https://example.com/v1"));
    }

    #[test]
    fn usage_slot_record_take() {
        let slot = UsageSlot::default();
        assert!(slot.take().is_none());
        slot.record(StreamUsage {
            prompt_tokens: 3,
            completion_tokens: 5,
            cached_tokens: 2,
            cache_write_tokens: 0,
            cache_write_1h_tokens: 0,
            reasoning_tokens: 0,
            estimated: false,
        });
        let u = slot.take().unwrap();
        assert_eq!(u.prompt_tokens + u.completion_tokens, 8);
        assert_eq!(u.cached_tokens, 2);
        assert!(slot.take().is_none());
    }

    /// PORTAL_V1 T2.1:图片响应计量旁路(usage 双命名兼容;GRANITE_V1 D1
    /// 张数口径退役,仅 token usage)。
    #[test]
    fn images_response_metering_bypass() {
        let resp = UnifiedImagesResponse::from_envelope(
            serde_json::json!({
                "created": 9,
                "data": [{"url": "a"}, {"url": "b"}, {"url": "c"}],
                "usage": {"input_tokens": 10, "output_tokens": 0, "total_tokens": 10}
            }),
            None,
        );
        let usage = resp.usage.unwrap();
        assert_eq!((usage.prompt_tokens, usage.completion_tokens), (10, 0));
        // data 缺失不影响 usage 提取(张数概念已退役)
        let resp = UnifiedImagesResponse::from_envelope(serde_json::json!({"created": 1}), None);
        assert!(resp.usage.is_none());
        // 聚合商命名
        let resp = UnifiedImagesResponse::from_envelope(
            serde_json::json!({"data": [{}], "usage": {"prompt_tokens": 4, "completion_tokens": 0}}),
            None,
        );
        assert_eq!(resp.usage.unwrap().prompt_tokens, 4);
    }

    /// FULL_V1 T1.1:官方参数命名面 wire → unified → wire 逐字段无损往返。
    #[test]
    fn unified_request_roundtrips_full_official_parameter_surface() {
        let wire_json = serde_json::json!({
            "model": "my-gpt-4",
            "messages": [{"role": "user", "content": "hi"}],
            "stream": true,
            "stream_options": {"include_usage": true},
            "temperature": 0.7,
            "top_p": 0.9,
            "n": 2,
            "stop": ["END"],
            "max_completion_tokens": 128,
            "presence_penalty": 0.1,
            "frequency_penalty": 0.2,
            "logit_bias": {"50256": -100},
            "user": "u-1",
            "seed": 42,
            "logprobs": true,
            "top_logprobs": 5,
            "response_format": {"type": "json_object"},
            "tools": [{"type": "function", "function": {"name": "f", "parameters": {"type": "object"}}}],
            "tool_choice": "auto",
            "parallel_tool_calls": false,
            "modalities": ["text"],
            "audio": {"voice": "alloy"},
            "reasoning_effort": "medium",
            "service_tier": "auto",
            "web_search_options": {"search_context_size": "low"},
            "prediction": {"type": "content", "content": "static"},
            "verbosity": "low",
            "store": false,
            "metadata": {"k": "v"},
        });
        let wire: openai::ChatCompletionRequest =
            serde_json::from_value(wire_json.clone()).unwrap();
        let unified = UnifiedRequest::from_chat_request(&wire).unwrap();
        let back = serde_json::to_value(&unified).unwrap();
        // 浮点字段为 wire 层 f32 语义,经 Number(f64) 比较需带容差
        const FLOAT_FIELDS: &[&str] = &[
            "temperature",
            "top_p",
            "presence_penalty",
            "frequency_penalty",
        ];
        for (k, v) in wire_json.as_object().unwrap() {
            if k == "max_completion_tokens" {
                // wire 别名统一为 max_tokens
                assert_eq!(back["max_tokens"], *v);
                continue;
            }
            if FLOAT_FIELDS.contains(&k.as_str()) {
                let a = back.get(k).and_then(Value::as_f64).unwrap_or(f64::NAN);
                assert!(
                    (a - v.as_f64().unwrap()).abs() < 1e-6,
                    "field `{k}` lost in roundtrip: {a}"
                );
                continue;
            }
            assert_eq!(back.get(k), Some(v), "field `{k}` lost in roundtrip");
        }
    }
}
