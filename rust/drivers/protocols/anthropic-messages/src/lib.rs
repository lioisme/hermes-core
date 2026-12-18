//! Anthropic Messages API 驱动(BP §3.1 点名的第二驱动)。
//!
//! 纯协议适配:UnifiedRequest(OpenAI 方言)⇄ Anthropic messages 方言。
//! 无计费/日志逻辑(BP §5)。流式把 Anthropic SSE 事件重组为 OpenAI chunk 形态,
//! 保证网关侧透传与计费路径与 OpenAI 方言一致。

pub mod ingress;

use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use hermes_core_drivers::fault;
use hermes_core_drivers::wire::openai::ApiError;
use hermes_core_drivers::wire::upstream_request_id_of;
use hermes_core_drivers::wire::{
    estimated_completion_tokens, Message, PhysicalModel, Role, StreamHandle, StreamUsage,
    UnifiedRequest, UnifiedResponse, UsageSlot,
};
use hermes_core_drivers::{
    egress_scaffold_path, ChannelCredential, Driver, DriverCapabilities, DriverError,
    DriverManifest, EgressOp, Protocol, UpstreamModel,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const DRIVER_NAME: &str = "anthropic-messages-scaffold";

// RECTIFY_V3 D9:协议脚手架清单(不注册;vendor 驱动是唯一注册入口)
static PROTOCOL_MANIFEST: DriverManifest = DriverManifest {
    driver_type: hermes_core_drivers::DriverType::OpenApi,
    // YTTRIUM_V1 D1.5(V235):脚手架零业务码声明(缺省形态)
    error_signals: None,
    tags: &[],
    website: None,
    name: "anthropic-messages-scaffold",
    display_name: "Anthropic Messages Scaffold",
    description: "protocol scaffold (not registered)",
    account_kinds: &[],
    // NOVA_V1 D4:诚实声明(脚手架 wire 方言;转换链路集成测试依赖有效集派生)
    protocols: &[hermes_core_drivers::Protocol::AnthropicMessages],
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

/// 脱敏:reqwest 错误 Display 可能含上游 URL,仅返回分类
fn describe_err(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "request timed out".into()
    } else if e.is_connect() {
        "connection failed".into()
    } else {
        "transport error".into()
    }
}
pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
pub const ANTHROPIC_VERSION: &str = "2023-06-01";
const DEFAULT_MAX_TOKENS: u32 = 4096;

/// CRAFT_V1 D4:anthropic 出口腿鉴权风格。
/// * `XApiKey`(默认,现行为):`x-api-key: <key>` + `anthropic-version`;
/// * `Bearer`:`Authorization: Bearer <key>` + `anthropic-version`
///   (官方 Anthropic 兼容端点中以 Bearer 传递密钥的厂商采用该风格;具名先例
///   见厂商 crate 自注)。
///
/// 厂商级声明(构造期选定,零用户配置;custom 不受影响)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnthropicAuth {
    #[default]
    XApiKey,
    Bearer,
}

pub struct AnthropicDriver {
    client: reqwest::Client,
    auth: AnthropicAuth,
}

impl AnthropicDriver {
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

impl std::fmt::Debug for AnthropicDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnthropicDriver").finish_non_exhaustive()
    }
}

impl AnthropicDriver {
    /// 由网关装配层构造(无凭据;CHANNEL_V1 D2)。默认 x-api-key 风格
    /// (各厂商驱动现行为零变化)。
    pub fn new(client: reqwest::Client) -> Self {
        Self {
            client,
            auth: AnthropicAuth::default(),
        }
    }

    /// CRAFT_V1 D4:厂商按 manifest/兼容端点要求选择鉴权风格。
    pub fn new_with_auth(client: reqwest::Client, auth: AnthropicAuth) -> Self {
        Self { client, auth }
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
                Protocol::AnthropicMessages,
                EgressOp::Chat,
                &physical_model.name,
                false,
            )
        )
    }

    fn post(
        &self,
        credential: &ChannelCredential,
        url: String,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> reqwest::RequestBuilder {
        // CRAFT_V1 D4:附加头统一三腿生效(vendor_config.headers;会话头胜出
        // 由合并序保证);鉴权风格按厂商声明。RHENIUM_V1 T2.1:客户端
        // `anthropic-beta` 等协议头在此之后叠加,禁覆盖鉴权/content-type。
        let builder = credential
            .apply_user_agent(self.client_for(credential).post(url))
            .header("anthropic-version", ANTHROPIC_VERSION)
            .header("content-type", "application/json");
        let builder = match self.auth {
            AnthropicAuth::XApiKey => builder.header("x-api-key", &credential.api_key),
            AnthropicAuth::Bearer => builder.bearer_auth(&credential.api_key),
        };
        let builder = credential.apply_extra_headers(builder);
        hermes_core_drivers::apply_forwarded_headers(builder, policy)
    }

    /// VANTAGE_V1 D4:厂商信封强制流式而上游只收 `stream:true` 时,流式上行后
    /// **回聚为官方非流式 message 信封**,再交既有 `parse_anthropic_response`
    /// 单点解析(禁第二套 usage/内容解析路径);对客户端仍是标准非流式响应。
    async fn invoke_forced_stream(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        body: Value,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<UnifiedResponse, DriverError> {
        let url = hermes_core_drivers::with_forwarded_query(
            &self.endpoint(credential, physical_model),
            policy,
            policy
                .ingress
                .is_none_or(|p| p == hermes_core_drivers::Protocol::AnthropicMessages),
        );
        let resp = self
            .post(credential, url, policy)
            .timeout(policy.request)
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_err(&e)))?;
        if !resp.status().is_success() {
            return Err(AnthropicDriver::upstream_error(resp).await);
        }
        let actual_status = resp.status().as_u16();
        let rid = upstream_request_id_of(resp.headers());
        let mut bytes_stream = resp.bytes_stream();
        // TUNGSTEN_V1 D8:侧解析单源(多行 data join + CRLF 容忍;内部行切分)
        let mut sse = hermes_core_drivers::sse::SseSideParser::new();
        let mut events: Vec<Value> = Vec::new();
        while let Some(chunk) = bytes_stream.next().await {
            let bytes = chunk.map_err(|e| DriverError::transport(describe_err(&e)))?;
            for payload in sse.feed_bytes(&bytes) {
                if let Some(v) = event_json(&payload.data) {
                    events.push(v);
                }
            }
        }
        if let Some(payload) = sse.finish() {
            if let Some(v) = event_json(&payload.data) {
                events.push(v);
            }
        }
        // MEITNERIUM_V1 D4(M16 同律):流内错误事件判别**先于聚合** —— HTTP 200
        // 只是传输层弱判据;`type:"error"` 事件若放行会被聚合成空消息成功并按
        // 估算计费(GO/Anthropic 腿非流式主路径)。200-拒绝改判双先例:
        // 200 体呈错误形状 ⇒ 改标 502 进既有归域(候选换腿/失败行诚实落账)。
        if let Some(e) = anthropic_in_stream_error(&events, rid.clone()) {
            return Err(e);
        }
        if !events
            .iter()
            .any(|e| e.get("type").and_then(Value::as_str) == Some("message_stop"))
        {
            return Err(DriverError::ParseResponse(
                "upstream_stream_incomplete".into(),
            ));
        }
        let reliable = events.iter().any(|e| {
            e.get("usage").is_some_and(|v| !v.is_null())
                || e.pointer("/message/usage").is_some_and(|v| !v.is_null())
        });
        let mut out = parse_anthropic_response(&assemble_anthropic_message(events))?;
        out.usage_estimated = !reliable;
        out.upstream_status = Some(actual_status);
        out.upstream_request_id = rid;
        Ok(out)
    }

    fn get_models(&self, credential: &ChannelCredential, url: String) -> reqwest::RequestBuilder {
        let builder = credential
            .apply_user_agent(self.client_for(credential).get(url))
            .header("anthropic-version", ANTHROPIC_VERSION);
        let builder = match self.auth {
            AnthropicAuth::XApiKey => builder.header("x-api-key", &credential.api_key),
            AnthropicAuth::Bearer => builder.bearer_auth(&credential.api_key),
        };
        credential.apply_extra_headers(builder)
    }

    async fn upstream_error(resp: reqwest::Response) -> DriverError {
        let status = resp.status().as_u16();
        // 被拒时上游照样回追踪头(与另两腿同规;D1/V156)。
        let rid = upstream_request_id_of(resp.headers());
        let retry_after = hermes_core_drivers::fault::parse_retry_after(
            resp.headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok()),
        );
        let body = hermes_core_drivers::read_capped_body(resp)
            .await
            .unwrap_or_default();
        // CADMIUM_V1 R6(V142):与另两腿同规 —— 非信封体归域,原文进 detail。
        let fallback =
            || fault::unrecognized_envelope(status, &body, None, rid.clone(), retry_after);
        match serde_json::from_slice::<Value>(&body) {
            Ok(v) => {
                // 信封缺失(`{"detail":…}` 这类)不再伪造一句 "upstream error":
                // 与另两腿同规归域,原文进 detail(CADMIUM_V1 R6 / V142)。
                let Some(err) = v.get("error").cloned() else {
                    return fallback();
                };
                let _ = v;
                DriverError::Upstream {
                    status,
                    message: fault::envelope_message(&err, "message"),
                    error_type: err
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("api_error")
                        .to_string(),
                    param: None,
                    code: None,
                    raw_error: Some(Box::new(err)),
                    request_id: rid.clone().map(Box::new),
                    retry_after,
                }
            }
            Err(_) => fallback(),
        }
    }
}

