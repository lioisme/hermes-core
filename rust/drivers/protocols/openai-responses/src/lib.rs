//! OpenAI Responses API 驱动(FULL_V1 §5.3,BP §5.1 "其他驱动"的第三实现)。
//!
//! 把统一请求(Chat Completions 方言)翻译为上游 `POST {base}/responses`,
//! 并把 Responses 的 JSON 响应与 SSE 事件流翻译回 OpenAI 形态,使网关对外
//! 契约保持 BP §9 不变(D2)。纯协议适配:无计费/日志/权限逻辑(BP §5)。
//!
//! 映射决策以 `TASK_DOC_FULL_V1` §5.3 映射表为准:可映射参数一一对应;
//! Responses 无对应物的参数按 D6 处置(不发送 + `tracing::debug!` 登记)。
//! `user`/`metadata`/`service_tier`/`text.format`/`text.verbosity`/`reasoning.effort`
//! 的上游接受度经 agnes 探测实证(附录 A)。

pub mod ingress;

use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use hermes_core_drivers::fault::{self, MESSAGE_UPSTREAM_ERROR_FALLBACK};
use hermes_core_drivers::wire::openai::ApiError;
use hermes_core_drivers::wire::{
    estimated_completion_tokens, upstream_request_id_of, ImagesGenerationRequest, Message,
    PhysicalModel, Role, StreamHandle, StreamUsage, UnifiedImagesResponse, UnifiedRequest,
    UnifiedResponse, UsageSlot,
};
use hermes_core_drivers::{
    egress_scaffold_path, ChannelCredential, Driver, DriverCapabilities, DriverError,
    DriverManifest, EgressOp, Protocol, UpstreamModel,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const DRIVER_NAME: &str = "openai-responses-scaffold";

// RECTIFY_V3 D9:协议脚手架清单(不注册;vendor 驱动是唯一注册入口)
static PROTOCOL_MANIFEST: DriverManifest = DriverManifest {
    driver_type: hermes_core_drivers::DriverType::OpenApi,
    // YTTRIUM_V1 D1.5(V235):零业务码声明(缺省形态;触发条件 = 生产证据成簇)
    error_signals: None,
    tags: &[],
    website: None,
    name: "openai-responses-scaffold",
    display_name: "OpenAI Responses Scaffold",
    description: "protocol scaffold (not registered)",
    account_kinds: &[],
    // NOVA_V1 D4:诚实声明(脚手架 wire 方言;转换链路集成测试依赖有效集派生)
    protocols: &[hermes_core_drivers::Protocol::OpenAiResponses],
    form_schema: &[],
    ignored_config_keys: &[],
    // CRAFT_V1 D1:协议脚手架不注册、非内置厂商
    built_in: None,
    // FORGE_V1 D1/D2/D4:脚手架无厂商语义
    default_account_kind: None,
    default_config: &[],
    credential_schema: &[],
    egress_proxy_allowed: false,
    user_agent_policy: hermes_core_drivers::UserAgentPolicy::Driver,
    icon_key: None,
    client_envelope: None,
    // FOUNDRY_V1 D3:响应信封声明位(缺省 = 零改写)
    response_envelope: None,
    // KRYPTON_V1 D4:凭据获取形态(脚手架无厂商语义,缺省 = 手贴 API Key)
    credential_acquisition: &[hermes_core_drivers::CredentialAcquisition::ApiKey],
    // HAFNIUM_V1 D4:出站传输档(缺省 = 共享缺省 client)
    transport: None,
};
pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

pub struct ResponsesDriver {
    client: reqwest::Client,
}

impl ResponsesDriver {
    /// BOHRIUM_V1 D5(令⑤,契约 §B1-4/V-BH4):出站客户端解析 —— 同
    /// `OpenAIDriver::client_for`(凭据代理 → 工厂;失败/无代理 = 直连)。
    fn client_for(&self, credential: &hermes_core_drivers::ChannelCredential) -> reqwest::Client {
        match &credential.proxy_url {
            Some(url) => match hermes_core_drivers::proxy::client_for(url, false) {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!(error = %e, "proxy client build failed; falling back to direct");
                    self.client.clone()
                }
            },
            None => self.client.clone(),
        }
    }
}

impl std::fmt::Debug for ResponsesDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResponsesDriver").finish_non_exhaustive()
    }
}

impl ResponsesDriver {
    /// 由网关装配层构造(无凭据;CHANNEL_V1 D2)。
    pub fn new(client: reqwest::Client) -> Self {
        Self { client }
    }

    /// 接入点解析:模型 config.base_url > 渠道 cred > 驱动默认。
    fn base_url(&self, credential: &ChannelCredential, physical_model: &PhysicalModel) -> String {
        let from_cred = credential.base_url.trim();
        physical_model
            .base_url_override()
            .filter(|s| !s.trim().is_empty())
            .or(if from_cred.is_empty() {
                None
            } else {
                Some(from_cred)
            })
            .unwrap_or(DEFAULT_BASE_URL)
            .trim()
            .trim_end_matches('/')
            .to_string()
    }

    /// VELUM_V1 D3:出站挂载点**唯一拼接位**,`pub` = 厂商侧腿路径矩阵测试
    /// 可在数据所在 crate 断言(协议层零厂商名不变)。
    pub fn endpoint(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
    ) -> String {
        // UNTRITRIUM 批3R(Q7):脚手架路径取自 RC 单源。
        format!(
            "{}/{}",
            self.base_url(credential, physical_model),
            egress_scaffold_path(
                Protocol::OpenAiResponses,
                EgressOp::Chat,
                &physical_model.name,
                false,
            )
        )
    }

    async fn upstream_error(resp: reqwest::Response) -> DriverError {
        let status = resp.status().as_u16();
        let rid = upstream_request_id_of(resp.headers());
        let retry_after = hermes_core_drivers::fault::parse_retry_after(
            resp.headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok()),
        );
        // UNQUADPENTIUM_V1 令⑦:错误体同样限额读取。
        let body = hermes_core_drivers::read_capped_body(resp)
            .await
            .map(|b| b.to_vec())
            .unwrap_or_default();
        parse_upstream_error(status, &body, rid, retry_after)
    }
}

/// 解析上游错误信封(OpenAI 形态);非 JSON 时降级为 server_error。
fn parse_upstream_error(
    status: u16,
    body: &[u8],
    request_id: Option<String>,
    retry_after: Option<u32>,
) -> DriverError {
    // CADMIUM_V1 R6(V142 / 审计 V-008):非信封体与「信封在但 message 空白」都
    // **不得**把上游原文当本方言的 message —— 生产实证 131 条 FastAPI 形
    // `{"detail":{…}}`、4 条反代 HTML 页、15 条空 message 全部直穿过。
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return fault::unrecognized_envelope(status, body, None, request_id, retry_after);
    };
    let Some(err) = v.get("error") else {
        return fault::unrecognized_envelope(status, body, Some(v), request_id, retry_after);
    };
    if err.is_string() {
        let text = err.as_str().unwrap_or_default().trim();
        return DriverError::Upstream {
            status,
            message: if text.is_empty() {
                MESSAGE_UPSTREAM_ERROR_FALLBACK.to_string()
            } else {
                text.to_string()
            },
            error_type: "api_error".to_string(),
            param: None,
            code: None,
            raw_error: None,
            request_id: request_id.map(Box::new),
            retry_after,
        };
    }
    DriverError::Upstream {
        status,
        message: fault::envelope_message(err, "message"),
        error_type: err
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("api_error")
            .to_string(),
        param: err
            .get("param")
            .and_then(Value::as_str)
            .map(str::to_string)
            .map(|s| s.into_boxed_str()),
        code: err.get("code").and_then(Value::as_str).map(str::to_string),
        raw_error: Some(Box::new(err.clone())),
        request_id: request_id.map(Box::new),
        retry_after,
    }
}

/// 脱敏:reqwest 错误 Display 可能含上游 URL,仅返回分类。
fn describe_err(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "request timed out".into()
    } else if e.is_connect() {
        "connection failed".into()
    } else if e.is_request() {
        "invalid request".into()
    } else {
        "transport error".into()
    }
}

// ─── 请求翻译:Chat Completions → Responses(FULL_V1 §5.3 请求映射表)───────

/// D6 处置登记:无对应物的参数不发送,debug 留痕。
fn d6_drop(param: &str, value: &Value) {
    tracing::debug!(
        param,
        dialect = "responses",
        "parameter has no upstream equivalent; dropped (D6)"
    );
    let _ = value;
}