/// UnifiedRequest → Anthropic messages 请求体。
/// system/developer 消息合并为顶层 `system`;tool 消息归入 user 的 tool_result。
/// 任意 canonical content → Anthropic content blocks(PLATINUM_V2 D5)。
///
/// * 已是 Anthropic 块(`text/image/tool_use/tool_result/thinking`)原样保留;
/// * OpenAI `text` / Responses `input_text` → text;
/// * `image_url` / `input_image` → Anthropic image(base64 data URL 或 url);
/// * 未知部件显式报错,不发明文本。
fn anthropic_blocks_from_content(content: Option<&Value>) -> Result<Vec<Value>, DriverError> {
    Ok(match content {
        Some(Value::String(s)) => {
            if s.is_empty() {
                Vec::new()
            } else {
                vec![json!({"type": "text", "text": s})]
            }
        }
        Some(Value::Array(parts)) => parts
            .iter()
            .map(|p| {
                let ty = p.get("type").and_then(Value::as_str).unwrap_or("");
                let block = match ty {
                    "text" | "image" | "document" | "tool_use" | "tool_result" | "thinking"
                    | "redacted_thinking" => Some(p.clone()),
                    "input_text" => p
                        .get("text")
                        .and_then(Value::as_str)
                        .map(|s| json!({"type": "text", "text": s})),
                    "image_url" | "input_image" => {
                        let url = p
                            .pointer("/image_url/url")
                            .or_else(|| p.get("image_url"))
                            .or_else(|| p.get("url"))
                            .and_then(Value::as_str)
                            .ok_or_else(|| {
                                DriverError::BuildRequest("image URL is missing".into())
                            })?;
                        if let Some(rest) = url.strip_prefix("data:") {
                            let (mime, data) = rest.split_once(";base64,").ok_or_else(|| {
                                DriverError::BuildRequest("invalid base64 image data URL".into())
                            })?;
                            Some(json!({
                                "type": "image",
                                "source": {"type": "base64", "media_type": mime, "data": data}
                            }))
                        } else {
                            Some(json!({
                                "type": "image",
                                "source": {"type": "url", "url": url}
                            }))
                        }
                    }
                    // UNQUADSEPTIUM_V1 B-T3:OpenAI `file`/`input_file` → Anthropic
                    // `document`(base64;data URL 解析,裸 base64 按 PDF 惯例)。
                    "file" | "input_file" => {
                        let fdata = p
                            .pointer("/file/file_data")
                            .or_else(|| p.get("file_data"))
                            .and_then(Value::as_str)
                            .ok_or_else(|| {
                                DriverError::BuildRequest("file data is missing".into())
                            })?;
                        let (mime, data) = match fdata.split_once(";base64,") {
                            Some((m, d)) => (m.trim_start_matches("data:"), d),
                            None => ("application/pdf", fdata),
                        };
                        Some(json!({
                            "type": "document",
                            "source": {"type": "base64", "media_type": mime, "data": data}
                        }))
                    }
                    _ => {
                        return Err(DriverError::Unsupported(format!(
                            "content part `{ty}` has no Anthropic equivalent"
                        )))
                    }
                };
                block.ok_or_else(|| {
                    DriverError::BuildRequest(format!("malformed content part `{ty}`"))
                })
            })
            .collect::<Result<Vec<_>, _>>()?,
        None | Some(Value::Null) => Vec::new(),
        _ => return Err(DriverError::BuildRequest("invalid message content".into())),
    })
}

/// UnifiedRequest → Anthropic Messages 请求体。
///
/// UNBITRIUM_V1 D2(业主令②③):`raw_body` 在场 = 同方言原生直传 —— 只改写
/// `model` 与流式位;system 的 `cache_control`、thinking 的 `signature`、
/// `metadata`、`top_k`、`service_tier`、`anthropic-beta` 对应体等逐字节保真。
/// 跨协议调用点已由 invoker 清空本字段。
pub fn build_anthropic_body(req: &UnifiedRequest, stream: bool) -> Result<Value, DriverError> {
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
        hermes_core_drivers::Protocol::AnthropicMessages,
    )?;
    hermes_core_drivers::wire::compat::validate_tools(
        req,
        hermes_core_drivers::Protocol::AnthropicMessages,
    )?;
    // PHOSPHORUS_V1:目标方言无对应位的**语义**字段显式拒绝,不静默丢。
    if req.response_format.is_some() {
        return Err(DriverError::Unsupported(
            "response_format has no anthropic-messages mapping in this revision".into(),
        ));
    }
    if req.n.is_some_and(|n| n > 1)
        || req.logprobs == Some(true)
        || req.top_logprobs.is_some()
        || req.logit_bias.is_some()
    {
        return Err(DriverError::Unsupported(
            "n>1/logprobs/logit_bias have no anthropic-messages equivalent".into(),
        ));
    }
    // T11:seed/penalties 在 Anthropic wire 无对应字段 ⇒ 显式拒绝(禁 debug 静默丢);
    // 客户端依赖确定性/惩罚语义时必须知道目标方言承载不了。
    if req.seed.is_some() {
        return Err(DriverError::Unsupported(
            "seed has no anthropic-messages equivalent".into(),
        ));
    }
    if req.presence_penalty.is_some() {
        return Err(DriverError::Unsupported(
            "presence_penalty has no anthropic-messages equivalent".into(),
        ));
    }
    if req.frequency_penalty.is_some() {
        return Err(DriverError::Unsupported(
            "frequency_penalty has no anthropic-messages equivalent".into(),
        ));
    }
    // max_tokens 是 Anthropic 契约必填;OpenAI 兼容入口把它列为可选。跨协议
    // 适配必须补值(与 `max_tokens_convergence` 声明同源同一常量),否则
    // 「经 chat 入口调 Anthropic 模型」在客户端未传 max_tokens 时整体失败。
    // 同协议直传不经过本条(原生信封直通)。
    let max_tokens = req
        .max_tokens
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_MAX_TOKENS);
    // T11:system 块的 cache_control 不得压平丢失 —— 任一块带 cache_control
    // ⇒ 整体保留 Anthropic 块数组形态;全块纯文本无 cache_control 才压平为字符串。
    let mut system_blocks: Vec<Value> = Vec::new();
    let mut system_texts: Vec<String> = Vec::new();
    let mut system_has_cache_control = false;
    let mut messages: Vec<Value> = Vec::new();

    for m in &req.messages {
        match m.role {
            Role::System | Role::Developer => {
                for block in anthropic_blocks_from_content(m.content.as_ref())? {
                    if block.get("cache_control").is_some() {
                        system_has_cache_control = true;
                    }
                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                        system_texts.push(text.to_string());
                    }
                    system_blocks.push(block);
                }
            }
            Role::Assistant => {
                let mut blocks = anthropic_blocks_from_content(m.content.as_ref())?;
                // PHOSPHORUS_V1:OpenAI 侧 `reasoning_details`(thinking/签名/
                // 红签块)在此重建为 Anthropic thinking 块 —— signature 必须
                // 随块回放,否则扩展思考多轮续写被上游拒绝。
                if let Some(details) = m.extra.get("reasoning_details").and_then(Value::as_array) {
                    let mut prefix: Vec<Value> = Vec::new();
                    for d in details {
                        match d.get("type").and_then(Value::as_str) {
                            Some("thinking") => {
                                let thinking = d
                                    .get("thinking")
                                    .or_else(|| d.get("text"))
                                    .and_then(Value::as_str)
                                    .unwrap_or_default();
                                match d.get("signature").and_then(Value::as_str) {
                                    Some(sig) => prefix.push(json!({
                                        "type": "thinking",
                                        "thinking": thinking,
                                        "signature": sig
                                    })),
                                    // 无签名回放会被上游拒;诚实丢弃(不再造)。
                                    None => tracing::debug!(
                                        "thinking detail without signature dropped (D6)"
                                    ),
                                }
                            }
                            Some("redacted_thinking") => {
                                if let Some(data) = d.get("data") {
                                    prefix.push(json!({"type": "redacted_thinking", "data": data}));
                                }
                            }
                            _ => {}
                        }
                    }
                    if !prefix.is_empty() {
                        prefix.append(&mut blocks);
                        blocks = prefix;
                    }
                }
                if let Some(calls) = &m.tool_calls {
                    if let Some(arr) = calls.as_array() {
                        for call in arr {
                            blocks.push(json!({
                                "type": "tool_use",
                                "id": call.get("id").cloned().unwrap_or(Value::Null),
                                "name": call.pointer("/function/name").cloned().unwrap_or(Value::Null),
                                "input": parse_maybe_json(
                                    call.pointer("/function/arguments").and_then(Value::as_str)
                                ),
                            }));
                        }
                    }
                }
                if blocks.is_empty() {
                    blocks.push(json!({"type": "text", "text": ""}));
                }
                messages.push(json!({"role": "assistant", "content": blocks}));
            }
            Role::Tool => {
                let content = match m.content.as_ref() {
                    Some(Value::Array(_)) => {
                        Value::Array(anthropic_blocks_from_content(m.content.as_ref())?)
                    }
                    _ => m.content.clone().unwrap_or_else(|| json!("")),
                };
                messages.push(json!({
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
                        "content": content,
                    }]
                }));
            }
            Role::User => {
                let blocks = anthropic_blocks_from_content(m.content.as_ref())?;
                let content = if blocks.is_empty() {
                    json!("")
                } else if blocks.len() == 1
                    && blocks[0].get("type").and_then(Value::as_str) == Some("text")
                {
                    blocks[0].get("text").cloned().unwrap_or_else(|| json!(""))
                } else {
                    Value::Array(blocks)
                };
                messages.push(json!({"role": "user", "content": content}));
            }
        }
    }

    let mut body = json!({
        "model": req.model,
        "messages": messages,
        "max_tokens": max_tokens,
    });
    if system_has_cache_control {
        body["system"] = Value::Array(system_blocks);
    } else if !system_texts.is_empty() {
        body["system"] = json!(system_texts.join("\n\n"));
    }
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    if let Some(p) = req.top_p {
        body["top_p"] = json!(p);
    }
    if let Some(stop) = &req.stop {
        let seqs = match stop {
            Value::String(s) => json!([s]),
            Value::Array(_) => stop.clone(),
            _ => Value::Null,
        };
        if !seqs.is_null() {
            body["stop_sequences"] = seqs;
        }
    }
    if let Some(tools) = &req.tools {
        // tool_choice="none" 语义 = 禁止调用工具:省略 tools 字段(§5.4 映射)
        let tool_choice_none = req
            .tool_choice
            .as_ref()
            .and_then(|tc| tc.as_str())
            .is_some_and(|s| s == "none");
        if tool_choice_none {
            tracing::debug!("tool_choice=none: omitting tools for Anthropic (registered mapping)");
        } else {
            let mapped: Vec<Value> = tools
                .iter()
                .filter_map(|t| {
                    // UNBITRIUM_V1 D3:canonical 服务器工具 → Anthropic 官方带日期
                    // 版本(语义等价:联网搜索;官方当前主推 20250305 变体)。
                    if t.get("type").and_then(Value::as_str) == Some("web_search") {
                        return Some(json!({"type": "web_search_20250305", "name": "web_search"}));
                    }
                    if t.get("type").and_then(Value::as_str) == Some("google_search") {
                        return Some(json!({"type": "web_search_20250305", "name": "web_search"}));
                    }
                    // UNQUADSEPTIUM_V1 B-T3:code-execution 族 → Anthropic 官方
                    // code execution 工具(语义等价;官方当前 20250522 变体)。
                    if t.get("type").and_then(Value::as_str)
                        .is_some_and(hermes_core_drivers::wire::compat::is_code_execution_tool)
                    {
                        return Some(json!({
                            "type": "code_execution_20250522",
                            "name": "code_execution"
                        }));
                    }
                    let f = t.get("function")?;
                    Some(json!({
                        "name": f.get("name").cloned().unwrap_or(Value::Null),
                        "description": f.get("description").cloned().unwrap_or(Value::Null),
                        "input_schema": f.get("parameters").cloned().unwrap_or(json!({"type":"object"})),
                    }))
                })
                .collect();
            if !mapped.is_empty() {
                body["tools"] = json!(mapped);
            }
        }
    }
    // tool_choice → Anthropic tool_choice(auto/any/tool + disable_parallel_tool_use)
    if let Some(tc) = &req.tool_choice {
        if tc.as_str().is_none_or(|s| s != "none") {
            match map_anthropic_tool_choice(tc, req.parallel_tool_calls) {
                Some(v) => body["tool_choice"] = v,
                None => d6_drop("tool_choice", tc),
            }
        }
    }
    if let Some(u) = &req.user {
        body["metadata"] = json!({"user_id": u});
    }
    if let Some(md) = hermes_core_drivers::wire::compat::anthropic_metadata(req) {
        // UNBITRIUM_V1 D3:canonical `metadata`(对象)→ Anthropic `metadata`;
        // 显式传入优先于 `user` 兜底。
        body["metadata"] = md.clone();
    }
    if let Some(k) = req.top_k {
        body["top_k"] = json!(k);
    }
    if let Some(tier) = &req.service_tier {
        body["service_tier"] = json!(tier);
    }
    // UNBITRIUM_V1 D3:思考预算优先(显式 budget_tokens / 档位→预算换算单源)。
    // UNHEXHEXIUM_V1 W8(令⑤):驱动声明 Drop = 上游不接受思考;跨协议路径
    // 不得由 canonical 推理意图重建 thinking(修 moss 类剥离声明失效)。
    let budget = if req.thinking_param == hermes_core_drivers::wire::ThinkingParam::Drop {
        None
    } else {
        hermes_core_drivers::wire::reasoning_budget_of(req)
    };
    match budget {
        Some(b) if b < max_tokens => {
            body["thinking"] = json!({"type": "enabled", "budget_tokens": b});
            body.as_object_mut().unwrap().remove("temperature");
        }
        Some(b) => {
            // T11:budget >= max_tokens 时上游拒收整请求;丢思考=静默降级 ⇒ 显式拒绝,
            // 由调用方调大 max_tokens 或改档位后重试(rectify 在上游错误后另行抬升)。
            return Err(DriverError::Unsupported(format!(
                "thinking budget_tokens {b} must be < max_tokens {max_tokens} for anthropic-messages"
            )));
        }
        None => {
            if req.reasoning_effort.is_some() || req.reasoning_budget_tokens.is_some() {
                tracing::debug!("reasoning has no Anthropic mapping; dropped (D6)");
            }
        }
    }
    // PLATINUM_V2 D7(AC-11):客户端自述会话 → metadata.user_id(Anthropic
    // 缓存路由键;显式 metadata.user_id 优先;生成 UUID 永不上行)。
    if let Some(sid) = req.session_id.as_deref() {
        let metadata = body
            .as_object_mut()
            .expect("build_anthropic_body always returns an object")
            .entry("metadata")
            .or_insert_with(|| json!({}));
        if metadata.is_object() && metadata.get("user_id").is_none() {
            metadata["user_id"] = json!(sid);
        }
    }
    if stream {
        body["stream"] = json!(true);
    }
    // PLATINUM_V2 D8:客户端私有参数(`_` 前缀)不进入上游方言。
    hermes_core_drivers::rectify::filter_private_params(&mut body, &[]);
    hermes_core_drivers::wire::compat::preserve_extra(
        req,
        hermes_core_drivers::Protocol::AnthropicMessages,
        &mut body,
    );
    Ok(body)
}

/// Chat tool_choice(+parallel_tool_calls)→ Anthropic tool_choice 对象。
fn map_anthropic_tool_choice(tc: &Value, parallel_tool_calls: Option<bool>) -> Option<Value> {
    let mut out = match tc {
        Value::String(s) if s == "auto" => json!({"type": "auto"}),
        Value::String(s) if s == "required" => json!({"type": "any"}),
        Value::Object(_) if tc.get("type").and_then(Value::as_str) == Some("function") => {
            json!({"type": "tool", "name": tc.pointer("/function/name").cloned()?})
        }
        _ => return None,
    };
    if parallel_tool_calls == Some(false) {
        out["disable_parallel_tool_use"] = json!(true);
    }
    Some(out)
}

/// D6 处置登记:无对应物的参数不发送,debug 留痕。
fn d6_drop(param: &str, value: &Value) {
    tracing::debug!(
        param,
        dialect = "anthropic",
        "parameter has no upstream equivalent; dropped (D6)"
    );
    let _ = value;
}

fn parse_maybe_json(raw: Option<&str>) -> Value {
    raw.and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| json!({}))
}

/// Anthropic stop_reason → OpenAI finish_reason。
fn map_stop_reason(reason: Option<&str>) -> Option<String> {
    match reason {
        Some("end_turn") | Some("stop_sequence") => Some("stop".into()),
        Some("max_tokens") => Some("length".into()),
        Some("tool_use") => Some("tool_calls".into()),
        Some(other) => Some(other.into()),
        None => None,
    }
}

/// Anthropic 响应 → UnifiedResponse(含完整 OpenAI chat.completion 信封)。
/// thinking 块 → `message.reasoning_content`(D7);`redacted_thinking` 跳过登记(G-T1)。
/// VANTAGE_V1 D4:`data:` 载荷 JSON 解析(`[DONE]`/空/非 JSON → None)。
/// TUNGSTEN_V1 D8:行级前缀剥离退役,载荷字符串来自单源
/// `hermes_core_drivers::sse::SseSideParser`。
fn event_json(payload: &str) -> Option<Value> {
    let payload = payload.trim();
    if payload.is_empty() || payload == "[DONE]" {
        return None;
    }
    serde_json::from_str(payload).ok()
}

/// VANTAGE_V1 D4:Anthropic 流式事件序列 → 官方非流式 message 信封(纯函数,
/// 单测直接喂事件 fixture)。规则:
/// * `content_block_start` 按 `index` 建块,`content_block_delta` 就地累加
///   (text/thinking/signature 三类文本增量);
/// * `input_json_delta` 的 `partial_json` 按 index 拼接,收束后经
///   [`parse_maybe_json`] 还原为 `tool_use.input`(坏 JSON → `{}` 容错);
/// * `usage` = `message_start.message.usage` 与 `message_delta.usage` 合并
///   (官方:输入侧在 start,输出侧在 delta);
/// * `stop_reason` 取 `message_delta.delta.stop_reason`。
fn assemble_anthropic_message(events: Vec<Value>) -> Value {
    let mut id = String::new();
    let mut model = String::new();
    let mut stop_reason: Option<String> = None;
    let mut usage = serde_json::Map::new();
    let mut blocks: Vec<Option<Value>> = Vec::new();
    let mut partial_json: Vec<String> = Vec::new();
    let slot = |idx: usize, blocks: &mut Vec<Option<Value>>, json: &mut Vec<String>| {
        while blocks.len() <= idx {
            blocks.push(None);
            json.push(String::new());
        }
    };
    for ev in &events {
        let kind = ev.get("type").and_then(Value::as_str).unwrap_or_default();
        let idx = ev.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        match kind {
            "message_start" => {
                if let Some(msg) = ev.get("message") {
                    if let Some(v) = msg.get("id").and_then(Value::as_str) {
                        id = v.to_string();
                    }
                    if let Some(v) = msg.get("model").and_then(Value::as_str) {
                        model = v.to_string();
                    }
                    if let Some(u) = msg.get("usage").and_then(Value::as_object) {
                        usage.extend(u.clone());
                    }
                }
            }
            "content_block_start" => {
                slot(idx, &mut blocks, &mut partial_json);
                blocks[idx] = Some(ev.get("content_block").cloned().unwrap_or(json!({})));
            }
            "content_block_delta" => {
                slot(idx, &mut blocks, &mut partial_json);
                let Some(delta) = ev.get("delta") else {
                    continue;
                };
                let dtype = delta
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if dtype == "input_json_delta" {
                    if let Some(s) = delta.get("partial_json").and_then(Value::as_str) {
                        partial_json[idx].push_str(s);
                    }
                    continue;
                }
                let key = match dtype {
                    "thinking_delta" => "thinking",
                    "signature_delta" => "signature",
                    _ => "text",
                };
                let Some(s) = delta.get(key).and_then(Value::as_str) else {
                    continue;
                };
                let block = blocks[idx].get_or_insert_with(|| json!({ "type": "text" }));
                if key != "text" {
                    block["type"] = json!(key);
                }
                let merged = format!(
                    "{}{}",
                    block.get(key).and_then(Value::as_str).unwrap_or_default(),
                    s
                );
                block[key] = Value::String(merged);
            }
            "message_delta" => {
                if let Some(d) = ev.get("delta").and_then(Value::as_object) {
                    if let Some(sr) = d.get("stop_reason").and_then(Value::as_str) {
                        stop_reason = Some(sr.to_string());
                    }
                }
                if let Some(u) = ev.get("usage").and_then(Value::as_object) {
                    usage.extend(u.clone());
                }
            }
            _ => {}
        }
    }
    let content: Vec<Value> = blocks
        .into_iter()
        .enumerate()
        .filter_map(|(idx, block)| {
            let mut block = block?;
            if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                block["input"] = parse_maybe_json(partial_json.get(idx).map(String::as_str));
            }
            Some(block)
        })
        .collect();
    json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": null,
        "usage": Value::Object(usage),
    })
}