/// 消息纯文本(string 或 text parts 数组)。
fn message_text(m: &Message) -> String {
    match m.content.as_ref() {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| {
                if matches!(
                    p.get("type").and_then(Value::as_str),
                    Some("text" | "input_text")
                ) {
                    p.get("text").and_then(Value::as_str)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// Chat content part → Responses input part(text/image_url;其余 D6)。
fn map_input_part(p: &Value) -> Option<Value> {
    match p.get("type").and_then(Value::as_str) {
        Some("text" | "input_text") => {
            Some(json!({"type": "input_text", "text": p.get("text").cloned()?}))
        }
        Some("input_image") => Some(p.clone()),
        // MENDELEVIUM_V1 D5/D8(令⑪):Responses 方言原生承载音频;视频部件
        // (厂商扩展)逐字保真交由上游裁决。
        Some("input_audio") | Some("audio") | Some("input_video") | Some("video_url") => {
            Some(p.clone())
        }
        // UNQUADSEPTIUM_V1 B-T3:`input_file` Responses 原生;`file`/Anthropic
        // `document` 归一为 input_file(url source 无 Responses 载体,验证层已拒)。
        Some("input_file") => Some(p.clone()),
        Some("file") => {
            let f = p.get("file")?;
            let mut item = json!({"type": "input_file", "file_data": f.get("file_data").cloned()?});
            if let Some(name) = f.get("filename") {
                item["filename"] = name.clone();
            }
            Some(item)
        }
        Some("document") => {
            let source = p.get("source")?;
            let data = source.get("data").and_then(Value::as_str)?;
            let mime = source
                .get("media_type")
                .and_then(Value::as_str)
                .unwrap_or("application/pdf");
            Some(json!({
                "type": "input_file",
                "file_data": format!("data:{mime};base64,{data}")
            }))
        }
        Some("image") => {
            let source = p.get("source")?;
            let url = match source.get("type").and_then(Value::as_str) {
                Some("url") => source.get("url").and_then(Value::as_str)?.to_string(),
                _ => {
                    let data = source.get("data").and_then(Value::as_str)?;
                    let mime = source
                        .get("media_type")
                        .and_then(Value::as_str)
                        .unwrap_or("image/png");
                    format!("data:{mime};base64,{data}")
                }
            };
            Some(json!({"type": "input_image", "image_url": url}))
        }
        Some("image_url") => {
            // Chat:`image_url` 为 `{url}` 对象(兼容字符串形态);
            // Responses:`input_image` 直接携带 url 字符串。
            let url = match p.get("image_url")? {
                Value::String(s) => json!(s),
                Value::Object(_) => p.pointer("/image_url/url").cloned()?,
                _ => return None,
            };
            let mut item = json!({"type": "input_image", "image_url": url});
            if let Some(d) = p.pointer("/image_url/detail").or_else(|| p.get("detail")) {
                item["detail"] = d.clone();
            }
            Some(item)
        }
        other => {
            tracing::debug!(
                part_type = other.unwrap_or("?"),
                "content part has no Responses equivalent; dropped (D6)"
            );
            None
        }
    }
}

fn message_blocks(m: &Message) -> Vec<Value> {
    match m.content.as_ref() {
        Some(Value::Array(parts)) => parts.clone(),
        Some(Value::String(s)) => vec![json!({"type": "text", "text": s})],
        _ => Vec::new(),
    }
}

/// Chat function tool → Responses 扁平 function tool;服务器工具按语义映射,
/// 其余类型 D6。
///
/// UNBITRIUM_V1 D3:canonical 服务器工具闭集 = `web_search`(由 Responses 原生
/// `web_search*` 与 Anthropic `web_search_*`、Gemini `googleSearch` 归一而来)。
fn map_tool(t: &Value) -> Option<Value> {
    let ty = t.get("type").and_then(Value::as_str);
    match ty {
        Some("function") => {}
        // 语义等价映射:Google 搜索 / Anthropic 搜索 → OpenAI 联网搜索。
        Some("web_search") | Some("google_search") => return Some(json!({"type": "web_search"})),
        // UNQUADSEPTIUM_V1 B-T3:code-execution 族 → Responses 原生 code_interpreter。
        Some(ty) if hermes_core_drivers::wire::compat::is_code_execution_tool(ty) => {
            return Some(json!({"type": "code_interpreter"}))
        }
        Some(other) => {
            d6_drop(&format!("tools[{other}]"), t);
            return None;
        }
        None => return None,
    }
    let f = t.get("function")?;
    let mut out = json!({
        "type": "function",
        "name": f.get("name").cloned().unwrap_or(Value::Null),
        "parameters": f.get("parameters").cloned().unwrap_or(json!({"type": "object"})),
    });
    if let Some(d) = f.get("description") {
        out["description"] = d.clone();
    }
    if let Some(s) = f.get("strict") {
        out["strict"] = s.clone();
    }
    Some(out)
}

/// Chat tool_choice → Responses tool_choice;不可映射返回 None(调用方 D6)。
fn map_tool_choice(tc: &Value) -> Option<Value> {
    match tc {
        Value::String(s) => match s.as_str() {
            "auto" | "none" | "required" => Some(json!(s)),
            _ => None,
        },
        Value::Object(_) => {
            match tc.get("type").and_then(Value::as_str) {
                Some("function") => Some(json!({
                    "type": "function",
                    "name": tc.pointer("/function/name").cloned()?,
                })),
                // UNBITRIUM_V1 D3:canonical 服务器工具选择 → Responses 同名。
                Some("web_search") | Some("google_search") => Some(json!({"type": "web_search"})),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Chat response_format → Responses text.format。
fn map_response_format(rf: &Value) -> Option<Value> {
    match rf.get("type").and_then(Value::as_str)? {
        "text" => Some(json!({"type": "text"})),
        "json_object" => Some(json!({"type": "json_object"})),
        "json_schema" => {
            let inner = rf.get("json_schema")?;
            Some(json!({
                "type": "json_schema",
                "name": inner.get("name").cloned().unwrap_or_else(|| json!("response_schema")),
                "schema": inner.get("schema").cloned().unwrap_or(json!({})),
                "strict": inner.get("strict").cloned().unwrap_or(json!(false)),
            }))
        }
        _ => None,
    }
}

/// UnifiedRequest → Responses 请求体(§5.3 请求映射表逐行实现)。
///
/// UNBITRIUM_V1 D2(业主令②③):`raw_body` 在场 = **同方言原生直传** ——
/// 只改写 `model`(invoker 已置物理锚)与流式位,其余键(store / include /
/// previous_response_id / text.format / truncation / 自定义工具…)逐字节保真。
/// 跨协议调用点已由 invoker 清空本字段,故此处不会把外方言私有键带进 Responses。
pub fn build_responses_body(req: &UnifiedRequest, stream: bool) -> Result<Value, DriverError> {
    if let Some(Value::Object(raw)) = req.raw_body.clone() {
        let mut body = Value::Object(raw);
        body["model"] = json!(req.model);
        if stream {
            body["stream"] = json!(true);
        }
        return Ok(body);
    }
    hermes_core_drivers::wire::compat::validate_content(
        req,
        hermes_core_drivers::Protocol::OpenAiResponses,
    )?;
    hermes_core_drivers::wire::compat::validate_tools(
        req,
        hermes_core_drivers::Protocol::OpenAiResponses,
    )?;
    let mut instructions: Vec<String> = Vec::new();
    let mut input: Vec<Value> = Vec::new();

    for m in &req.messages {
        if let Some(item) = m.extra.get("responses_item") {
            input.push(item.clone());
            continue;
        }
        match m.role {
            Role::System | Role::Developer => {
                let text = message_text(m);
                if !text.is_empty() {
                    instructions.push(text);
                }
            }
            Role::User => {
                let blocks = message_blocks(m);
                let mut user_parts: Vec<Value> = Vec::new();
                for b in blocks {
                    match b.get("type").and_then(Value::as_str) {
                        Some("tool_result") => {
                            let output = b.get("content").cloned().unwrap_or(Value::Null);
                            input.push(json!({
                                "type": "function_call_output",
                                "call_id": b.get("tool_use_id").cloned().unwrap_or(Value::Null),
                                "output": hermes_core_drivers::wire::compat::text_tool_result(&output, hermes_core_drivers::Protocol::OpenAiResponses)?,
                            }));
                        }
                        _ => {
                            if let Some(p) = map_input_part(&b) {
                                user_parts.push(p);
                            }
                        }
                    }
                }
                if user_parts.is_empty() {
                    let text = message_text(m);
                    if !text.is_empty() {
                        input.push(json!({"role": "user", "content": text}));
                    }
                } else {
                    input.push(json!({"role": "user", "content": user_parts}));
                }
            }
            Role::Assistant => {
                let blocks = message_blocks(m);
                let mut text = String::new();
                for b in &blocks {
                    if let Some(t) = b.get("text").and_then(Value::as_str) {
                        if b.get("type").and_then(Value::as_str) != Some("tool_use") {
                            text.push_str(t);
                        }
                    }
                }
                if text.is_empty() {
                    text = message_text(m);
                }
                if !text.is_empty() {
                    input.push(json!({"role": "assistant", "content": text}));
                }
                if let Some(calls) = m.tool_calls.as_ref().and_then(Value::as_array) {
                    for call in calls {
                        input.push(json!({
                            "type": "function_call",
                            "call_id": call.get("id").cloned().unwrap_or(Value::Null),
                            "name": call.pointer("/function/name").cloned().unwrap_or(Value::Null),
                            "arguments": call
                                .pointer("/function/arguments")
                                .cloned()
                                .unwrap_or_else(|| json!("{}")),
                        }));
                    }
                }
                for b in &blocks {
                    if b.get("type").and_then(Value::as_str) == Some("tool_use") {
                        input.push(json!({
                            "type": "function_call",
                            "call_id": b.get("id").cloned().unwrap_or(Value::Null),
                            "name": b.get("name").cloned().unwrap_or(Value::Null),
                            "arguments": b.get("input").cloned().unwrap_or_else(|| json!({})).to_string(),
                        }));
                    }
                }
            }
            Role::Tool => {
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": m.tool_call_id.clone().unwrap_or_default(),
                    "output": hermes_core_drivers::wire::compat::text_tool_result(m.content.as_ref().unwrap_or(&Value::Null), hermes_core_drivers::Protocol::OpenAiResponses)?,
                }));
            }
        }
    }

    let mut body = Map::new();
    body.insert("model".into(), json!(req.model));
    body.insert("input".into(), Value::Array(input));
    if !instructions.is_empty() {
        body.insert("instructions".into(), json!(instructions.join("\n\n")));
    }
    if let Some(mt) = req.max_tokens {
        body.insert("max_output_tokens".into(), json!(mt));
    }
    if let Some(t) = req.temperature {
        body.insert("temperature".into(), json!(t));
    }
    if let Some(p) = req.top_p {
        body.insert("top_p".into(), json!(p));
    }
    if let Some(v) = req.parallel_tool_calls {
        body.insert("parallel_tool_calls".into(), json!(v));
    }
    // UNBITRIUM_V1 D3:思考档位预算优先(Anthropic budget / Gemini thinkingBudget
    // 跨来时按阈值降档),纯档位名归一(minimal/low/medium/high;xhigh/max → high)。
    // UNHEXHEXIUM_V1 W8(令⑤):驱动声明 Drop = 上游不接受思考,跨协议不得重建。
    let effort = if req.thinking_param == hermes_core_drivers::wire::ThinkingParam::Drop {
        None
    } else {
        req.reasoning_budget_tokens
            .map(|b| hermes_core_drivers::wire::reasoning_effort_from_budget(b).to_string())
            .or_else(|| {
                req.reasoning_effort
                    .as_deref()
                    .and_then(hermes_core_drivers::wire::normalize_reasoning_effort)
            })
    };
    if let Some(effort) = effort {
        body.insert("reasoning".into(), json!({"effort": effort}));
    }
    if let Some(u) = &req.user {
        body.insert("user".into(), json!(u));
    }
    if let Some(md) = &req.metadata {
        body.insert("metadata".into(), md.clone());
    }
    if let Some(st) = &req.service_tier {
        body.insert("service_tier".into(), json!(st));
    }
    // `text` 字段可能由 verbosity 与 response_format 共同写入,合并而非覆盖
    if let Some(v) = &req.verbosity {
        if v.is_string() {
            body.entry("text".to_string())
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .map(|o| o.insert("verbosity".into(), v.clone()));
        }
    }
    if let Some(rf) = &req.response_format {
        match map_response_format(rf) {
            Some(fmt) => {
                body.entry("text".to_string())
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .map(|o| o.insert("format".into(), fmt));
            }
            None => d6_drop("response_format", rf),
        }
    }
    if let Some(tools) = &req.tools {
        let mapped: Vec<Value> = tools.iter().filter_map(map_tool).collect();
        if !mapped.is_empty() {
            body.insert("tools".into(), json!(mapped));
        }
    }
    if let Some(tc) = &req.tool_choice {
        match map_tool_choice(tc) {
            Some(mapped) => {
                body.insert("tool_choice".into(), mapped);
            }
            None => d6_drop("tool_choice", tc),
        }
    }
    let mut preserved = Value::Object(body);
    hermes_core_drivers::wire::compat::preserve_extra(
        req,
        hermes_core_drivers::Protocol::OpenAiResponses,
        &mut preserved,
    );
    let mut body = preserved.as_object().unwrap().clone();
    // PLATINUM_V2 D7(AC-11):客户端自述会话 → prompt_cache_key(显式键优先;
    // 生成 UUID 永不上行)。Responses 腿声明支持该字段。
    if !body.contains_key("prompt_cache_key") {
        if let Some(sid) = req.session_id.as_deref() {
            body.insert("prompt_cache_key".into(), json!(sid));
        }
    }
    // Responses 默认 store=true;与网关无状态立场不符,默认显式关闭,客户端显式传值则尊重
    body.insert("store".into(), json!(req.store.unwrap_or(false)));
    if stream {
        body.insert("stream".into(), json!(true));
    }

    // PHOSPHORUS_V1:目标方言无对应位的**语义**字段显式拒绝,不静默丢。
    if req.n.is_some_and(|n| n > 1) {
        return Err(DriverError::Unsupported(
            "n>1 has no openai-responses equivalent".into(),
        ));
    }
    // T11:Responses wire 无 seed/penalties 字段 ⇒ 显式拒绝(与 logit_bias 同纪律);
    // 其余 D6 登记丢弃项(stop/stream_options/modalities 非 audio)保持登记丢弃。
    if req.seed.is_some() {
        return Err(DriverError::Unsupported(
            "seed has no openai-responses equivalent".into(),
        ));
    }
    if req.presence_penalty.is_some() {
        return Err(DriverError::Unsupported(
            "presence_penalty has no openai-responses equivalent".into(),
        ));
    }
    if req.frequency_penalty.is_some() {
        return Err(DriverError::Unsupported(
            "frequency_penalty has no openai-responses equivalent".into(),
        ));
    }
    if req.logit_bias.is_some()
        || req.logprobs == Some(true)
        || req.top_logprobs.is_some()
        || req.prediction.is_some()
    {
        return Err(DriverError::Unsupported(
            "logit_bias/logprobs/prediction have no openai-responses equivalent".into(),
        ));
    }
    if req.audio.is_some()
        || req
            .modalities
            .as_deref()
            .is_some_and(|m| m.iter().any(|s| s == "audio"))
    {
        return Err(DriverError::Unsupported(
            "audio output modalities have no openai-responses mapping".into(),
        ));
    }
    // D6 登记:Responses 无对应物的参数(§5.3 映射表末行)
    let dropped = [
        ("n", req.n.is_some()),
        ("stop", req.stop.is_some()),
        ("presence_penalty", req.presence_penalty.is_some()),
        ("frequency_penalty", req.frequency_penalty.is_some()),
        ("logit_bias", req.logit_bias.is_some()),
        ("seed", req.seed.is_some()),
        ("logprobs", req.logprobs.is_some()),
        ("top_logprobs", req.top_logprobs.is_some()),
        ("stream_options", req.stream_options.is_some()),
        ("modalities", req.modalities.is_some()),
        ("audio", req.audio.is_some()),
        ("prediction", req.prediction.is_some()),
    ];
    for (name, set) in dropped {
        if set {
            tracing::debug!(
                param = name,
                dialect = "responses",
                "parameter has no upstream equivalent; dropped (D6)"
            );
        }
    }

    let mut out = Value::Object(body);
    // PLATINUM_V2 D8:客户端私有参数(`_` 前缀)不进入上游方言。
    hermes_core_drivers::rectify::filter_private_params(&mut out, &[]);
    Ok(out)
}

// ─── 响应翻译:Responses → OpenAI 信封(§5.3 响应映射表)────────────────────

fn map_response_failure(v: &Value) -> DriverError {
    // 流体内终态(首字节后不可转移,P10):无响应头可读 ⇒ None(不猜)。
    DriverError::Upstream {
        status: 502,
        message: v
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("upstream response failed")
            .to_string(),
        error_type: "api_error".to_string(),
        param: None,
        code: v
            .pointer("/error/code")
            .and_then(Value::as_str)
            .map(str::to_string),
        raw_error: v.get("error").cloned().map(Box::new),
        // 流内 `response.failed` 事件体:无应答头可读(200 已建流)⇒ 不伪造。
        request_id: None,
        retry_after: None,
    }
}

/// Responses 响应 → UnifiedResponse(含完整 OpenAI chat.completion 信封)。
pub fn parse_responses_response(v: &Value) -> Result<UnifiedResponse, DriverError> {
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut refusal = String::new();
    let mut tool_calls: Vec<Value> = Vec::new();

    if let Some(items) = v.get("output").and_then(Value::as_array) {
        for item in items {
            match item.get("type").and_then(Value::as_str) {
                Some("message") => {
                    if let Some(parts) = item.get("content").and_then(Value::as_array) {
                        for p in parts {
                            match p.get("type").and_then(Value::as_str) {
                                Some("output_text") => text.push_str(
                                    p.get("text").and_then(Value::as_str).unwrap_or_default(),
                                ),
                                Some("refusal") => refusal.push_str(
                                    p.get("refusal").and_then(Value::as_str).unwrap_or_default(),
                                ),
                                _ => {}
                            }
                        }
                    }
                }
                Some("function_call") => {
                    tool_calls.push(json!({
                        "id": item.get("call_id").or_else(|| item.get("id")).cloned().unwrap_or(Value::Null),
                        "type": "function",
                        "function": {
                            "name": item.get("name").cloned().unwrap_or(Value::Null),
                            "arguments": item.get("arguments").cloned().unwrap_or_else(|| json!("{}")),
                        },
                    }));
                }
                Some("reasoning") => {
                    for key in ["summary", "content"] {
                        if let Some(parts) = item.get(key).and_then(Value::as_array) {
                            for p in parts {
                                if let Some(t) = p.get("text").and_then(Value::as_str) {
                                    if !reasoning.is_empty() {
                                        reasoning.push('\n');
                                    }
                                    reasoning.push_str(t);
                                }
                            }
                        }
                    }
                }
                other => {
                    if let Some(o) = other {
                        tracing::debug!(
                            item_type = o,
                            "output item not representable in chat envelope; skipped (D6)"
                        );
                    }
                }
            }
        }
    }

    let status = v
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("completed");
    let finish_reason = match v
        .pointer("/incomplete_details/reason")
        .and_then(Value::as_str)
    {
        Some("max_output_tokens") => Some("length".to_string()),
        Some("content_filter") => Some("content_filter".to_string()),
        Some(other) => {
            tracing::debug!(
                reason = other,
                "unmapped incomplete_details.reason; mapped to stop"
            );
            Some("stop".to_string())
        }
        None => {
            if status == "failed" {
                return Err(map_response_failure(v));
            }
            if !tool_calls.is_empty() {
                Some("tool_calls".to_string())
            } else {
                Some("stop".to_string())
            }
        }
    };

    let usage = v.get("usage");
    // 官方 Responses usage 命名为 input_tokens/output_tokens;部分 OpenAI 兼容
    // 聚合商(探测实证:agnes)按 chat 命名返回 prompt_tokens/completion_tokens。
    // 双形态兼容,官方优先(附录 A)。
    let prompt_tokens = usage
        .and_then(|u| u.get("input_tokens").or_else(|| u.get("prompt_tokens")))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let completion_tokens = usage
        .and_then(|u| {
            u.get("output_tokens")
                .or_else(|| u.get("completion_tokens"))
        })
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;

    // PLATINUM_V2 D8:内联思考块剥离(仅正文开头;未闭合不吞)。
    if reasoning.is_empty() {
        let (inline, rest) = hermes_core_drivers::rectify::split_leading_think_block(&text);
        if let Some(r) = inline {
            text = rest;
            reasoning = r;
        }
    }
    let mut message = json!({
        "role": "assistant",
        "content": if text.is_empty() { Value::Null } else { json!(text) },
    });
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    if !refusal.is_empty() {
        message["refusal"] = json!(refusal);
    }
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls);
    }

    let mut usage_out = json!({
        "prompt_tokens": prompt_tokens,
        "completion_tokens": completion_tokens,
        "total_tokens": prompt_tokens + completion_tokens,
    });
    if let Some(details) = usage.and_then(|u| u.get("output_tokens_details")) {
        usage_out["completion_tokens_details"] = details.clone();
    } else if let Some(rt) = usage.and_then(|u| u.get("reasoning_tokens")) {
        // 聚合商平铺形态:usage.reasoning_tokens
        if !rt.is_null() {
            usage_out["completion_tokens_details"] = json!({ "reasoning_tokens": rt });
        }
    }
    if let Some(details) = usage.and_then(|u| u.get("input_tokens_details")) {
        usage_out["prompt_tokens_details"] = details.clone();
    }

    let envelope = json!({
        "id": v.get("id").and_then(Value::as_str).unwrap_or("resp"),
        "object": "chat.completion",
        "created": v.get("created_at").and_then(Value::as_i64).unwrap_or(0),
        "model": v.get("model").and_then(Value::as_str).unwrap_or_default(),
        "choices": [{
            "index": 0,
            "message": message,
            "logprobs": Value::Null,
            "finish_reason": finish_reason,
        }],
        "usage": usage_out,
        "system_fingerprint": Value::Null,
    });

    let env_message = envelope
        .pointer("/choices/0/message")
        .cloned()
        .unwrap_or(Value::Null);
    Ok(UnifiedResponse {
        upstream_status: None,
        usage_estimated: v.get("usage").is_none_or(Value::is_null),
        content: env_message
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        prompt_tokens,
        completion_tokens,
        // PORTAL_V2 §5.3:缓存命中(Responses input_tokens_details.cached_tokens)
        cached_tokens: usage
            .and_then(|u| u.get("input_tokens_details"))
            .and_then(|d| d.get("cached_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        cache_write_tokens: usage
            .and_then(|u| u.get("input_tokens_details"))
            .and_then(|d| d.get("cache_write_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        cache_write_1h_tokens: 0,
        reasoning_tokens: usage
            .and_then(|u| u.get("output_tokens_details"))
            .and_then(|d| d.get("reasoning_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        finish_reason: envelope
            .pointer("/choices/0/finish_reason")
            .and_then(Value::as_str)
            .map(str::to_string),
        tool_calls: env_message.get("tool_calls").cloned(),
        envelope: Some(envelope),
        // UNBITRIUM_V1 D2:原生非流式直传体(入口方言 == 出站方言时网关原样回)。
        raw_envelope: Some(v.clone()),
        native_protocol: Some(hermes_core_drivers::Protocol::OpenAiResponses),
        // 由调用点在持有应答头时附着(纯信封解析器零染指)。
        upstream_request_id: None,
    })
}

// ─── SSE 翻译:Responses 事件流 → OpenAI chunk 流(§5.3 SSE 翻译表)──────────

/// Responses SSE 事件 → OpenAI chat.completion.chunk 的状态机。
#[derive(Debug, Default)]
pub struct ResponsesSseTranslator {
    msg_id: String,
    model: String,
    /// 跨方言时回显平台模型名(同方言直通不经本器)。
    echo_model: Option<String>,
    created: i64,
    /// TUNGSTEN_V1 D8:SSE 侧解析单源(多行 data join + CRLF 容忍)
    sse: hermes_core_drivers::sse::SseSideParser,
    prompt_tokens: u32,
    completion_tokens: u32,
    /// 缓存命中 tokens(PORTAL_V2 §5.3)
    cached_tokens: u32,
    cache_write_tokens: u32,
    reasoning_tokens: u32,
    started: bool,
    finished: bool,
    done: bool,
    failed: bool,
    /// 客户端是否显式请求 stream_options.include_usage(决定 usage 终帧)
    include_usage: bool,
    /// 输出项 index → chunk tool_calls index
    tool_index: BTreeMap<usize, usize>,
    next_tool_index: usize,
    has_tool_calls: bool,
    /// 文本/推理/工具参数增量字符数(上游无 usage 时估算回退,T1.4 同规则)
    out_chars: usize,
}

impl ResponsesSseTranslator {
    pub fn new(include_usage: bool) -> Self {
        Self {
            include_usage,
            ..Default::default()
        }
    }

    fn chunk(&self, delta: Value, finish: Option<String>) -> Value {
        json!({
            "id": self.msg_id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.echo_model.as_deref().unwrap_or(&self.model),
            "choices": [{
                "index": 0,
                "delta": delta,
                "logprobs": Value::Null,
                "finish_reason": finish,
            }],
        })
    }

    fn usage_frame(&self) -> Value {
        json!({
            "id": self.msg_id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.echo_model.as_deref().unwrap_or(&self.model),
            "choices": [],
            "usage": {
                "prompt_tokens": self.prompt_tokens,
                "completion_tokens": self.completion_tokens,
                "total_tokens": self.prompt_tokens + self.completion_tokens,
            },
        })
    }

    /// DELTA_DUAL_FORM:官方字符串 `delta` 与聚合商对象 `delta.text` 双形取文。
    fn delta_text_of(event: &Value) -> &str {
        match event.get("delta") {
            Some(Value::String(s)) => s.as_str(),
            other => other
                .and_then(|d| d.get("text"))
                .and_then(Value::as_str)
                .unwrap_or(""),
        }
    }

    /// 处理一个 `data:` JSON 事件,产出零或多个 OpenAI chunk(不含 [DONE])。
    pub fn push_event(&mut self, event: &Value) -> Vec<Value> {
        let mut out = Vec::new();
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "response.created" => {
                if let Some(resp) = event.get("response") {
                    self.msg_id = resp
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("resp_stream")
                        .to_string();
                    self.model = resp
                        .get("model")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    self.created = resp
                        .get("created_at")
                        .and_then(Value::as_f64)
                        .map(|f| f as i64)
                        .unwrap_or(0);
                }
                out.push(self.chunk(json!({"role": "assistant", "content": ""}), None));
                self.started = true;
            }
            "response.output_item.added" => {
                let item = event.get("item").cloned().unwrap_or(Value::Null);
                if item.get("type").and_then(Value::as_str) == Some("function_call") {
                    let out_index = event
                        .get("output_index")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize;
                    let ti = self.next_tool_index;
                    self.next_tool_index += 1;
                    self.tool_index.insert(out_index, ti);
                    self.has_tool_calls = true;
                    out.push(self.chunk(
                        json!({"tool_calls": [{
                            "index": ti,
                            "id": item.get("call_id").or_else(|| item.get("id")).cloned().unwrap_or(Value::Null),
                            "type": "function",
                            "function": {
                                "name": item.get("name").cloned().unwrap_or(Value::Null),
                                "arguments": "",
                            },
                        }]}),
                        None,
                    ));
                }
            }
            "response.output_text.delta" => {
                // DELTA_DUAL_FORM:官方 Responses 事件 `delta` 是**字符串**
                // (`{"type":"response.output_text.delta","delta":"…"}`);部分聚合
                // 商以 `{"delta":{"text":…}}` 对象形态发出。只认后者会让真实流
                // 恒空 ⇒ 首字哨不置位 ⇒ 客户端 502 `upstream_parse`
                // (UNBIQUADIUM D6 线验实证:主流上游走官方形态)。
                let text = Self::delta_text_of(event);
                if !text.is_empty() {
                    self.out_chars += text.chars().count();
                    out.push(self.chunk(json!({"content": text}), None));
                }
            }
            "response.reasoning_text.delta" | "response.reasoning_summary_text.delta" => {
                let text = Self::delta_text_of(event);
                if !text.is_empty() {
                    self.out_chars += text.chars().count();
                    out.push(self.chunk(json!({"reasoning_content": text}), None));
                }
            }
            "response.function_call_arguments.delta" => {
                let out_index = event
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                if let Some(ti) = self.tool_index.get(&out_index).copied() {
                    // DELTA_DUAL_FORM:官方 `delta` 为字符串;对象形 `{arguments}` 兼容。
                    let args = match event.get("delta") {
                        Some(Value::String(s)) => s.as_str(),
                        other => other
                            .and_then(|d| d.get("arguments"))
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                    };
                    self.out_chars += args.chars().count();
                    out.push(self.chunk(
                        json!({"tool_calls": [{
                            "index": ti,
                            "function": {"arguments": args},
                        }]}),
                        None,
                    ));
                }
            }
            "response.completed" | "response.incomplete" => {
                // WO-126 D6 改判:`response.incomplete` = OpenAI Responses 规范
                // **合法终态**(length / content_filter;moss nex 实测随 max_output_tokens
                // 触发),与 completed 同式收尾(usage 采集 + finish 映射同源),
                // 不再并入 failed —— 旧形态把它当失败 ⇒ 客户端收 error 帧且
                // 网关 502 `upstream_stream_incomplete`(真机 conformance E6 实证)。
                let resp = event.get("response").cloned().unwrap_or(Value::Null);
                self.absorb_usage(&resp);
                let finish = Some(self.finish_reason_of(&resp));
                out.push(self.chunk(json!({}), finish));
                if self.include_usage {
                    out.push(self.usage_frame());
                }
                self.finished = true;
                self.done = true;
            }
            "response.failed" => {
                self.failed = true;
                let err = event
                    .pointer("/response/error")
                    .cloned()
                    .unwrap_or(json!({}));
                out.push(json!({"error": err}));
                self.done = true;
            }
            "error" => {
                self.failed = true;
                out.push(json!({"error": event.get("error").cloned().unwrap_or(json!({}))}));
                self.done = true;
            }
            _ => {
                // output_item.done / output_text.done / content_part.* 等收尾事件:
                // chunk 流已逐 delta 产出,无需额外帧
            }
        }
        out
    }

    /// 终态 usage 采集(completed/incomplete 同式;双形态兼容:官方
    /// input/output_tokens,聚合商 prompt/completion_tokens;PORTAL_V2 §5.3 缓存旁路)。
    fn absorb_usage(&mut self, resp: &Value) {
        if let Some(u) = resp.get("usage") {
            self.prompt_tokens = u
                .get("input_tokens")
                .or_else(|| u.get("prompt_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            self.completion_tokens = u
                .get("output_tokens")
                .or_else(|| u.get("completion_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            self.cached_tokens = u
                .get("input_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            self.cache_write_tokens = u
                .get("input_tokens_details")
                .and_then(|d| d.get("cache_write_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            self.reasoning_tokens = u
                .get("output_tokens_details")
                .and_then(|d| d.get("reasoning_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
        }
    }

    /// finish_reason 映射(与 `parse_responses_response` 非流式同源:
    /// incomplete_details.reason → length/content_filter;tool_calls 优先)。
    fn finish_reason_of(&self, resp: &Value) -> String {
        match resp
            .pointer("/incomplete_details/reason")
            .and_then(Value::as_str)
        {
            Some("max_output_tokens") => "length".to_string(),
            Some("content_filter") => "content_filter".to_string(),
            _ if self.has_tool_calls => "tool_calls".to_string(),
            _ => "stop".to_string(),
        }
    }

    pub fn usage(&self) -> StreamUsage {
        // GALLIUM_V1 D13/V150:逐块落槽照走估算档(与 `finalize` 同式同源,
        // 单一估算函数)—— completion 仍为 0 而 out_chars > 0 = 上游确在产出,
        // 断连半途的槽位不得落 0(V1 用量零丢失);诚实位随槽位走。
        let estimated = self.completion_tokens == 0 && self.out_chars > 0;
        StreamUsage {
            prompt_tokens: self.prompt_tokens,
            completion_tokens: if estimated {
                estimated_completion_tokens(self.out_chars)
            } else {
                self.completion_tokens
            },
            cached_tokens: self.cached_tokens,
            cache_write_tokens: self.cache_write_tokens,
            cache_write_1h_tokens: 0,
            reasoning_tokens: self.reasoning_tokens,
            estimated,
        }
    }

    pub fn completed(&self) -> bool {
        self.done && self.finished && !self.failed
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    /// INDIUM_V1 D3(V212):是否已产出过内容(首个 delta 即真)—— 首字哨的
    /// 判据位由真正理解帧语义的翻译器持有,网关只消费置位事实、持自己的计时锚。
    pub fn has_content(&self) -> bool {
        self.out_chars > 0
    }

    /// 流结束但未收到 completed/incomplete:补 finish chunk 保证客户端收敛;
    /// 无 usage 时按增量字符估算(T1.4 规则)。
    pub fn finalize(&mut self) -> Vec<Value> {
        if !self.completed() {
            return Vec::new();
        }
        let mut out = Vec::new();
        if self.started && !self.finished {
            out.push(self.chunk(json!({}), Some("stop".into())));
            if self.include_usage {
                if self.completion_tokens == 0 && self.out_chars > 0 {
                    self.completion_tokens = estimated_completion_tokens(self.out_chars);
                }
                out.push(self.usage_frame());
            }
        }
        out
    }

    /// 处理一条 SSE 原始行(含结尾换行),产出零或多个 OpenAI chunk 的 SSE 帧。
    /// TUNGSTEN_V1 D8:载荷提取走单源解析器 —— record 在空行终结(多行 data
    /// join / CRLF 容忍);事件相对旧逐行形态晚一个空行交付,SSE 语义等价。
    pub fn feed_line(&mut self, raw: &[u8]) -> Vec<Bytes> {
        let Some(payload) = self.sse.line(raw) else {
            return Vec::new();
        };
        self.push_payload(&payload.data)
    }

    /// 流尾冲刷:未以空行收尾的挂起 record 按 EOF 交付(上游断流容忍)。
    pub fn finish_frames(&mut self) -> Vec<Bytes> {
        match self.sse.finish() {
            Some(payload) => self.push_payload(&payload.data),
            None => Vec::new(),
        }
    }

    fn push_payload(&mut self, payload: &str) -> Vec<Bytes> {
        let payload = payload.trim();
        if payload.is_empty() || payload == "[DONE]" {
            return Vec::new();
        }
        let Ok(event) = serde_json::from_str::<Value>(payload) else {
            return Vec::new();
        };
        self.push_event(&event)
            .into_iter()
            .map(|chunk| Bytes::from(format!("data: {chunk}\n\n")))
            .collect()
    }

    /// finalize 的 SSE 帧形态。
    pub fn finalize_frames(&mut self) -> Vec<Bytes> {
        self.finalize()
            .into_iter()
            .map(|chunk| Bytes::from(format!("data: {chunk}\n\n")))
            .collect()
    }
}

#[async_trait]
impl Driver for ResponsesDriver {
    fn name(&self) -> &str {
        DRIVER_NAME
    }

    fn manifest(&self) -> &'static DriverManifest {
        &PROTOCOL_MANIFEST
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            list_models: true,
            query_balance: false,
        }
    }

    async fn invoke(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &UnifiedRequest,
        egress: hermes_core_drivers::Protocol,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<UnifiedResponse, DriverError> {
        let effective = hermes_core_drivers::wire::request_for_egress(request, egress, policy);
        let request = effective.as_ref();
        // MENDELEVIUM_V1 D8(MD-G3):Responses wire 无视频部件 —— 显式 422。
        if hermes_core_drivers::wire::has_video_input(request) {
            return Err(hermes_core_drivers::wire::video_unsupported_error(
                "openai-responses",
            ));
        }
        let body = build_responses_body(request, false)?;
        let url = hermes_core_drivers::with_forwarded_query(
            &self.endpoint(credential, physical_model),
            policy,
            policy
                .ingress
                .is_none_or(|p| p == hermes_core_drivers::Protocol::OpenAiResponses),
        );
        // FOUNDRY_V1 D9-G1:鉴权唯一入口收口 —— 此前直取 `api_key` 拼 Bearer,
        // 任何声明签名(`SigningSpec::Hmac`/`Custom`)的厂商走 responses 腿会被
        // **静默漏签**;现与 completions 同经 `sign_outbound` 单点。
        // signing=None ⇒ 产出 `RequestAuth::Bearer(api_key)`,逐字节等价旧行为。
        let signed = credential.sign_outbound("POST", &url, "", body.to_string().into_bytes())?;
        let final_url = signed.authed_url(&url);
        let auth = signed.auth;
        let final_body = signed.body;
        let builder = auth.apply(
            credential.apply_user_agent(
                self.client_for(credential)
                    .post(final_url)
                    .timeout(policy.request),
            ),
        );
        let builder = hermes_core_drivers::apply_forwarded_headers(builder, policy);
        let resp = builder
            .header("content-type", "application/json")
            // CRAFT_V1 D4:附加头统一三腿生效(vendor_config.headers)
            .headers(credential.extra_header_map())
            .body(final_body)
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_err(&e)))?;
        if !resp.status().is_success() {
            return Err(Self::upstream_error(resp).await);
        }
        let actual_status = resp.status().as_u16();
        let upstream_request_id = upstream_request_id_of(resp.headers());
        let bytes = hermes_core_drivers::read_capped_body(resp).await?;
        let v: Value = serde_json::from_slice(&bytes)
            .map_err(|_| DriverError::ParseResponse("invalid json response".into()))?;
        // 追踪单号 = 传输层事实 ⇒ 在持有应答头的调用点附着;信封本体零染指
        // (V10 直传:`envelope` 会被重建为客户端可见响应体,塞键即泄漏)。
        let mut out = parse_responses_response(&v)?;
        out.upstream_status = Some(actual_status);
        out.upstream_request_id = upstream_request_id;
        Ok(out)
    }

    async fn invoke_stream(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &UnifiedRequest,
        egress: hermes_core_drivers::Protocol,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<StreamHandle, DriverError> {
        let effective = hermes_core_drivers::wire::request_for_egress(request, egress, policy);
        let request = effective.as_ref();
        // MENDELEVIUM_V1 D8(MD-G3):Responses wire 无视频部件 —— 显式 422。
        if hermes_core_drivers::wire::has_video_input(request) {
            return Err(hermes_core_drivers::wire::video_unsupported_error(
                "openai-responses",
            ));
        }
        let body = build_responses_body(request, true)?;
        let url = hermes_core_drivers::with_forwarded_query(
            &self.endpoint(credential, physical_model),
            policy,
            policy
                .ingress
                .is_none_or(|p| p == hermes_core_drivers::Protocol::OpenAiResponses),
        );
        // FOUNDRY_V1 D9-G1:流式腿同经鉴权单点(与非流式一致)
        let signed = credential.sign_outbound("POST", &url, "", body.to_string().into_bytes())?;
        let final_url = signed.authed_url(&url);
        let auth = signed.auth;
        let final_body = signed.body;
        let builder =
            auth.apply(credential.apply_user_agent(self.client_for(credential).post(final_url)));
        let builder = hermes_core_drivers::apply_forwarded_headers(builder, policy);
        let resp = builder
            .header("content-type", "application/json")
            // CRAFT_V1 D4:附加头统一三腿生效(vendor_config.headers)
            .headers(credential.extra_header_map())
            .body(final_body)
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_err(&e)))?;
        if !resp.status().is_success() {
            return Err(Self::upstream_error(resp).await);
        }
        let status = resp.status().as_u16();
        let upstream_request_id = upstream_request_id_of(resp.headers());
        let slot = UsageSlot::default();
        let usage_out = slot.clone();
        let include_usage = request
            .stream_options
            .as_ref()
            .and_then(|o| o.get("include_usage"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut bytes_stream = resp.bytes_stream();
        let mut pending: Vec<u8> = Vec::new();
        let mut tr = ResponsesSseTranslator::new(include_usage);
        // 跨方言流帧回显请求侧平台模型名;同方言直通不经本器。
        tr.echo_model = Some(
            request
                .echo_model
                .clone()
                .unwrap_or_else(|| request.model.clone()),
        );
        // INDIUM_V1 D3(V212):首字哨 = 翻译器见到首个内容 delta(与 out_chars
        // 判据同源);置位哨幂等,逐块检查零成本。
        let first_content = Arc::new(AtomicBool::new(false));
        let first_content_out = first_content.clone();
        // RHENIUM_V1 T1.1:入口即本方言 ⇒ 字节直通;侧解析器只取 usage/首字事实。
        let passthrough = policy.ingress == Some(egress);
        let body = async_stream::try_stream! {
            while let Some(chunk) = bytes_stream.next().await {
                let bytes = chunk.map_err(|e| {
                    ApiError::new(format!("upstream stream failed: {}", describe_err(&e)), "api_error")
                })?;
                pending.extend_from_slice(&bytes);
                if pending.len() > 1024 * 1024 {
                    Err(ApiError::new("upstream SSE line exceeds 1 MiB limit", "api_error")
                        .with_code("upstream_stream_too_large"))?;
                }
                while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = pending.drain(..=pos).collect();
                    let frames = tr.feed_line(&line);
                    if passthrough {
                        yield Bytes::from(line);
                    } else {
                        for frame in frames {
                            yield frame;
                        }
                    }
                    if tr.has_content() {
                        first_content_out.swap(true, Ordering::Relaxed);
                    }
                    if tr.is_done() && !passthrough {
                        break;
                    }
                }
                // CADMIUM_V1 R7(V1):usage **逐块落槽**,不得只在流收尾时写一次 ——
                // 上游半途断流时生成器经 `?` 直接退出,收尾那行永远跑不到,
                // 已到达的计量随错误一起蒸发(落账 cost=0 = 用量丢失)。
                usage_out.record(tr.usage());
                if tr.is_done() && !passthrough {
                    break;
                }
            }
            if !pending.is_empty() {
                let tail = std::mem::take(&mut pending);
                if passthrough {
                    yield Bytes::from(tail);
                } else {
                    for frame in tr.feed_line(&tail) {
                        yield frame;
                    }
                }
            }
            if !passthrough {
                for frame in tr.finish_frames() {
                    yield frame;
                }
                if !tr.completed() {
                    Err(ApiError::new("upstream ended without a successful terminal", "api_error").with_code("upstream_stream_incomplete"))?;
                }
                for frame in tr.finalize_frames() {
                    yield frame;
                }
                yield Bytes::from_static(b"data: [DONE]\n\n");
            }
            usage_out.record(tr.usage());
        };
        Ok(StreamHandle {
            status,
            body: Box::pin(body),
            usage: slot,
            upstream_request_id,
            first_content,
            passthrough: passthrough.then_some(hermes_core_drivers::Protocol::OpenAiResponses),
        })
    }

    async fn list_models(
        &self,
        credential: &ChannelCredential,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<Vec<UpstreamModel>, DriverError> {
        // Responses 驱动与 openai 驱动共享 /models 目录语义
        hermes_core_protocol_openai_completions::list_models_openai_compat(
            &self.client_for(credential),
            credential,
            DEFAULT_BASE_URL,
            policy,
        )
        .await
    }

    /// 图片生成(PORTAL_V1 §7.2):Images wire 与 chat dialect 无关,
    /// `POST {base}/images/generations` 纯透传,上游信封原样保真。
    async fn generate_images(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &ImagesGenerationRequest,
        _egress: hermes_core_drivers::Protocol,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<UnifiedImagesResponse, DriverError> {
        let mut body =
            serde_json::to_value(request).map_err(|e| DriverError::BuildRequest(e.to_string()))?;
        // 剔除 flatten 进 extra 的空对象痕迹
        if let Some(obj) = body.as_object_mut() {
            if obj.get("extra").map(Value::as_object) == Some(Some(&Map::new())) {
                obj.remove("extra");
            }
        }
        let url = format!(
            "{}/images/generations",
            self.base_url(credential, physical_model)
        );
        // FOUNDRY_V1 D9-G1:图片腿同经鉴权单点
        let payload =
            serde_json::to_vec(&body).map_err(|e| DriverError::BuildRequest(e.to_string()))?;
        let signed = credential.sign_outbound("POST", &url, "", payload)?;
        let final_url = signed.authed_url(&url);
        let auth = signed.auth;
        let builder = auth.apply(
            credential.apply_user_agent(
                self.client_for(credential)
                    .post(final_url)
                    .timeout(policy.request),
            ),
        );
        let builder = hermes_core_drivers::apply_forwarded_headers(builder, policy);
        let resp = builder
            .header("content-type", "application/json")
            // CRAFT_V1 D4:附加头统一三腿生效(vendor_config.headers)
            .headers(credential.extra_header_map())
            .body(signed.body)
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_err(&e)))?;
        if !resp.status().is_success() {
            return Err(Self::upstream_error(resp).await);
        }
        let actual_status = resp.status().as_u16();
        let upstream_request_id = upstream_request_id_of(resp.headers());
        let bytes = hermes_core_drivers::read_capped_body(resp).await?;
        let envelope: Value = serde_json::from_slice(&bytes)
            .map_err(|e| DriverError::ParseResponse(e.to_string()))?;
        Ok(
            UnifiedImagesResponse::from_envelope(envelope, upstream_request_id)
                .with_upstream_status(actual_status),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UNBIQUADIUM_V1 D6:官方 Responses SSE 的 `delta` 是**字符串** —— 只认
    /// 对象形 `{text}` 会让真实上游(实测)的流恒空,
    /// 触发网关首字哨失败 ⇒ 客户端 502 `upstream_parse`。本臂锁双形等价。
    #[test]
    fn output_text_delta_accepts_string_and_object_forms() {
        let mut tr = ResponsesSseTranslator::new(false);
        tr.push_event(&json!({"type": "response.created", "response": {"id": "resp_1", "model": "gpt-6.1-sol"}}));
        // 官方字符串形
        let frames = tr.push_event(&json!({"type": "response.output_text.delta", "delta": "he"}));
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!(frames[0]["choices"][0]["delta"]["content"], "he");
        // 聚合商对象形(历史兼容)
        let frames =
            tr.push_event(&json!({"type": "response.output_text.delta", "delta": {"text": "llo"}}));
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!(frames[0]["choices"][0]["delta"]["content"], "llo");
        assert!(tr.has_content());
        // function_call 参数双形同律
        tr.push_event(
            &json!({"type": "response.output_item.added", "output_index": 0,
            "item": {"type": "function_call", "id": "call_1", "call_id": "call_1", "name": "f"}}),
        );
        let frames = tr.push_event(&json!({"type": "response.function_call_arguments.delta",
            "output_index": 0, "delta": "{\"a\":1}"}));
        assert_eq!(
            frames[0]["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
            "{\"a\":1}"
        );
    }

    #[test]
    fn endpoint_uses_override_then_default() {
        let d = ResponsesDriver::new(reqwest::Client::new());
        let mut pm = PhysicalModel {
            id: 1,
            vendor_name: DRIVER_NAME.into(),
            name: "gpt-4o".into(),
            config: json!({}),
        };
        let mut cred = ChannelCredential::default();
        assert_eq!(
            d.endpoint(&cred, &pm),
            "https://api.openai.com/v1/responses"
        );
        pm.config = json!({"base_url": "https://apihub.agnes-ai.com/v1"});
        assert_eq!(
            d.endpoint(&cred, &pm),
            "https://apihub.agnes-ai.com/v1/responses"
        );
        // 模型 config 为空时回落渠道接入点
        pm.config = json!({});
        cred.base_url = "https://channel.example/v1".into();
        assert_eq!(
            d.endpoint(&cred, &pm),
            "https://channel.example/v1/responses"
        );
    }

    fn msg(role: Role, content: Value) -> Message {
        Message {
            role,
            content: Some(content),
            ..Default::default()
        }
    }

    #[test]
    fn body_maps_messages_tools_and_params() {
        let req = UnifiedRequest {
            thinking_param: Default::default(),
            echo_model: None,
            model: "gpt-5".into(),
            messages: vec![
                msg(Role::System, json!("be brief")),
                msg(Role::User, json!("weather?")),
                Message {
                    role: Role::Assistant,
                    content: Some(json!("")),
                    tool_calls: Some(json!([{
                        "id": "call_1", "type": "function",
                        "function": {"name": "get_weather", "arguments": "{\"city\":\"SF\"}"}
                    }])),
                    ..Default::default()
                },
                Message {
                    role: Role::Tool,
                    content: Some(json!("sunny")),
                    tool_call_id: Some("call_1".into()),
                    ..Default::default()
                },
            ],
            max_tokens: Some(256),
            temperature: Some(0.5),
            tools: Some(vec![json!({
                "type": "function",
                "function": {"name": "get_weather", "description": "w", "parameters": {"type": "object"}}
            })]),
            tool_choice: Some(json!({"type": "function", "function": {"name": "get_weather"}})),
            parallel_tool_calls: Some(false),
            reasoning_effort: Some("low".into()),
            user: Some("u-1".into()),
            metadata: Some(json!({"k": "v"})),
            service_tier: Some("auto".into()),
            verbosity: Some(json!("low")),
            ..Default::default()
        };
        let body = build_responses_body(&req, false).unwrap();
        assert_eq!(body["model"], "gpt-5");
        assert_eq!(body["instructions"], "be brief");
        assert_eq!(body["max_output_tokens"], 256);
        assert_eq!(body["temperature"], 0.5);
        assert_eq!(body["parallel_tool_calls"], false);
        assert_eq!(body["reasoning"]["effort"], "low");
        assert_eq!(body["user"], "u-1");
        assert_eq!(body["metadata"]["k"], "v");
        assert_eq!(body["service_tier"], "auto");
        assert_eq!(body["text"]["verbosity"], "low");
        assert_eq!(body["store"], false, "store 默认显式关闭");
        assert!(body.get("stream").is_none());
        // input items:message / function_call / function_call_output
        let input = body["input"].as_array().unwrap();
        assert_eq!(
            input[0],
            json!({"role": "user", "content": [{"type": "input_text", "text": "weather?"}]})
        );
        assert_eq!(input[1]["type"], "function_call");
        assert_eq!(input[1]["call_id"], "call_1");
        assert_eq!(input[1]["name"], "get_weather");
        // Responses function_call.arguments 为 JSON 字符串,原样透传
        assert_eq!(input[1]["arguments"], "{\"city\":\"SF\"}");
        assert_eq!(input[2]["type"], "function_call_output");
        assert_eq!(input[2]["call_id"], "call_1");
        assert_eq!(input[2]["output"], "sunny");
        // tools 扁平化 + tool_choice 映射
        assert_eq!(
            body["tools"][0],
            json!({
                "type": "function", "name": "get_weather", "description": "w",
                "parameters": {"type": "object"}
            })
        );
        assert_eq!(
            body["tool_choice"],
            json!({"type": "function", "name": "get_weather"})
        );
    }

    #[test]
    fn body_maps_response_format_and_merges_text_field() {
        let req = UnifiedRequest {
            thinking_param: Default::default(),
            echo_model: None,
            model: "gpt-5".into(),
            messages: vec![msg(Role::User, json!("hi"))],
            verbosity: Some(json!("low")),
            response_format: Some(json!({
                "type": "json_schema",
                "json_schema": {"name": "out", "schema": {"type": "object"}, "strict": true}
            })),
            ..Default::default()
        };
        let body = build_responses_body(&req, false).unwrap();
        // verbosity 与 format 合并进同一 text 对象,互不覆盖
        assert_eq!(body["text"]["verbosity"], "low");
        assert_eq!(body["text"]["format"]["type"], "json_schema");
        assert_eq!(body["text"]["format"]["name"], "out");
        assert_eq!(body["text"]["format"]["strict"], true);

        let req = UnifiedRequest {
            thinking_param: Default::default(),
            echo_model: None,
            model: "gpt-5".into(),
            messages: vec![msg(Role::User, json!("hi"))],
            response_format: Some(json!({"type": "json_object"})),
            ..Default::default()
        };
        let body = build_responses_body(&req, false).unwrap();
        assert_eq!(body["text"]["format"], json!({"type": "json_object"}));
    }

    #[test]
    #[allow(clippy::type_complexity)] // 测试用「字段名 + 设置闭包」表,别名不增加可读性
    fn body_drops_unmappable_params_d6() {
        // 非语义提示:登记后诚实丢弃,不失败。
        let mut req = UnifiedRequest {
            thinking_param: Default::default(),
            echo_model: None,
            model: "gpt-5".into(),
            messages: vec![msg(Role::User, json!("hi"))],
            stop: Some(json!(["END"])),
            stream_options: Some(json!({"include_usage": true})),
            modalities: Some(vec!["text".into()]),
            ..Default::default()
        };
        let body = build_responses_body(&req, false).unwrap();
        for key in ["stop", "stream_options", "modalities"] {
            assert!(body.get(key).is_none(), "D6 参数 `{key}` 不得发送");
        }
        // 语义字段:目标方言无位 ⇒ 显式拒绝,不静默丢。
        let cases: [(&str, fn(&mut UnifiedRequest)); 8] = [
            ("n", |r| r.n = Some(2)),
            ("logit_bias", |r| {
                r.logit_bias = Some(json!({"50256": -100}))
            }),
            ("logprobs", |r| r.logprobs = Some(true)),
            ("top_logprobs", |r| r.top_logprobs = Some(5)),
            ("audio", |r| r.audio = Some(json!({"voice": "alloy"}))),
            // T11:seed/penalties 在 Responses 无 wire 字段 ⇒ 显式拒绝。
            ("seed", |r| r.seed = Some(42)),
            ("presence_penalty", |r| r.presence_penalty = Some(0.1)),
            ("frequency_penalty", |r| r.frequency_penalty = Some(0.2)),
        ];
        for (name, set) in cases {
            set(&mut req);
            assert!(
                matches!(
                    build_responses_body(&req, false),
                    Err(DriverError::Unsupported(_))
                ),
                "`{name}` 必须显式拒绝"
            );
            set(&mut req);
        }
    }

    #[test]
    fn body_maps_multimodal_user_parts() {
        let req = UnifiedRequest {
            thinking_param: Default::default(),
            echo_model: None,
            model: "gpt-5".into(),
            messages: vec![Message {
                role: Role::User,
                content: Some(json!([
                    {"type": "text", "text": "what is this?"},
                    {"type": "image_url", "image_url": {"url": "https://x/img.png"}, "detail": "low"}
                ])),
                ..Default::default()
            }],
            ..Default::default()
        };
        let body = build_responses_body(&req, false).unwrap();
        let parts = body["input"][0]["content"].as_array().unwrap();
        assert_eq!(
            parts[0],
            json!({"type": "input_text", "text": "what is this?"})
        );
        assert_eq!(
            parts[1],
            json!({"type": "input_image", "image_url": "https://x/img.png", "detail": "low"})
        );
    }

    #[test]
    fn response_parses_text_tools_reasoning_and_usage_details() {
        let v = json!({
            "id": "resp_1", "object": "response", "created_at": 1717000000,
            "status": "completed", "model": "gpt-5",
            "output": [
                {"type": "reasoning", "summary": [{"type": "summary_text", "text": "thinking"}]},
                {"type": "message", "content": [{"type": "output_text", "text": "hello"}]},
                {"type": "function_call", "call_id": "call_1", "name": "f", "arguments": "{\"a\":1}"}
            ],
            "usage": {"input_tokens": 10, "output_tokens": 8,
                      "output_tokens_details": {"reasoning_tokens": 4},
                      "input_tokens_details": {"cached_tokens": 2}}
        });
        let resp = parse_responses_response(&v).unwrap();
        assert_eq!(resp.content, "hello");
        assert_eq!(resp.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(resp.cached_tokens, 2, "PORTAL_V2:缓存命中提取");
        assert_eq!(resp.total_tokens(), 18);
        let env = resp.envelope.unwrap();
        assert_eq!(env["object"], "chat.completion");
        assert_eq!(env["created"], 1717000000);
        assert_eq!(
            env["choices"][0]["message"]["reasoning_content"],
            "thinking"
        );
        assert_eq!(
            env["choices"][0]["message"]["tool_calls"][0]["id"],
            "call_1"
        );
        assert_eq!(
            env["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
            "{\"a\":1}"
        );
        assert_eq!(
            env["usage"]["completion_tokens_details"]["reasoning_tokens"],
            4
        );
        assert_eq!(env["usage"]["prompt_tokens_details"]["cached_tokens"], 2);
    }

    /// 聚合商 usage 形态(prompt/completion_tokens 平铺 + reasoning_tokens),探测实证(附录 A)。
    #[test]
    fn response_parses_aggregator_usage_shape() {
        let v = json!({
            "id": "resp_agg", "status": "completed", "model": "agnes",
            "output": [{"type": "message", "content": [{"type": "output_text", "text": "pong"}]}],
            "usage": {"prompt_tokens": 51, "completion_tokens": 18, "total_tokens": 69, "reasoning_tokens": 0}
        });
        let resp = parse_responses_response(&v).unwrap();
        assert_eq!(resp.prompt_tokens, 51);
        assert_eq!(resp.completion_tokens, 18);
        let env = resp.envelope.unwrap();
        assert_eq!(env["usage"]["total_tokens"], 69);
        assert_eq!(
            env["usage"]["completion_tokens_details"]["reasoning_tokens"],
            0
        );
    }

    #[test]
    fn response_incomplete_maps_to_length() {
        let v = json!({
            "id": "resp_2", "status": "incomplete", "model": "gpt-5",
            "incomplete_details": {"reason": "max_output_tokens"},
            "output": [{"type": "message", "content": [{"type": "output_text", "text": "partial"}]}],
            "usage": {"input_tokens": 5, "output_tokens": 16}
        });
        let resp = parse_responses_response(&v).unwrap();
        assert_eq!(resp.finish_reason.as_deref(), Some("length"));
        assert_eq!(resp.completion_tokens, 16);
    }

    fn translator_events() -> Vec<Value> {
        vec![
            json!({"type": "response.created", "response": {
                "id": "resp_9", "model": "gpt-5", "created_at": 1717000100.0
            }}),
            json!({"type": "response.output_text.delta", "delta": {"text": "he"}}),
            json!({"type": "response.reasoning_summary_text.delta", "delta": {"text": "hm"}}),
            json!({"type": "response.output_item.added", "output_index": 2,
                   "item": {"type": "function_call", "call_id": "call_1", "name": "f"}}),
            json!({"type": "response.function_call_arguments.delta",
                   "output_index": 2, "delta": {"arguments": "{\"a\":"}}),
            json!({"type": "response.completed", "response": {
                "id": "resp_9", "status": "completed",
                "usage": {"input_tokens": 7, "output_tokens": 3}
            }}),
        ]
    }

    #[test]
    fn sse_translator_produces_openai_chunks() {
        let mut tr = ResponsesSseTranslator::new(false);
        let mut frames = Vec::new();
        for e in translator_events() {
            frames.extend(tr.push_event(&e));
        }
        assert!(tr.finalize().is_empty(), "已完成流 finalize 不再补帧");
        let role = &frames[0];
        assert_eq!(role["object"], "chat.completion.chunk");
        assert_eq!(role["choices"][0]["delta"]["role"], "assistant");
        let mut it = frames.iter();
        assert!(it.any(|c| c["choices"][0]["delta"]["content"] == "he"));
        assert!(it.any(|c| c["choices"][0]["delta"]["reasoning_content"] == "hm"));
        // 工具调用:起始帧携带 id/name,参数帧按同一 index 增量
        let start = frames
            .iter()
            .find(|c| c.pointer("/choices/0/delta/tool_calls").is_some())
            .unwrap();
        assert_eq!(
            start
                .pointer("/choices/0/delta/tool_calls/0/index")
                .unwrap(),
            0
        );
        assert_eq!(
            start.pointer("/choices/0/delta/tool_calls/0/id").unwrap(),
            "call_1"
        );
        let args = frames
            .iter()
            .filter(|c| {
                c.pointer("/choices/0/delta/tool_calls/0/function/arguments")
                    .is_some()
                    && c.pointer("/choices/0/delta/tool_calls/0/function/name")
                        .is_none()
            })
            .collect::<Vec<_>>();
        assert_eq!(args.len(), 1);
        assert_eq!(
            args[0]
                .pointer("/choices/0/delta/tool_calls/0/index")
                .unwrap(),
            0
        );
        assert_eq!(
            args[0]
                .pointer("/choices/0/delta/tool_calls/0/function/arguments")
                .unwrap(),
            "{\"a\":"
        );
        // 收尾:finish chunk(fixture 含 function_call → tool_calls;无 usage 帧,因未请求 include_usage)
        let finish = frames.last().unwrap();
        assert_eq!(finish["choices"][0]["finish_reason"], "tool_calls");
        assert!(finish["choices"].as_array().unwrap().len() == 1);
        let u = tr.usage();
        assert_eq!((u.prompt_tokens, u.completion_tokens), (7, 3));
        assert!(tr.is_done());
    }

    #[test]
    fn sse_translator_emits_usage_frame_when_requested() {
        let mut tr = ResponsesSseTranslator::new(true);
        let mut frames = Vec::new();
        for e in translator_events() {
            frames.extend(tr.push_event(&e));
        }
        let last = frames.last().unwrap();
        assert!(
            last["choices"].as_array().unwrap().is_empty(),
            "usage 终帧 choices 为空"
        );
        assert_eq!(last["usage"]["total_tokens"], 10);
    }

    #[test]
    fn sse_translator_rejects_eof_without_completion_event() {
        let mut tr = ResponsesSseTranslator::new(true);
        tr.push_event(&json!({"type": "response.created", "response": {"id": "r", "model": "m"}}));
        tr.push_event(&json!({"type": "response.output_text.delta", "delta": {"text": "abcd"}}));
        let fin = tr.finalize();
        assert!(fin.is_empty());
        assert!(!tr.completed());
    }

    #[test]
    fn sse_translator_maps_incomplete_and_failure() {
        // WO-126 D6 改判:incomplete = 规范合法终态 ⇒ finish=length 帧 + usage 采集,
        // 收敛为 completed()(非 failed);failed 仍走 error 帧。
        let mut tr = ResponsesSseTranslator::new(false);
        tr.push_event(&json!({"type": "response.created", "response": {"id": "r"}}));
        let frames = tr.push_event(&json!({
            "type": "response.incomplete",
            "response": {"status": "incomplete", "incomplete_details": {"reason": "max_output_tokens"},
                         "usage": {"input_tokens": 1, "output_tokens": 2}}
        }));
        assert!(
            frames[0].get("error").is_none(),
            "incomplete 不得再落 error 帧"
        );
        assert_eq!(frames[0]["choices"][0]["finish_reason"], "length");
        let u = tr.usage();
        assert_eq!(u.completion_tokens, 2);
        assert!(tr.completed());

        let mut tr = ResponsesSseTranslator::new(false);
        tr.push_event(&json!({"type": "response.created", "response": {"id": "r"}}));
        let frames = tr.push_event(&json!({
            "type": "response.failed",
            "response": {"error": {"code": "server_error", "message": "boom"}}
        }));
        assert_eq!(frames[0]["error"]["message"], "boom");
        assert!(tr.is_done());
        assert!(!tr.completed());
    }
}