/// MEITNERIUM_V1 D4(M16):anthropic SSE 流内错误事件识别(`type:"error"`,
/// `error:null` 非错误)→ `Upstream`(502 归域;原文随 `raw_error` 保真,V142)。
fn anthropic_in_stream_error(events: &[Value], rid: Option<String>) -> Option<DriverError> {
    let frame = events
        .iter()
        .find(|e| {
            e.get("type").and_then(Value::as_str) == Some("error")
                || e.get("error").map(|x| !x.is_null()).unwrap_or(false)
        })?
        .clone();
    let err = frame
        .get("error")
        .filter(|e| !e.is_null())
        .unwrap_or(&frame);
    let message = err
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("upstream returned an in-stream error event (HTTP 200)")
        .to_string();
    Some(DriverError::Upstream {
        status: 502,
        message,
        error_type: err
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("api_error")
            .to_string(),
        param: None,
        code: None,
        raw_error: Some(Box::new(frame)),
        request_id: rid.map(Box::new),
        retry_after: None,
    })
}

pub fn parse_anthropic_response(v: &Value) -> Result<UnifiedResponse, DriverError> {
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut reasoning_details: Vec<Value> = Vec::new();
    let mut tool_calls: Vec<Value> = Vec::new();
    if let Some(blocks) = v.get("content").and_then(Value::as_array) {
        for b in blocks {
            match b.get("type").and_then(Value::as_str) {
                Some("text") => {
                    // 多 text block 原样拼接,不发明分隔字符。
                    text.push_str(b.get("text").and_then(Value::as_str).unwrap_or_default());
                }
                Some("thinking") => {
                    let thinking = b
                        .get("thinking")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    reasoning.push_str(thinking);
                    // PHOSPHORUS_V1:签名必须可往返(OpenAI 生态 reasoning_details
                    // 扩展承载),否则中转一轮后 Anthropic 思考连续性丢失。
                    let mut detail = json!({"type": "thinking", "thinking": thinking});
                    if let Some(sig) = b.get("signature").and_then(Value::as_str) {
                        detail["signature"] = json!(sig);
                    }
                    reasoning_details.push(detail);
                }
                Some("redacted_thinking") => {
                    if let Some(data) = b.get("data") {
                        reasoning_details.push(json!({"type": "redacted_thinking", "data": data}));
                    }
                }
                Some("tool_use") => {
                    tool_calls.push(json!({
                        "id": b.get("id").cloned().unwrap_or(Value::Null),
                        "type": "function",
                        "function": {
                            "name": b.get("name").cloned().unwrap_or(Value::Null),
                            "arguments": b.get("input").map(|i| i.to_string()).unwrap_or_else(|| "{}".into()),
                        }
                    }));
                }
                other => {
                    if let Some(o) = other {
                        tracing::debug!(block = o, "content block skipped (D6)");
                    }
                }
            }
        }
    }
    let usage = v.get("usage");
    // CALIBER_V1 归一口径:canonical `prompt_tokens` 包含 `cached_tokens`
    // (与 OpenAI prompt_tokens ⊇ prompt_tokens_details.cached_tokens 同构)。
    // Anthropic 分列上报:input_tokens(未命中)+ cache_creation_input_tokens
    // (写缓存,差价 1.25× 本期不建模,计入原价)+ cache_read_input_tokens(命中)。
    // cached_tokens = cache_read_input_tokens。cache_creation 缺失时缺省 0。
    let input_tokens = usage
        .and_then(|u| u.get("input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let cache_creation = usage
        .and_then(|u| u.get("cache_creation_input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let cache_read = usage
        .and_then(|u| u.get("cache_read_input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let prompt_tokens = input_tokens + cache_creation + cache_read;
    let completion_tokens = usage
        .and_then(|u| u.get("output_tokens"))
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
    if !reasoning_details.is_empty() {
        message["reasoning_details"] = Value::Array(reasoning_details);
    }
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls);
    }
    let finish = map_stop_reason(v.get("stop_reason").and_then(Value::as_str));
    let envelope = json!({
        "id": v.get("id").and_then(Value::as_str).unwrap_or_default(),
        "object": "chat.completion",
        "created": chrono::Utc::now().timestamp(),
        "model": v.get("model").and_then(Value::as_str).unwrap_or_default(),
        "choices": [{
            "index": 0,
            "message": message,
            "logprobs": Value::Null,
            "finish_reason": finish,
        }],
        "usage": {
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "total_tokens": prompt_tokens + completion_tokens,
        },
        "system_fingerprint": Value::Null,
    });
    Ok(UnifiedResponse {
        upstream_status: None,
        usage_estimated: v.get("usage").is_none_or(Value::is_null),
        content: envelope
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        prompt_tokens,
        completion_tokens,
        // PORTAL_V2 §5.3:缓存命中(Anthropic cache_read_input_tokens)
        cached_tokens: usage
            .and_then(|u| u.get("cache_read_input_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        cache_write_tokens: cache_creation,
        cache_write_1h_tokens: usage
            .and_then(|u| u.pointer("/cache_creation/ephemeral_1h_input_tokens"))
            .and_then(Value::as_u64)
            .map(|v| (v as u32).min(cache_creation))
            .unwrap_or(0),
        reasoning_tokens: 0,
        finish_reason: envelope
            .pointer("/choices/0/finish_reason")
            .and_then(Value::as_str)
            .map(str::to_string),
        tool_calls: envelope.pointer("/choices/0/message/tool_calls").cloned(),
        envelope: Some(envelope),
        // UNBITRIUM_V1 D2:原生非流式直传体(入口方言 == 出站方言时网关原样回)。
        raw_envelope: Some(v.clone()),
        native_protocol: Some(hermes_core_drivers::Protocol::AnthropicMessages),
        // 由调用点在持有应答头时附着(纯信封解析器零染指)。
        upstream_request_id: None,
    })
}

/// Anthropic SSE 事件流 → OpenAI chat.completion.chunk 序列的状态机。
/// 事件:`message_start`(usage.input_tokens)、`content_block_delta`
/// (text_delta / input_json_delta / thinking_delta)、`message_delta`
/// (stop_reason + usage.output_tokens)、`message_stop`(收尾 [DONE])。
#[derive(Debug, Default)]
pub struct AnthropicSseTranslator {
    msg_id: String,
    model: String,
    /// 跨方言时回显平台模型名(同方言直通不经本器)。
    echo_model: Option<String>,
    created: i64,
    prompt_tokens: u32,
    completion_tokens: u32,
    /// 缓存命中 tokens(PORTAL_V2 §5.3:message_start usage.cache_read_input_tokens)
    cached_tokens: u32,
    /// 缓存写入 tokens(PLATINUM_V2 D6:message_start usage.cache_creation_input_tokens)
    cache_write_tokens: u32,
    /// 其中 1 小时 TTL 子集
    cache_write_1h_tokens: u32,
    started: bool,
    finished: bool,
    /// tool_use 块索引 → (id, name)
    tools: BTreeMap<usize, (String, String)>,
    /// Anthropic content block 索引 → OpenAI tool_calls 槽位(并行调用保序)
    tool_index: BTreeMap<usize, usize>,
    next_tool_index: usize,
    done: bool,
    failed: bool,
    /// 客户端是否显式请求 stream_options.include_usage(决定 usage 终帧)
    include_usage: bool,
    /// 文本/思考/工具参数增量字符数(上游无 usage 时估算回退,T1.4 同规则)
    out_chars: usize,
    /// TUNGSTEN_V1 D8:SSE 侧解析单源(多行 data join + CRLF 容忍)
    sse: hermes_core_drivers::sse::SseSideParser,
}

impl AnthropicSseTranslator {
    pub fn new(include_usage: bool) -> Self {
        Self {
            include_usage,
            ..Default::default()
        }
    }

    /// 处理一个 `data:` JSON 事件,产出零或多个 OpenAI chunk(不含 [DONE])。
    pub fn push_event(&mut self, event: &Value) -> Vec<Value> {
        let mut out = Vec::new();
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "message_start" => {
                if let Some(msg) = event.get("message") {
                    self.msg_id = msg
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("msg_stream")
                        .to_string();
                    self.model = msg
                        .get("model")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    if let Some(u) = msg.get("usage") {
                        // CALIBER_V1 归一口径:prompt = input + cache_creation + cache_read
                        // (与非流式 parse_anthropic_response 同构;cached = cache_read)
                        let input =
                            u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
                        let creation = u
                            .get("cache_creation_input_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as u32;
                        let read = u
                            .get("cache_read_input_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as u32;
                        self.prompt_tokens = input + creation + read;
                        // PORTAL_V2 §5.3:缓存命中旁路(缺省 0)
                        self.cached_tokens = read;
                        // PLATINUM_V2 D6 / CALIBER_V1:缓存写入与 1h 子集必须
                        // 与非流式同口径落槽,否则流式计费恒少算。
                        self.cache_write_tokens = creation;
                        self.cache_write_1h_tokens = u
                            .pointer("/cache_creation/ephemeral_1h_input_tokens")
                            .and_then(Value::as_u64)
                            .map(|v| (v as u32).min(creation))
                            .unwrap_or(0);
                    }
                }
                out.push(self.chunk(json!({"role": "assistant", "content": ""}), None));
                self.started = true;
            }
            "content_block_start" => {
                let idx = event.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(block) = event.get("content_block") {
                    if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                        self.tool_index.insert(idx, self.next_tool_index);
                        self.next_tool_index += 1;
                        self.tools.insert(
                            idx,
                            (
                                block
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_string(),
                                block
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_string(),
                            ),
                        );
                    }
                }
            }
            "content_block_delta" => {
                let idx = event.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let Some(delta) = event.get("delta") else {
                    return out;
                };
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        let text = delta.get("text").and_then(Value::as_str).unwrap_or("");
                        if !text.is_empty() {
                            self.out_chars += text.chars().count();
                            out.push(self.chunk(json!({"content": text}), None));
                        }
                    }
                    Some("thinking_delta") => {
                        let text = delta.get("thinking").and_then(Value::as_str).unwrap_or("");
                        if !text.is_empty() {
                            self.out_chars += text.chars().count();
                            out.push(self.chunk(json!({"reasoning_content": text}), None));
                        }
                    }
                    Some("signature_delta") => {
                        // thinking 签名在 OpenAI 契约无承载字段;跳过登记(D7/G-T1)
                    }
                    Some("input_json_delta") => {
                        let (id, name) = self.tools.get(&idx).cloned().unwrap_or_default();
                        let slot = self.tool_index.get(&idx).copied().unwrap_or(0);
                        let partial = delta
                            .get("partial_json")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        self.out_chars += partial.chars().count();
                        out.push(self.chunk(
                            json!({"tool_calls": [{
                                "index": slot,
                                "id": id,
                                "type": "function",
                                "function": {"name": name, "arguments": partial},
                            }]}),
                            None,
                        ));
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(u) = event.get("usage") {
                    self.completion_tokens =
                        u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
                }
                if let Some(reason) = event.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    let finish = map_stop_reason(Some(reason));
                    out.push(self.chunk(json!({}), finish.clone()));
                    self.finished = true;
                    if self.include_usage {
                        out.push(self.usage_frame());
                    }
                }
            }
            "message_stop" => {
                self.done = true;
            }
            "error" => {
                self.failed = true;
                // 上游错误事件:透传为 OpenAI 错误 chunk(网关 tee 记 error 状态)
                out.push(json!({"error": event.get("error").cloned().unwrap_or(json!({}))}));
                self.done = true;
            }
            _ => {}
        }
        out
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

    fn chunk(&self, delta: Value, finish: Option<String>) -> Value {
        json!({
            "id": self.msg_id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.echo_model.as_deref().unwrap_or(&self.model),
            "choices": [{
                "index": 0,
                "delta": delta,
                "logprobs": null,
                "finish_reason": finish,
            }],
        })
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
            cache_write_tokens: self.cache_write_tokens.min(self.prompt_tokens),
            cache_write_1h_tokens: self.cache_write_1h_tokens.min(self.cache_write_tokens),
            reasoning_tokens: 0,
            estimated,
        }
    }

    pub fn completed(&self) -> bool {
        self.done && !self.failed
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    /// INDIUM_V1 D3(V212):是否已产出过内容(首个 delta 即真)—— 首字哨的
    /// 判据位由真正理解帧语义的翻译器持有,网关只消费置位事实、持自己的计时锚。
    pub fn has_content(&self) -> bool {
        self.out_chars > 0
    }

    /// 流结束但未拿到 message_stop:仍补 finish chunk 保证客户端收敛;
    /// 客户端请求 include_usage 时补 usage 帧,无 usage 时按增量字符估算。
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
    /// 把复杂解析移出 `try_stream!` 宏体(宏对嵌套 match/continue 的分词不稳定)。
    /// TUNGSTEN_V1 D8:载荷提取走单源解析器 —— record 在空行终结(多行 data
    /// join / CRLF 容忍);终帧相对旧逐行形态晚一个空行交付,SSE 语义等价。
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
        let event = match serde_json::from_str::<Value>(payload) {
            Ok(v) => v,
            Err(_) => return Vec::new(),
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
impl Driver for AnthropicDriver {
    async fn count_tokens(
        &self,
        credential: &ChannelCredential,
        request: &UnifiedRequest,
        egress: hermes_core_drivers::Protocol,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<u32, DriverError> {
        if egress != hermes_core_drivers::Protocol::AnthropicMessages {
            return Err(DriverError::Unsupported(
                "token counting requires the Anthropic wire".into(),
            ));
        }
        let mut generated = build_anthropic_body(request, false)?;
        if let Some(envelope) = credential.envelope {
            envelope.apply_anthropic(&mut generated, false);
        }
        // Remove known Messages-only controls; native extensions remain upstream-owned.
        let body = generated
            .as_object_mut()
            .expect("Anthropic body is an object");
        for key in [
            "max_tokens",
            "stream",
            "temperature",
            "top_p",
            "top_k",
            "stop_sequences",
            "metadata",
            "service_tier",
        ] {
            body.remove(key);
        }
        let physical = PhysicalModel {
            id: 0,
            vendor_name: String::new(),
            name: request.model.clone(),
            config: Value::Null,
        };
        let url = format!("{}/count_tokens", self.endpoint(credential, &physical));
        let resp = self
            .post(credential, url, policy)
            .timeout(policy.request)
            .json(&body)
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_err(&e)))?;
        if !resp.status().is_success() {
            return Err(Self::upstream_error(resp).await);
        }
        let value: Value = resp
            .json()
            .await
            .map_err(|_| DriverError::ParseResponse("invalid token count JSON".into()))?;
        hermes_core_drivers::wire::compat::parse_token_count(&value, "input_tokens")
    }

    fn name(&self) -> &str {
        DRIVER_NAME
    }

    fn manifest(&self) -> &'static DriverManifest {
        &PROTOCOL_MANIFEST
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            list_models: true,
            // Anthropic Messages 协议无图片生成端点(PORTAL_V1 §7.2)
            query_balance: false,
        }
    }

    /// HYDRARGYUM_V1 D4(令① / 审计 L-14):`max_tokens` 协议收敛声明 ——
    /// 与下方改写逻辑**同源同一常量**(DEFAULT_MAX_TOKENS),声明与行为禁两处。
    fn max_tokens_convergence(&self) -> Option<hermes_core_drivers::MaxTokensConvergence> {
        Some(hermes_core_drivers::MaxTokensConvergence {
            ceiling: None,
            default_tokens: Some(DEFAULT_MAX_TOKENS),
        })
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
        // MENDELEVIUM_V1 D5/D8(令⑪):anthropic wire 无音频/视频部件 —— 显式 422。
        if hermes_core_drivers::wire::has_audio_input(request) {
            return Err(hermes_core_drivers::wire::modality_unsupported_error(
                "anthropic-messages",
            ));
        }
        if hermes_core_drivers::wire::has_video_input(request) {
            return Err(hermes_core_drivers::wire::video_unsupported_error(
                "anthropic-messages",
            ));
        }
        let mut body = build_anthropic_body(request, false)?;
        // VANTAGE_V1 D3/D4:厂商客户端信封机械应用(具名工具集只增不改 + 流式强制);
        // 返回值 = 上游要流式而调用方要非流式 ⇒ 走流式上行 + 回聚路径
        let forced_stream = credential
            .envelope
            .is_some_and(|env| env.apply_anthropic(&mut body, false));
        if forced_stream {
            return self
                .invoke_forced_stream(credential, physical_model, body, policy)
                .await;
        }
        let url = hermes_core_drivers::with_forwarded_query(
            &self.endpoint(credential, physical_model),
            policy,
            policy
                .ingress
                .is_none_or(|p| p == hermes_core_drivers::Protocol::AnthropicMessages),
        );
        let resp = self
            .post(credential, url, policy)
            .timeout(policy.request)
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_err(&e)))?;
        if !resp.status().is_success() {
            return Err(AnthropicDriver::upstream_error(resp).await);
        }
        let actual_status = resp.status().as_u16();
        let upstream_request_id = upstream_request_id_of(resp.headers());
        let bytes = hermes_core_drivers::read_capped_body(resp).await?;
        let v: Value = serde_json::from_slice(&bytes)
            .map_err(|_| DriverError::ParseResponse("invalid json response".into()))?;
        // 追踪单号 = 传输层事实 ⇒ 在持有应答头的调用点附着(信封本体零染指)。
        let mut out = parse_anthropic_response(&v)?;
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
        // MENDELEVIUM_V1 D5(令⑪):音频跨方言显式拒绝(同 invoke)。
        if hermes_core_drivers::wire::has_audio_input(request) {
            return Err(hermes_core_drivers::wire::modality_unsupported_error(
                "anthropic-messages",
            ));
        }
        // MENDELEVIUM_V1 D8(MD-G3):视频同律显式拒绝。
        if hermes_core_drivers::wire::has_video_input(request) {
            return Err(hermes_core_drivers::wire::video_unsupported_error(
                "anthropic-messages",
            ));
        }
        let mut body = build_anthropic_body(request, true)?;
        // VANTAGE_V1 D3:流式请求亦经信封(具名工具集一致性;stream 已为 true)
        if let Some(env) = credential.envelope {
            env.apply_anthropic(&mut body, true);
        }
        let url = hermes_core_drivers::with_forwarded_query(
            &self.endpoint(credential, physical_model),
            policy,
            policy
                .ingress
                .is_none_or(|p| p == hermes_core_drivers::Protocol::AnthropicMessages),
        );
        let resp = self
            .post(credential, url, policy)
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_err(&e)))?;
        if !resp.status().is_success() {
            return Err(AnthropicDriver::upstream_error(resp).await);
        }
        let status = resp.status().as_u16();
        let upstream_request_id = upstream_request_id_of(resp.headers());
        let slot = UsageSlot::default();
        let usage_out = slot.clone();
        let created = chrono::Utc::now().timestamp();
        let include_usage = request
            .stream_options
            .as_ref()
            .and_then(|o| o.get("include_usage"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut bytes_stream = resp.bytes_stream();
        let mut pending: Vec<u8> = Vec::new();
        let mut tr = AnthropicSseTranslator {
            created,
            include_usage,
            // 跨方言流帧回显请求侧平台模型名;同方言直通不经本器。
            echo_model: Some(
                request
                    .echo_model
                    .clone()
                    .unwrap_or_else(|| request.model.clone()),
            ),
            ..Default::default()
        };
        // INDIUM_V1 D3(V212):首字哨 = 翻译器见到首个内容 delta(与 usage() 的
        // out_chars 判据同源);置位哨幂等,逐块检查零成本。
        let first_content = Arc::new(AtomicBool::new(false));
        let first_content_out = first_content.clone();
        // RHENIUM_V1 T1.1:入口即本方言 ⇒ 字节直通(客户端看到的上游字节与
        // 直连一致);侧解析器仍吃同一份字节,只供 usage/首字事实,不改写字节。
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
            // 尾行无换行:直通原样下发;转换态仍喂翻译器(不丢尾帧)。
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
            passthrough: passthrough.then_some(hermes_core_drivers::Protocol::AnthropicMessages),
        })
    }

    /// Anthropic `GET /v1/models`(`after_id` 分页;has_more 缺省时一次取全)。
    async fn list_models(
        &self,
        credential: &ChannelCredential,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<Vec<UpstreamModel>, DriverError> {
        let base = if credential.base_url.trim().is_empty() {
            DEFAULT_BASE_URL
        } else {
            credential.base_url.trim().trim_end_matches('/')
        };
        let mut after: Option<String> = None;
        let mut out = Vec::new();
        for _ in 0..50 {
            let mut url = format!("{base}/v1/models?limit=100");
            if let Some(a) = &after {
                url.push_str("&after_id=");
                url.push_str(a);
            }
            let resp = self
                .get_models(credential, url)
                .timeout(policy.request)
                .send()
                .await
                .map_err(|e| DriverError::transport(describe_err(&e)))?;
            if !resp.status().is_success() {
                return Err(AnthropicDriver::upstream_error(resp).await);
            }
            let v: Value = resp
                .json()
                .await
                .map_err(|e| DriverError::ParseResponse(e.to_string()))?;
            let data = v
                .get("data")
                .and_then(Value::as_array)
                .ok_or_else(|| DriverError::ParseResponse("missing data array".into()))?;
            for m in data {
                // SUMMIT_V1 D8:与 OpenAI 族骨架共用 best-effort 解析单源
                if let Some(entry) = hermes_core_drivers::catalog_entry_from_openai_json(m) {
                    out.push(entry);
                }
            }
            if !v.get("has_more").and_then(Value::as_bool).unwrap_or(false) {
                break;
            }
            after = data
                .last()
                .and_then(|m| m.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string);
            if after.is_none() {
                break;
            }
        }
        Ok(out)
    }
}

/// 供测试与网关复用的消息构造(避免驱动 crate 依赖完整 wire 类型)。
pub fn user_message(text: &str) -> Message {
    Message {
        role: Role::User,
        content: Some(json!(text)),
        name: None,
        tool_call_id: None,
        tool_calls: None,
        refusal: None,
        audio: None,
        function_call: None,
        extra: Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MEITNERIUM_V1 D4(M16 同律):anthropic 流内错误事件判别 —— 200+错误
    /// SSE 不得聚合成空消息成功;error:null 零误伤。
    #[test]
    fn in_stream_error_events_are_detected_and_retagged_502() {
        let events = vec![
            json!({"type":"message_start","message":{"id":"msg_1"}}),
            json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}),
        ];
        match anthropic_in_stream_error(&events, Some("req-1".into())).expect("must flag") {
            DriverError::Upstream {
                status,
                message,
                error_type,
                request_id,
                ..
            } => {
                assert_eq!(status, 502, "200+错误事件改标 502 归域(zcode/OpenAI 同律)");
                assert_eq!(message, "Overloaded");
                assert_eq!(error_type, "overloaded_error");
                assert_eq!(request_id.as_deref().map(String::as_str), Some("req-1"));
            }
            other => panic!("unexpected: {other:?}"),
        }
        // 无 type 的 error:null 形(非 anthropic 事件词法)与正常事件零误伤;
        // anthropic 词法中 `type:"error"` 即错误事件(error:null = 未指明错误,
        // 走兜底文案 + raw_error 保真)。
        let clean = vec![
            json!({"type":"message_start","message":{"id":"msg_1"}}),
            json!({"error": null}),
        ];
        assert!(anthropic_in_stream_error(&clean, None).is_none());
        let unspecified = vec![json!({"type":"error","error":null})];
        match anthropic_in_stream_error(&unspecified, None).unwrap() {
            DriverError::Upstream {
                message, raw_error, ..
            } => {
                assert!(message.contains("in-stream error"));
                assert_eq!(raw_error.unwrap()["type"], json!("error"));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    /// HYDRARGYUM_V1 D4(L-14):`max_tokens` 收敛声明必须与改写逻辑**同源同一常量**
    /// (声明 = 实现 = 可见;禁两处常量各说各话)。
    #[test]
    fn declares_max_tokens_convergence_matching_the_clamp_constant() {
        let decl = AnthropicDriver::new(reqwest::Client::new())
            .max_tokens_convergence()
            .expect("本驱动必须声明 max_tokens 协议收敛");
        assert_eq!(decl.default_tokens, Some(DEFAULT_MAX_TOKENS));
    }

    fn req(messages: Vec<Message>) -> UnifiedRequest {
        UnifiedRequest {
            thinking_param: Default::default(),
            echo_model: None,
            model: "claude-sonnet-4-20250514".into(),
            messages,
            max_tokens: Some(128),
            temperature: Some(0.5),
            ..Default::default()
        }
    }

    #[test]
    fn system_messages_merge_to_top_level() {
        let mut r = req(vec![
            Message {
                role: Role::System,
                content: Some(json!("be brief")),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                refusal: None,
                audio: None,
                function_call: None,
                extra: Value::Null,
            },
            user_message("hi"),
        ]);
        r.stop = Some(json!(["END"]));
        let body = build_anthropic_body(&r, false).unwrap();
        assert_eq!(body["system"], "be brief");
        assert_eq!(body["messages"].as_array().unwrap().len(), 1);
        assert_eq!(body["max_tokens"], 128);
        assert_eq!(body["temperature"], 0.5);
        assert_eq!(body["stop_sequences"][0], "END");
        assert!(body.get("stream").is_none());
    }

    #[test]
    fn tool_roundtrip_messages_map_to_blocks() {
        let r = req(vec![
            user_message("weather?"),
            Message {
                role: Role::Assistant,
                content: Some(json!("")),
                name: None,
                tool_call_id: None,
                tool_calls: Some(json!([{
                    "id": "call_1", "type": "function",
                    "function": {"name": "get_weather", "arguments": "{\"city\":\"SF\"}"}
                }])),
                refusal: None,
                audio: None,
                function_call: None,
                extra: Value::Null,
            },
            Message {
                role: Role::Tool,
                content: Some(json!("sunny")),
                name: None,
                tool_call_id: Some("call_1".into()),
                tool_calls: None,
                refusal: None,
                audio: None,
                function_call: None,
                extra: Value::Null,
            },
        ]);
        let body = build_anthropic_body(&r, false).unwrap();
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs[1]["content"][0]["type"], "tool_use");
        assert_eq!(msgs[1]["content"][0]["input"]["city"], "SF");
        assert_eq!(msgs[2]["role"], "user");
        assert_eq!(msgs[2]["content"][0]["type"], "tool_result");
        assert_eq!(msgs[2]["content"][0]["tool_use_id"], "call_1");
    }

    #[test]
    fn response_parses_text_usage_and_tools() {
        let v = json!({
            "id": "msg_1", "model": "claude-x", "role": "assistant",
            "content": [
                {"type": "text", "text": "hello"},
                {"type": "tool_use", "id": "tu_1", "name": "f", "input": {"a": 1}}
            ],
            "stop_reason": "tool_use",
            "usage": {"input_tokens": 10, "output_tokens": 4}
        });
        let resp = parse_anthropic_response(&v).unwrap();
        assert_eq!(resp.content, "hello");
        assert_eq!(resp.prompt_tokens, 10);
        assert_eq!(resp.completion_tokens, 4);
        assert_eq!(resp.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(resp.total_tokens(), 14);
        assert_eq!(resp.tool_calls.unwrap()[0]["function"]["name"], "f");
    }

    /// CALIBER_V1 G3:Anthropic usage 归一 —— canonical prompt_tokens 包含
    /// cache_creation + cache_read(OpenAI 口径),cached_tokens = cache_read。
    #[test]
    fn response_normalizes_prompt_tokens_with_cache() {
        let v = json!({
            "id": "msg_2", "model": "claude-x", "role": "assistant",
            "content": [{"type": "text", "text": "ok"}],
            "stop_reason": "end_turn",
            "usage": {
                "input_tokens": 7,
                "cache_creation_input_tokens": 2,
                "cache_read_input_tokens": 3,
                "output_tokens": 4
            }
        });
        let resp = parse_anthropic_response(&v).unwrap();
        assert_eq!(resp.prompt_tokens, 12);
        assert_eq!(resp.cached_tokens, 3);
        assert_eq!(resp.completion_tokens, 4);
        // 归一不等式:prompt ⊇ cached(计费拆分前提)
        assert!(resp.prompt_tokens >= resp.cached_tokens);
        // envelope usage 同步归一(客户端可见流口径一致)
        assert_eq!(
            resp.envelope.as_ref().unwrap()["usage"]["prompt_tokens"],
            12
        );
    }

    /// CALIBER_V1 G3:流式 message_start 同构归一。
    #[test]
    fn sse_start_normalizes_prompt_tokens_with_cache() {
        let mut tr = AnthropicSseTranslator::default();
        tr.push_event(&json!({
            "type": "message_start",
            "message": {"id": "msg_c", "model": "claude-x", "usage": {
                "input_tokens": 7, "cache_creation_input_tokens": 2, "cache_read_input_tokens": 3
            }}
        }));
        tr.push_event(&json!({
            "type": "message_delta",
            "delta": {"stop_reason": "end_turn"},
            "usage": {"output_tokens": 3}
        }));
        tr.push_event(&json!({"type": "message_stop"}));
        let u = tr.usage();
        assert_eq!(u.prompt_tokens, 12);
        assert_eq!(u.cached_tokens, 3);
        assert!(u.prompt_tokens >= u.cached_tokens);
    }

    #[test]
    fn sse_start_records_cache_write_and_1h_subset() {
        let mut tr = AnthropicSseTranslator::default();
        tr.push_event(&json!({
            "type": "message_start",
            "message": {"id": "msg_w", "model": "claude-x", "usage": {
                "input_tokens": 5,
                "cache_creation_input_tokens": 4,
                "cache_read_input_tokens": 1,
                "cache_creation": {"ephemeral_1h_input_tokens": 3}
            }}
        }));
        let u = tr.usage();
        assert_eq!(u.prompt_tokens, 10);
        assert_eq!(u.cache_write_tokens, 4);
        assert_eq!(u.cache_write_1h_tokens, 3);
    }

    #[test]
    fn sse_parallel_tool_calls_keep_distinct_openai_indexes() {
        let mut tr = AnthropicSseTranslator::default();
        tr.push_event(&json!({
            "type": "message_start",
            "message": {"id": "msg_t", "model": "claude-x", "usage": {"input_tokens": 2}}
        }));
        tr.push_event(&json!({
            "type": "content_block_start", "index": 1,
            "content_block": {"type": "tool_use", "id": "toolu_a", "name": "a", "input": {}}
        }));
        tr.push_event(&json!({
            "type": "content_block_start", "index": 2,
            "content_block": {"type": "tool_use", "id": "toolu_b", "name": "b", "input": {}}
        }));
        let a = tr.push_event(&json!({
            "type": "content_block_delta", "index": 1,
            "delta": {"type": "input_json_delta", "partial_json": "{\"x\":1}"}
        }));
        let b = tr.push_event(&json!({
            "type": "content_block_delta", "index": 2,
            "delta": {"type": "input_json_delta", "partial_json": "{\"y\":2}"}
        }));
        assert_eq!(a[0]["choices"][0]["delta"]["tool_calls"][0]["index"], 0);
        assert_eq!(
            a[0]["choices"][0]["delta"]["tool_calls"][0]["id"],
            "toolu_a"
        );
        assert_eq!(b[0]["choices"][0]["delta"]["tool_calls"][0]["index"], 1);
        assert_eq!(
            b[0]["choices"][0]["delta"]["tool_calls"][0]["id"],
            "toolu_b"
        );
    }

    #[test]
    fn sse_chunk_echoes_platform_model_across_dialects() {
        let mut tr = AnthropicSseTranslator {
            echo_model: Some("platform-model".into()),
            ..Default::default()
        };
        let start = tr.push_event(&json!({
            "type": "message_start",
            "message": {"id": "msg_e", "model": "upstream-physical", "usage": {"input_tokens": 1}}
        }));
        assert_eq!(start[0]["model"], "platform-model");
        let delta = tr.push_event(&json!({
            "type": "content_block_delta", "index": 0,
            "delta": {"type": "text_delta", "text": "hi"}
        }));
        assert_eq!(delta[0]["model"], "platform-model");
    }

    #[test]
    fn sse_translator_produces_openai_chunks() {
        let mut tr = AnthropicSseTranslator {
            created: 100,
            ..Default::default()
        };
        let start = tr.push_event(&json!({
            "type": "message_start",
            "message": {"id": "msg_9", "model": "claude-x", "usage": {"input_tokens": 7}}
        }));
        assert_eq!(start[0]["object"], "chat.completion.chunk");
        assert_eq!(start[0]["choices"][0]["delta"]["role"], "assistant");
        let delta = tr.push_event(&json!({
            "type": "content_block_delta", "index": 0,
            "delta": {"type": "text_delta", "text": "hi"}
        }));
        assert_eq!(delta[0]["choices"][0]["delta"]["content"], "hi");
        let md = tr.push_event(&json!({
            "type": "message_delta",
            "delta": {"stop_reason": "end_turn"},
            "usage": {"output_tokens": 3}
        }));
        assert_eq!(md[0]["choices"][0]["finish_reason"], "stop");
        tr.push_event(&json!({"type": "message_stop"}));
        assert!(tr.is_done());
        let u = tr.usage();
        assert_eq!((u.prompt_tokens, u.completion_tokens), (7, 3));
        assert!(tr.finalize().is_empty());
    }

    #[test]
    fn sse_translator_rejects_eof_without_terminal() {
        let mut tr = AnthropicSseTranslator::default();
        tr.push_event(&json!({"type": "message_start", "message": {"id": "m"}}));
        let fin = tr.finalize();
        assert!(fin.is_empty());
        assert!(!tr.completed());
        tr.push_event(&json!({"type":"message_stop"}));
        assert!(tr.completed());
        tr.push_event(&json!({"type":"error","error":{"message":"boom"}}));
        assert!(!tr.completed());
    }

    #[test]
    fn tool_choice_and_parallel_tool_calls_map() {
        let mut r = req(vec![user_message("hi")]);
        r.tools = Some(vec![
            json!({"type":"function","function":{"name":"f","parameters":{}}}),
        ]);
        r.tool_choice = Some(json!("required"));
        r.parallel_tool_calls = Some(false);
        let body = build_anthropic_body(&r, false).unwrap();
        assert_eq!(
            body["tool_choice"],
            json!({"type": "any", "disable_parallel_tool_use": true})
        );

        r.tool_choice = Some(json!("auto"));
        let body = build_anthropic_body(&r, false).unwrap();
        // parallel_tool_calls=false 持续生效:auto 也携带 disable_parallel_tool_use
        assert_eq!(
            body["tool_choice"],
            json!({"type": "auto", "disable_parallel_tool_use": true})
        );

        r.tool_choice = Some(json!({"type": "function", "function": {"name": "f"}}));
        let body = build_anthropic_body(&r, false).unwrap();
        assert_eq!(
            body["tool_choice"],
            json!({"type": "tool", "name": "f", "disable_parallel_tool_use": true})
        );

        // "none" 语义 = 禁用工具:省略 tools 字段(§5.4 映射)
        r.tool_choice = Some(json!("none"));
        let body = build_anthropic_body(&r, false).unwrap();
        assert!(body.get("tools").is_none());
        assert!(body.get("tool_choice").is_none());
    }

    #[test]
    fn user_maps_to_metadata_and_thinking_budget() {
        let mut r = req(vec![user_message("hi")]);
        r.max_tokens = Some(32768);
        r.user = Some("u-1".into());
        r.reasoning_effort = Some("high".into());
        let body = build_anthropic_body(&r, false).unwrap();
        assert_eq!(body["metadata"]["user_id"], "u-1");
        assert_eq!(
            body["thinking"],
            json!({"type": "enabled", "budget_tokens": 16384})
        );
        // thinking 启用时 temperature 必须省略(上游约束)
        assert!(body.get("temperature").is_none());

        // T11:预算 >= max_tokens ⇒ 显式拒绝(禁丢整段思考静默降级)。
        r.max_tokens = Some(128);
        assert!(matches!(
            build_anthropic_body(&r, false),
            Err(DriverError::Unsupported(_))
        ));
    }

    #[test]
    fn response_parses_thinking_blocks_to_reasoning_content() {
        let v = json!({
            "id": "msg_1", "model": "claude-x", "role": "assistant",
            "content": [
                {"type": "thinking", "thinking": "let me think", "signature": "sig-abc"},
                {"type": "text", "text": "hello"},
                {"type": "redacted_thinking", "data": "xxx"},
                {"type": "tool_use", "id": "tu_1", "name": "f", "input": {"a": 1}}
            ],
            "stop_reason": "tool_use",
            "usage": {"input_tokens": 10, "output_tokens": 4}
        });
        let resp = parse_anthropic_response(&v).unwrap();
        assert_eq!(resp.content, "hello");
        assert_eq!(resp.finish_reason.as_deref(), Some("tool_calls"));
        let env = resp.envelope.unwrap();
        assert_eq!(env["object"], "chat.completion");
        assert_eq!(
            env["choices"][0]["message"]["reasoning_content"],
            "let me think"
        );
        // 签名与红签块进 reasoning_details,供跨方言回放不丢。
        assert_eq!(
            env["choices"][0]["message"]["reasoning_details"][0]["signature"],
            "sig-abc"
        );
        assert_eq!(
            env["choices"][0]["message"]["reasoning_details"][1]["type"],
            "redacted_thinking"
        );
        assert!(env["choices"][0]["message"]["tool_calls"].is_array());
        assert_eq!(env["usage"]["total_tokens"], 14);
        assert!(
            env["created"].as_i64().unwrap() > 0,
            "created 必须为当前时间戳"
        );
    }

    #[test]
    fn thinking_signature_round_trips_back_to_anthropic() {
        let v = json!({
            "id": "msg_rt", "model": "claude-x", "role": "assistant",
            "content": [
                {"type": "thinking", "thinking": "step", "signature": "sig-rt"},
                {"type": "text", "text": "done"}
            ],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 2, "output_tokens": 1}
        });
        let env = parse_anthropic_response(&v).unwrap().envelope.unwrap();
        let msg = env["choices"][0]["message"].clone();
        let mut r = req(vec![user_message("hi")]);
        r.messages.push(Message {
            role: Role::Assistant,
            content: Some(msg["content"].clone()),
            extra: json!({"reasoning_details": msg["reasoning_details"].clone()}),
            ..Default::default()
        });
        let body = build_anthropic_body(&r, false).unwrap();
        let blocks = body["messages"][1]["content"].as_array().unwrap();
        assert_eq!(blocks[0]["type"], "thinking");
        assert_eq!(blocks[0]["thinking"], "step");
        assert_eq!(blocks[0]["signature"], "sig-rt", "签名必须逐字回放");
        assert_eq!(blocks[1]["type"], "text");
        assert_eq!(blocks[1]["text"], "done");
    }

    #[test]
    fn unrepresentable_semantic_fields_are_rejected_not_dropped() {
        let mut r = req(vec![user_message("hi")]);
        r.response_format = Some(json!({"type": "json_object"}));
        match build_anthropic_body(&r, false) {
            Err(DriverError::Unsupported(m)) => assert!(m.contains("response_format"), "{m}"),
            other => panic!("expected Unsupported for response_format, got {other:?}"),
        }
        r.response_format = None;
        r.n = Some(2);
        assert!(matches!(
            build_anthropic_body(&r, false),
            Err(DriverError::Unsupported(_))
        ));
        r.n = None;
        r.logit_bias = Some(json!({"1": 1}));
        assert!(matches!(
            build_anthropic_body(&r, false),
            Err(DriverError::Unsupported(_))
        ));
        // T11:seed/penalties 在 Anthropic 无 wire 字段 ⇒ 显式拒绝(禁静默丢)。
        r.logit_bias = None;
        r.seed = Some(7);
        assert!(matches!(
            build_anthropic_body(&r, false),
            Err(DriverError::Unsupported(_))
        ));
        r.seed = None;
        r.presence_penalty = Some(0.1);
        assert!(matches!(
            build_anthropic_body(&r, false),
            Err(DriverError::Unsupported(_))
        ));
        r.presence_penalty = None;
        // 17b974b:缺 max_tokens 收敛到声明缺省(Anthropic 契约必填),不再拒。
        r.max_tokens = None;
        let body = build_anthropic_body(&r, false).expect("missing max_tokens converges");
        assert!(body["max_tokens"].as_u64().unwrap_or(0) > 0);
    }

    #[test]
    fn sse_translator_emits_thinking_and_usage_frame() {
        let mut tr = AnthropicSseTranslator {
            created: 100,
            include_usage: true,
            ..Default::default()
        };
        tr.push_event(&json!({
            "type": "message_start",
            "message": {"id": "msg_9", "model": "claude-x", "usage": {"input_tokens": 7}}
        }));
        let think = tr.push_event(&json!({
            "type": "content_block_delta", "index": 0,
            "delta": {"type": "thinking_delta", "thinking": "hmm"}
        }));
        assert_eq!(think[0]["choices"][0]["delta"]["reasoning_content"], "hmm");
        // signature_delta 在 OpenAI 契约无承载 → 零帧
        let sig = tr.push_event(&json!({
            "type": "content_block_delta", "index": 0,
            "delta": {"type": "signature_delta", "signature": "sig=="}
        }));
        assert!(sig.is_empty());
        let md = tr.push_event(&json!({
            "type": "message_delta",
            "delta": {"stop_reason": "end_turn"},
            "usage": {"output_tokens": 3}
        }));
        assert_eq!(md[0]["choices"][0]["finish_reason"], "stop");
        assert_eq!(
            md[1]["choices"].as_array().unwrap().len(),
            0,
            "usage 终帧 choices 为空"
        );
        assert_eq!(md[1]["usage"]["total_tokens"], 10);
        assert!(
            tr.finalize().is_empty(),
            "已收到 stop_reason 则 finalize 不再补帧"
        );
    }

    // ─── VANTAGE_V1 D4:Anthropic 流式事件回聚为官方非流式 message ──────────
    #[test]
    fn assemble_message_merges_blocks_usage_and_tool_input() {
        let head = json!({"index": 1, "type": "tool_use", "id": "toolu_1", "name": "bash",
                         "input": {}});
        let msg = assemble_anthropic_message(vec![
            json!({"type":"message_start","message":{"id":"msg_9","model":"claude-x",
                   "usage":{"input_tokens":12,"cache_read_input_tokens":3}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,
                   "delta":{"type":"text_delta","text":"He"}}),
            json!({"type":"content_block_delta","index":0,
                   "delta":{"type":"text_delta","text":"llo"}}),
            json!({"type":"content_block_start","index":1,"content_block":head}),
            json!({"type":"content_block_delta","index":1,
                   "delta":{"type":"input_json_delta","partial_json":"{\"cmd\":"}}),
            json!({"type":"content_block_delta","index":1,
                   "delta":{"type":"input_json_delta","partial_json":"\"ls\"}"}}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},
                   "usage":{"output_tokens":7}}),
            json!({"type":"message_stop"}),
        ]);
        assert_eq!(msg["id"], "msg_9");
        assert_eq!(msg["model"], "claude-x");
        assert_eq!(msg["stop_reason"], "tool_use");
        assert_eq!(msg["usage"]["input_tokens"], 12);
        assert_eq!(msg["usage"]["output_tokens"], 7, "message_delta 侧必须合入");
        assert_eq!(msg["usage"]["cache_read_input_tokens"], 3);
        let blocks = msg["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["text"], "Hello");
        assert_eq!(blocks[1]["type"], "tool_use");
        assert_eq!(blocks[1]["id"], "toolu_1");
        assert_eq!(
            blocks[1]["input"]["cmd"], "ls",
            "partial_json 必须拼接后解析"
        );
    }

    #[test]
    fn assemble_message_survives_empty_and_broken_streams() {
        let msg = assemble_anthropic_message(vec![]);
        assert_eq!(msg["content"].as_array().unwrap().len(), 0);
        // 坏 JSON 的 partial_json 不得 panic(容错为 {},与既有 parse_maybe_json 同口径)
        let msg = assemble_anthropic_message(vec![
            json!({"type":"content_block_start","index":0,
                   "content_block":{"type":"tool_use","id":"t","name":"n","input":{}}}),
            json!({"type":"content_block_delta","index":0,
                   "delta":{"type":"input_json_delta","partial_json":"not json"}}),
        ]);
        assert_eq!(msg["content"][0]["input"], json!({}));
    }

    #[test]
    fn event_json_skips_done_and_empty() {
        assert!(event_json("{\"type\":\"message_stop\"}").is_some());
        assert!(event_json("[DONE]").is_none());
        assert!(event_json("").is_none());
        assert!(event_json("not-json").is_none());
    }

    #[test]
    fn translator_emits_final_frame_on_stream_end_without_blank_line() {
        // TUNGSTEN_V1 D8:上游断流未留空行时,finish_frames 仍交付挂起 record
        // (旧逐行形态在同一位置零产出 —— usage/收尾丢失)
        let mut tr = AnthropicSseTranslator {
            created: 100,
            ..Default::default()
        };
        let mut out = tr.feed_line(
            b"data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_9\",\"model\":\"claude-x\",\"usage\":{\"input_tokens\":7}}}\n",
        );
        assert!(out.is_empty(), "record 未被空行终结前不得提前产出");
        out.extend(tr.finish_frames());
        assert!(
            out.iter().any(|f| std::str::from_utf8(f)
                .unwrap()
                .contains("\"role\":\"assistant\"")),
            "流尾冲刷必须交付挂起的 message_start"
        );
    }
}

#[cfg(test)]
mod mendelevium_modality_tests {
    use super::*;
    use hermes_core_drivers::wire::{Message, Role};

    /// MENDELEVIUM_V1 D5(令⑪):音频输入在 anthropic wire 上显式拒绝
    /// (`Unsupported` + 稳定前缀 → 网关 422),禁静默文本化。
    #[tokio::test]
    async fn audio_input_is_rejected_before_any_io() {
        let driver = AnthropicDriver::new(reqwest::Client::new());
        let request = UnifiedRequest {
            thinking_param: Default::default(),
            model: "m".into(),
            messages: vec![Message {
                role: Role::User,
                content: Some(serde_json::json!([
                    {"type": "input_audio", "input_audio": {"data": "AAA", "format": "wav"}}
                ])),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                refusal: None,
                audio: None,
                function_call: None,
                extra: serde_json::Value::Null,
            }],
            ..UnifiedRequest::default()
        };
        let credential = ChannelCredential {
            proxy_url: None,
            base_url: String::new(),
            api_key: "k".into(),
            user_agent: String::new(),
            vendor_config: serde_json::Value::Null,
            signing: None,
            envelope: None,
            response_envelope: None,
        };
        let physical = PhysicalModel {
            id: 1,
            vendor_name: "t".into(),
            name: "m".into(),
            config: serde_json::json!({}),
        };
        let policy = hermes_core_drivers::OutboundPolicy::default();
        match driver
            .invoke(
                &credential,
                &physical,
                &request,
                hermes_core_drivers::Protocol::AnthropicMessages,
                &policy,
            )
            .await
        {
            Err(DriverError::Unsupported(m)) => {
                assert!(m.starts_with("modality_unsupported"), "{m}");
            }
            other => panic!("unexpected outcome: {other:?}"),
        }

        // MENDELEVIUM_V1 D8(MD-G3):视频输入同律显式拒绝(422 前缀)
        let video_req = UnifiedRequest {
            thinking_param: Default::default(),
            model: "m".into(),
            messages: vec![Message {
                role: Role::User,
                content: Some(serde_json::json!([
                    {"type": "video_url", "video_url": {"url": "data:video/mp4;base64,BBB"}}
                ])),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                refusal: None,
                audio: None,
                function_call: None,
                extra: serde_json::Value::Null,
            }],
            ..UnifiedRequest::default()
        };
        match driver
            .invoke(
                &credential,
                &physical,
                &video_req,
                hermes_core_drivers::Protocol::AnthropicMessages,
                &policy,
            )
            .await
        {
            Err(DriverError::Unsupported(m)) => {
                assert!(m.starts_with("modality_unsupported"), "{m}");
                assert!(m.contains("video"), "{m}");
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }
}
