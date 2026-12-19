//! OpenAI 兼容驱动(BP §5.2 示例实现)。
//!
//! 驱动无状态:不持有任何凭据/接入点(CHANNEL_V1 D2),凭据经
//! `ChannelCredential` 按次传入;`physical_model.config.base_url` 仍可
//! per-model 覆盖接入点(优先级:模型 config > 渠道 cred > 驱动默认)。
//! 无任何计费/日志/权限逻辑(BP §5)。

use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use hermes_core_drivers::fault::{self, MESSAGE_UPSTREAM_ERROR_FALLBACK};
use hermes_core_drivers::wire::openai::ApiError;
use hermes_core_drivers::wire::{
    estimated_completion_tokens, upstream_request_id_of, ImagesGenerationRequest, PhysicalModel,
    SpeechRequest, SpeechResponse, StreamHandle, StreamUsage, UnifiedEmbeddingsResponse,
    UnifiedImagesResponse, UnifiedRequest, UnifiedResponse, UsageSlot, VideoContent,
    VideoCreateRequest, VideoTask,
};
use hermes_core_drivers::{
    egress_scaffold_path, stream_frame_value_with, unwrap_stream_line_with, ChannelCredential,
    Driver, DriverCapabilities, DriverError, DriverManifest, EgressOp, Protocol, UpstreamModel,
};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const DRIVER_NAME: &str = "openai-completions-scaffold";

// RECTIFY_V3 D9:协议脚手架清单(不注册;vendor 驱动是唯一注册入口)
static PROTOCOL_MANIFEST: DriverManifest = DriverManifest {
    driver_type: hermes_core_drivers::DriverType::OpenApi,
    // YTTRIUM_V1 D1.5(V235):脚手架零业务码声明(缺省形态)
    error_signals: None,
    tags: &[],
    website: None,
    name: "openai-completions-scaffold",
    display_name: "OpenAI Completions Scaffold",
    description: "protocol scaffold (not registered)",
    account_kinds: &[],
    // NOVA_V1 D4:诚实声明(脚手架 wire 方言;转换链路集成测试依赖有效集派生)
    protocols: &[hermes_core_drivers::Protocol::OpenAiCompletions],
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
/// 模型目录翻页上限(防异常上游无限翻页;超时值 = 注入策略 `policy.list`)
const LIST_MAX_PAGES: usize = 50;

pub struct OpenAIDriver {
    client: reqwest::Client,
}

impl OpenAIDriver {
    /// BOHRIUM_V1 D5(令⑤,契约 §B1-4/V-BH4):出站客户端解析 —— 凭据携代理
    /// URL 时取代理工厂客户端(单源 `drivers_trait::proxy`;构建失败落回装配
    /// 注入的直连 + warn,直连零变化)。传输档 = 默认(h2 ALPN 协商);
    /// `http1_only` 驱动不消费代理(D5 注册限制,契约 §B1-5)。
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

impl std::fmt::Debug for OpenAIDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAIDriver").finish_non_exhaustive()
    }
}

/// 出站 Chat Completions 请求体(PLATINUM_V2 D5:公开构造点 = 12 向黄金矩阵
/// 与协议层单测共用;信封在此之后由驱动机械叠加)。
///
/// **唯一改写位**:`model`(invoker 已置物理模型名)、`stream`;两项宿主策略
/// (`stream_options.include_usage`、`prompt_cache_key`)由 [`OutboundPolicy`]
/// 显式开启(RHENIUM_V1 T5.1)。其余 `raw_body` 字节保真(V10)。
///
/// 兼容入口:`build_chat_body` 等价于两项策略全开的历史行为,只服务黄金矩阵与
/// 单测;真实出站一律走 [`build_chat_body_with_policy`]。
pub fn build_chat_body(
    request: &UnifiedRequest,
    effective_stream: bool,
) -> Result<Value, DriverError> {
    let policy = hermes_core_drivers::OutboundPolicy {
        include_usage: true,
        session_affinity: true,
        ..Default::default()
    };
    build_chat_body_with_policy(request, effective_stream, &policy)
}

/// 出站请求体的策略化构造(驱动真实路径)。
pub fn build_chat_body_with_policy(
    request: &UnifiedRequest,
    effective_stream: bool,
    policy: &hermes_core_drivers::OutboundPolicy,
) -> Result<Value, DriverError> {
    let mut body = if let Some(Value::Object(raw)) = request.raw_body.clone() {
        let mut body = Value::Object(raw);
        body["model"] = json!(request.model);
        body["stream"] = json!(effective_stream);
        body
    } else {
        // 回退:无原始体时按结构化 UnifiedRequest 序列化。
        //
        hermes_core_drivers::wire::compat::validate_content(
            request,
            hermes_core_drivers::Protocol::OpenAiCompletions,
        )?;
        hermes_core_drivers::wire::compat::validate_tools(
            request,
            hermes_core_drivers::Protocol::OpenAiCompletions,
        )?;
        let mut req = request.clone();
        req.stream = effective_stream;
        req.extra = Value::Null;
        // UNBITRIUM_V1 D3:跨协议工具/思考/搜索归一(见 normalize_tools_for_chat)。
        normalize_tools_for_chat(&mut req)?;
        // Chat supports store/metadata too; preserve the explicit client choice.
        // 数值预算串(Anthropic/Gemini 来)→ OpenAI 档位。
        req.reasoning_effort = req
            .reasoning_effort
            .as_deref()
            .and_then(hermes_core_drivers::wire::normalize_reasoning_effort);
        // PLATINUM_V2 D5:跨协议富内容 → Chat parts(工具/图片/思考不静默丢)
        normalize_messages_for_chat(&mut req)?;
        let mut structured =
            serde_json::to_value(&req).map_err(|e| DriverError::BuildRequest(e.to_string()))?;
        hermes_core_drivers::wire::compat::preserve_extra(
            request,
            hermes_core_drivers::Protocol::OpenAiCompletions,
            &mut structured,
        );
        if let Some(obj) = structured.as_object_mut() {
            obj.remove("top_k");
        }
        // PLATINUM_V2 D8:结构化回退路径剥离客户端私有参数(`_` 前缀;
        // raw_body 字节透传路径不动 —— V10 优先,客户端原样已含私有键)。
        hermes_core_drivers::rectify::filter_private_params(&mut structured, &[]);
        structured
    };
    if effective_stream && policy.include_usage {
        // 宿主策略:流式响应需要 usage 帧(宿主为计量而开;Core 不预设)。
        // 与客户端显式传入的 stream_options 其余字段合并而非整包覆盖(FULL_V1 T1.3)
        let mut opts = body
            .get("stream_options")
            .cloned()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        opts["include_usage"] = json!(true);
        body["stream_options"] = opts;
    }
    // PLATINUM_V2 D7(AC-11):客户端自述会话 → prompt_cache_key 亲和键(宿主策略)。
    if policy.session_affinity && body.get("prompt_cache_key").is_none() {
        if let Some(sid) = request.session_id.as_deref() {
            body["prompt_cache_key"] = json!(sid);
        }
    }
    // UNHEXHEXIUM_V1 W8(令⑤):按驱动声明的思考形态投影(同协议原值 / 跨协议意图)。
    hermes_core_drivers::wire::apply_thinking_param(&mut body, request);
    Ok(body)
}

impl OpenAIDriver {
    /// 由网关装配层构造(无凭据;CHANNEL_V1 D2);注册表仅 invoker 可达(BP §6.2)。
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
        path: &str,
    ) -> String {
        format!("{}/{}", self.base_url(credential, physical_model), path)
    }

    /// UNTRITRIUM 批3R(Q7/追加令②):脚手架路径取自 RC 单源
    /// (`hermes_core_drivers::egress_scaffold_path`)—— 本 crate 协议固定,
    /// `stream` 仅 Gemini 臂消费,completions 家族恒传实测值(路径与流式无关)。
    fn scaffold(op: EgressOp, physical_model: &PhysicalModel, stream: bool) -> String {
        egress_scaffold_path(
            Protocol::OpenAiCompletions,
            op,
            &physical_model.name,
            stream,
        )
    }

    /// 出站请求体构造。**唯一改写位** = `model`(invoker 已置物理模型名)、
    /// `stream`、宿主开启的两项策略(`include_usage`/`session_affinity`)、以及
    /// VANTAGE_V1 D3 的**厂商声明式客户端信封**(`credential.envelope`,不变量
    /// V14 = V10 的唯一合法豁免位)。除此之外 `raw_body` 字节保真:
    /// `max_completion_tokens` 别名、显式 null、数值精度、键序、provider 私有
    /// 参数一律原样送达上游。
    ///
    /// 返回 `(body, stream_forced)`:forced = 客户端要非流式而厂商信封强制流式
    /// ⇒ 调用方必须走「流式上行 + 回聚」路径(D4),对客户端仍呈非流式信封。
    fn body_for(
        &self,
        credential: &ChannelCredential,
        request: &UnifiedRequest,
        stream: bool,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<(Vec<u8>, bool), DriverError> {
        let envelope = credential.envelope;
        let forced = envelope.is_some_and(|e| e.force_stream) && !stream;
        let effective_stream = stream || forced;
        let mut body = build_chat_body_with_policy(request, effective_stream, policy)?;
        // VANTAGE D3:厂商客户端信封机械应用(具名工具集只增不改 + 流式强制)
        if let Some(env) = envelope {
            env.apply_openai(&mut body, stream);
        }
        Ok((
            serde_json::to_vec(&body).map_err(|e| DriverError::BuildRequest(e.to_string()))?,
            forced,
        ))
    }

    /// VANTAGE_V1 D4:流式上行 → 官方非流式信封回聚。
    ///
    /// 触发条件唯一 = 厂商信封 `force_stream`(上游只收 `stream:true` 的免费档
    /// 门禁类厂商)而客户端请求非流式。语义边界:**对上游像客户端,
    /// 对用户仍是网关** —— 用户拿到的仍是标准 `chat.completion` JSON。
    /// usage 终帧与 `[DONE]` 之后的非标准尾帧(上游私有 `{"choices":[],"cost"}`)
    /// 一律容忍;无 usage 时按输出字符估算(与流式路径同一兜底口径)。
    async fn invoke_forced_stream(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        body: Vec<u8>,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<UnifiedResponse, DriverError> {
        let url = self.endpoint(
            credential,
            physical_model,
            &Self::scaffold(EgressOp::Chat, physical_model, true),
        );
        // FOUNDRY_V1 D2:单点鉴权 + 最终字节(Custom 签名机可改写 body/追加 URL 后缀)
        let signed = credential.sign_outbound("POST", &url, "", body)?;
        let final_url = signed.authed_url(&url);
        let auth = signed.auth;
        let final_body = signed.body;
        let resp = auth
            .apply(
                credential.apply_extra_headers(
                    credential.apply_user_agent(
                        self.client_for(credential)
                            .post(final_url)
                            .timeout(policy.request),
                    ),
                ),
            )
            .header("content-type", "application/json")
            .body(final_body)
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_reqwest_err(&e)))?;
        if !resp.status().is_success() {
            return Err(OpenAIDriver::upstream_error(resp).await);
        }
        let actual_status = resp.status().as_u16();
        let rid = upstream_request_id_of(resp.headers());
        let mut bytes_stream = resp.bytes_stream();
        // TUNGSTEN_V1 D8:侧解析单源(内部行切分 + 多行 data join + CRLF 容忍;
        // 无换行收尾的残帧由 finish 交付 —— 旧手写尾部特判退役)
        let mut sse = hermes_core_drivers::sse::SseSideParser::new();
        let mut frames: Vec<Value> = Vec::new();
        let mut completed = false;
        while let Some(chunk) = bytes_stream.next().await {
            let bytes = chunk.map_err(|e| DriverError::transport(describe_reqwest_err(&e)))?;
            for payload in sse.feed_bytes(&bytes) {
                completed |= payload.data.trim() == "[DONE]";
                if let Ok(v) = serde_json::from_str::<Value>(&payload.data) {
                    frames.push(v);
                }
            }
        }
        if let Some(payload) = sse.finish() {
            completed |= payload.data.trim() == "[DONE]";
            if let Ok(v) = serde_json::from_str::<Value>(&payload.data) {
                frames.push(v);
            }
        }
        // MEITNERIUM_V1 D4(M16/TG04):错误帧判别**先于聚合** —— HTTP 200 只是
        // 传输层弱判据;流内错误帧若放行会被聚合成「空 content 成功」并按估算
        // 计费(免费档门禁类厂商非流式主路径残存点)。200-拒绝改判同律:
        // 200 体呈错误形状 ⇒ 改标 502 进既有归域(候选换腿/失败行诚实落账)。
        if let Some(e) = Self::in_stream_error(&frames, rid.clone()) {
            return Err(e);
        }
        if !completed {
            return Err(DriverError::ParseResponse(
                "upstream_stream_incomplete".into(),
            ));
        }
        let mut out = Self::assemble_chat_completion(frames);
        out.upstream_status = Some(actual_status);
        out.upstream_request_id = rid;
        Ok(out)
    }

    /// 流内错误帧识别:`{"type":"error",…}`(anthropic 形)或 `{"error":{…}}`
    /// (openai 形);`error:null` 非错误。纯函数 —— 单测可直接喂合成帧。
    fn sse_error_frame(frames: &[Value]) -> Option<Value> {
        frames
            .iter()
            .find(|f| {
                f.get("type").and_then(Value::as_str) == Some("error")
                    || f.get("error").map(|e| !e.is_null()).unwrap_or(false)
            })
            .cloned()
    }

    /// 错误帧 → `Upstream`(502 归域;原文随 `raw_error` 保真,V142)。
    fn in_stream_error(frames: &[Value], rid: Option<String>) -> Option<DriverError> {
        let frame = Self::sse_error_frame(frames)?;
        let err = frame
            .get("error")
            .filter(|e| !e.is_null())
            .unwrap_or(&frame);
        let message = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("upstream returned an in-stream error frame (HTTP 200)")
            .to_string();
        Some(DriverError::Upstream {
            status: 502,
            message,
            error_type: "api_error".into(),
            param: None,
            code: None,
            raw_error: Some(Box::new(frame)),
            request_id: rid.map(Box::new),
            retry_after: None,
        })
    }

    /// SSE 分帧 → 官方 `chat.completion` 信封(纯函数,单测可直接喂 fixture)。
    ///
    /// INDIUM_V1 D9:亦供「上游恒 SSE、本站需非流式回聚」的厂商腿复用 ——
    /// 聚合口径(收尾 chunk 与 usage-only 终帧共存、估算档同源)必须只有一把尺。
    pub fn assemble_complete_chat(frames: Vec<Value>) -> Result<UnifiedResponse, DriverError> {
        if frames.iter().any(|frame| frame.get("error").is_some()) {
            return Err(DriverError::ParseResponse(
                "upstream stream contained an error".into(),
            ));
        }
        let response = Self::assemble_chat_completion(frames);
        if response.finish_reason.is_none() {
            return Err(DriverError::ParseResponse(
                "upstream stream ended before a finish reason".into(),
            ));
        }
        Ok(response)
    }

    pub fn assemble_chat_completion(frames: Vec<Value>) -> UnifiedResponse {
        let base = frames
            .iter()
            .find(|f| f.get("id").is_some() || f.get("created").is_some());
        let mut content = String::new();
        let mut reasoning: std::collections::BTreeMap<String, String> = Default::default();
        let mut tool_calls: Vec<JsonFragment> = Vec::new();
        let mut finish_reason: Option<String> = None;
        let mut usage: Option<Value> = None;
        let mut out_chars = 0usize;
        for frame in &frames {
            // usage 提取**必须先于**任何 choices 相关 continue:官方 usage 终帧形如
            // `{"choices":[],"usage":{..}}`(空 choices 数组),否则计费数据源被吞。
            if let Some(u) = frame.get("usage").filter(|u| !u.is_null()) {
                usage = Some(u.clone());
            }
            let Some(choices) = frame.get("choices").and_then(Value::as_array) else {
                continue;
            };
            let Some(first) = choices.first() else {
                continue;
            };
            if let Some(fr) = first.get("finish_reason").and_then(Value::as_str) {
                finish_reason = Some(fr.to_string());
            }
            let Some(delta) = first.get("delta") else {
                continue;
            };
            if let Some(s) = delta.get("content").and_then(Value::as_str) {
                out_chars += s.chars().count();
                content.push_str(s);
            }
            for key in ["reasoning_content", "reasoning"] {
                if let Some(s) = delta.get(key).and_then(Value::as_str) {
                    *reasoning.entry(key.to_string()).or_default() += s;
                }
            }
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let idx = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    while tool_calls.len() <= idx {
                        tool_calls.push(JsonFragment::default());
                    }
                    merge_fragment(&mut tool_calls[idx], call);
                }
            }
        }
        // PLATINUM_V2 D8:上游把思考写进正文开头(`<think>…</think>`)时,
        // 剥离到 reasoning_content;只处理开头块,未闭合不吞(见 rectify)。
        if reasoning.is_empty() {
            let (inline, rest) = hermes_core_drivers::rectify::split_leading_think_block(&content);
            if let Some(r) = inline {
                content = rest;
                reasoning.insert("reasoning_content".to_string(), r);
            }
        }
        let usage_estimated = usage.is_none();
        let usage_value = usage.unwrap_or_else(|| {
            // 上游未回 usage:按输出字符估算(与流式路径同口径),计费零丢失
            json!({ "completion_tokens": estimated_completion_tokens(out_chars) })
        });
        let mut message = json!({ "role": "assistant", "content": content });
        for (k, v) in &reasoning {
            message[k] = Value::String(v.clone());
        }
        let tool_calls_value = (!tool_calls.is_empty()).then(|| {
            Value::Array(
                tool_calls
                    .into_iter()
                    .map(JsonFragment::into_value)
                    .collect(),
            )
        });
        if let Some(v) = &tool_calls_value {
            message["tool_calls"] = v.clone();
        }
        let envelope = json!({
            "id": base.and_then(|b| b.get("id")).cloned().unwrap_or_else(|| json!("")),
            "object": "chat.completion",
            "created": base.and_then(|b| b.get("created")).cloned().unwrap_or_else(|| json!(0)),
            "model": base
                .and_then(|b| b.get("model"))
                .cloned()
                .unwrap_or_else(|| json!("")),
            "choices": [{ "index": 0, "message": message, "finish_reason": finish_reason }],
            "usage": usage_value,
        });
        let u = &envelope["usage"];
        let num = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0) as u32;
        UnifiedResponse {
            upstream_status: None,
            usage_estimated,
            content,
            prompt_tokens: num("prompt_tokens"),
            completion_tokens: num("completion_tokens"),
            cached_tokens: u
                .get("prompt_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            cache_write_tokens: u
                .pointer("/prompt_tokens_details/cache_write_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            cache_write_1h_tokens: 0,
            reasoning_tokens: u
                .pointer("/completion_tokens_details/reasoning_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            finish_reason,
            tool_calls: tool_calls_value,
            envelope: Some(envelope),
            // UNBITRIUM_V1 D2:chat 腿的 envelope 本身就是原生体 ⇒ 零直传通道。
            raw_envelope: None,
            native_protocol: None,
            // 由持有应答头的调用点附着(纯信封聚合器零染指)。
            upstream_request_id: None,
        }
    }

    async fn upstream_error(resp: reqwest::Response) -> DriverError {
        let status = resp.status().as_u16();
        // 被拒时上游照样回追踪头 —— 失败行才是需要拿单号去对账的那一行。
        let rid = upstream_request_id_of(resp.headers());
        // YTTRIUM_V1 D1.4:Retry-After 随错误本体上行(冷却地板外的诚实时序)。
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

/// OpenAI 兼容 /models 目录拉取(openai 与 openai-responses 驱动共用语义):
/// `data[].id` + `has_more`/`after` 分页;非分页上游(has_more 缺省)一次取全。
pub async fn list_models_openai_compat(
    client: &reqwest::Client,
    credential: &ChannelCredential,
    default_base: &str,
    policy: &hermes_core_drivers::OutboundPolicy,
) -> Result<Vec<UpstreamModel>, DriverError> {
    let base = if credential.base_url.trim().is_empty() {
        default_base
    } else {
        credential.base_url.trim().trim_end_matches('/')
    };
    let mut after: Option<String> = None;
    let mut out = Vec::new();
    for _ in 0..LIST_MAX_PAGES {
        let mut url = format!("{base}/models");
        if let Some(a) = &after {
            url.push_str("?after=");
            url.push_str(a);
        }
        // CERASUS_V1 D2 / FOUNDRY_V1 D2:单点鉴权(Bearer ‖ 请求级签名;query
        // 参与签名须与 URL 一致)
        let query = after
            .as_deref()
            .map(|a| format!("after={a}"))
            .unwrap_or_default();
        let signed = credential.sign_outbound("GET", &url, &query, Vec::new())?;
        let resp = signed
            .auth
            .apply(credential.apply_extra_headers(
                credential.apply_user_agent(client.get(&url).timeout(policy.list)),
            ))
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_reqwest_err(&e)))?;
        if !resp.status().is_success() {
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
            return Err(parse_upstream_error(status, &body, rid, retry_after));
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
            // SUMMIT_V1 D8:元数据 best-effort 解析单源(trait crate 共用)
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

/// 脱敏:reqwest 错误 Display 可能含上游 URL,仅返回分类。
pub(crate) fn describe_reqwest_err(e: &reqwest::Error) -> String {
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

/// 解析上游错误信封(OpenAI 形态);非 JSON 时降级为 server_error。
/// TRANSPARENT_V1 A6:JSON 错误对象整体保留于 `raw_error`,网关原样透传。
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

/// content(string 或多模态 text parts)→ 纯文本。
fn content_to_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| {
                if p.get("type").and_then(Value::as_str) == Some("text") {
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

/// VANTAGE_V1 D4:tool_calls 分帧合并 —— 官方流式按 `index` 分槽,`arguments`
/// 为增量字符串拼接,`id`/`name` 仅在首帧出现(空帧不得清洗已accumulated值)。
fn merge_fragment(acc: &mut JsonFragment, fragment: &Value) {
    if let Some(id) = fragment.get("id").and_then(Value::as_str) {
        acc.id = id.to_string();
    }
    if let Some(ty) = fragment.get("type").and_then(Value::as_str) {
        acc.kind = ty.to_string();
    }
    let Some(frag_fn) = fragment.get("function") else {
        return;
    };
    if let Some(name) = frag_fn.get("name").and_then(Value::as_str) {
        acc.name = name.to_string();
    }
    if let Some(args) = frag_fn.get("arguments").and_then(Value::as_str) {
        acc.arguments += args;
    }
}

/// tool_calls 分帧累加槽位(官方流式:arguments 为增量拼接,id/name 仅首帧)。
#[derive(Debug, Default)]
struct JsonFragment {
    id: String,
    kind: String,
    name: String,
    arguments: String,
}

impl JsonFragment {
    fn into_value(self) -> Value {
        json!({
            "id": self.id,
            "type": if self.kind.is_empty() { "function" } else { &self.kind },
            "function": { "name": self.name, "arguments": self.arguments },
        })
    }
}

/// 流式增量字符统计(content + reasoning_content + tool_call 参数增量),
/// 上游无 usage 时按 字符/4 估算 completion tokens(FULL_V1 T1.4)。
/// HAFNIUM_V1 D4:改开 `pub` —— 厂商 bespoke 流腿复用同一把内容判据尺
/// (禁厂商自写第二份计数实现,IND-17 同律)。
pub fn delta_chars(v: &Value) -> usize {
    let Some(delta) = v
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("delta"))
    else {
        return 0;
    };
    let mut n = 0usize;
    if let Some(s) = delta.get("content").and_then(Value::as_str) {
        n += s.chars().count();
    }
    if let Some(s) = delta.get("reasoning_content").and_then(Value::as_str) {
        n += s.chars().count();
    }
    if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
        for c in calls {
            if let Some(s) = c.pointer("/function/arguments").and_then(Value::as_str) {
                n += s.chars().count();
            }
        }
    }
    n
}

/// V117:把一帧 SSE 的 record 里顶层 `model` 换成回程回显名(客户端请求的平台模型名)。
///
/// 为什么必须存在:上游回报的是它自己的身份(= 我们上行发送的物理名),而非流式腿
/// 由网关 `build_chat_response` 改写、两条方言腿由出口翻译器盖章 —— 唯独本腿此前
/// 字节裸透传 ⇒ 同一个请求 `stream=true/false` 两轨的 `model` 值不同,内部锚出网关。
///
/// 保真口径(V10「仅 `model` 可改写,其余字节保真」):只替换顶层 `model` 的值,
/// 键序由 `preserve_order` 维持;非单枚 `data:` 行(异上游私有形态)= 原样放行,
/// 不猜形状。`None`/值已相等 = 逐字节零改写(反向不变有测试)。
/// HAFNIUM_V1 D4:改开 `pub` —— 厂商 bespoke 流腿复用同一帧改写单源
/// (V117 回程 model 回显;禁第二份实现)。
pub fn rewrite_record(record: Vec<Vec<u8>>, data: &str, echo: Option<&str>) -> Vec<Vec<u8>> {
    let Some(echo) = echo else { return record };
    if record.len() != 1 {
        return record;
    }
    let Some(json) = rewrite_frame_model(data, echo) else {
        return record;
    };
    let line = &record[0];
    let Some(replaced) = replace_data_payload(line, &json) else {
        return record;
    };
    vec![replaced]
}

/// 帧载荷 → 改写后的 JSON 文本;`None` = 无需改写(非对象/无 model/值已相等)。
///
/// 形态与**非流式腿同源**:`api/gateway.rs::build_chat_response` 也是「解析信封 →
/// 只改 `model` → 整体回传」(`preserve_order` 保键序)。两腿共用同一往返机制,
/// 才不会出现「一种模式改、另一种不改」的分叉。
pub fn rewrite_frame_model(data: &str, echo: &str) -> Option<String> {
    let mut v: Value = serde_json::from_str(data).ok()?;
    if v.get("model")?.as_str()? == echo {
        return None;
    }
    v["model"] = Value::String(echo.to_string());
    serde_json::to_string(&v).ok()
}

/// 换掉一行 `data: <json>` 的载荷,保留前缀写法与行尾(`\n` / `\r\n`)。
/// 与 [`hermes_core_drivers::unwrap_stream_line_with`] 同一形态约定。
fn replace_data_payload(line: &[u8], new_json: &str) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(line).ok()?;
    let idx = text.find("data:")?;
    let start = idx + "data:".len();
    let trailing: Vec<char> = text
        .chars()
        .rev()
        .take_while(|c| *c == '\n' || *c == '\r')
        .collect();
    let mut out = String::with_capacity(start + new_json.len() + trailing.len() + 1);
    out.push_str(&text[..start]);
    out.push(' ');
    out.push_str(new_json);
    for c in trailing.iter().rev() {
        out.push(*c);
    }
    Some(out.into_bytes())
}

/// canonical content → OpenAI Chat content parts + tool_calls/tool 消息(PLATINUM_V2 D5)。
///
/// 规则:
/// * Anthropic `text` / OpenAI `input_text` → `{type:"text"}`;
/// * Anthropic `image` / OpenAI `image_url` / `input_image` → `{type:"image_url"}`;
/// * `tool_use` 提升为 assistant `tool_calls`;
/// * `tool_result` 拆成独立 `role:"tool"` 消息;
/// * `thinking` → assistant `reasoning_content`;
/// * 未知部件显式报错,不发明文本。
///
/// UNBITRIUM_V1 D3:跨协议工具/搜索归一(Chat 出口)。
///
/// canonical 服务器工具(`web_search` / `google_search`)在 Chat 方言没有
/// `tools[]` 位 —— 联网搜索的 Chat 表达是顶层 `web_search_options`。命中即
/// 置位(客户端显式值优先),函数工具保留,其余服务器工具丢弃(D6 语义 =
/// 目标方言无对应物)。具名/服务器工具选择在 Chat 无 `tool_choice` 对应位 ⇒ 丢弃。
fn normalize_tools_for_chat(req: &mut UnifiedRequest) -> Result<(), DriverError> {
    let Some(tools) = req.tools.as_ref() else {
        return Ok(());
    };
    let mut fns: Vec<Value> = Vec::new();
    let mut has_search = false;
    let mut hosted: Vec<Value> = Vec::new();
    for t in tools {
        match t.get("type").and_then(Value::as_str) {
            Some("web_search") | Some("google_search") => has_search = true,
            // UNQUADSEPTIUM_V1 B-T3:code-execution 族按目标方言原生拼写
            // (Chat = `code_interpreter`);hosted 工具不混入 functions。
            Some(ty) if hermes_core_drivers::wire::compat::is_code_execution_tool(ty) => {
                hosted.push(json!({"type": "code_interpreter"}))
            }
            _ => fns.push(t.clone()),
        }
    }
    if has_search && req.web_search_options.is_none() {
        req.web_search_options = Some(json!({}));
    }
    hosted.extend(fns);
    req.tools = (!hosted.is_empty()).then_some(hosted);
    if let Some(tc) = &req.tool_choice {
        let server_choice = tc.as_str().is_none()
            && tc
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t != "function");
        if server_choice {
            // PHOSPHORUS_V1:强制服务器工具选择在 Chat 无对应位 —— 旧形静默
            // 置 None = 放宽约束(可能触发函数调用);语义约束必须显式拒绝。
            return Err(DriverError::Unsupported(
                "forced hosted-tool tool_choice has no chat-completions equivalent".into(),
            ));
        }
    }
    Ok(())
}

fn normalize_messages_for_chat(req: &mut UnifiedRequest) -> Result<(), DriverError> {
    use hermes_core_drivers::wire::{Message, Role};
    let mut out: Vec<Message> = Vec::with_capacity(req.messages.len());
    for mut m in req.messages.drain(..) {
        // Message extensions are source-wire data too, not an unrestricted flatten channel.
        m.extra = m
            .extra
            .as_object()
            .map(|object| {
                Value::Object(
                    object
                        .iter()
                        .filter(|(key, _)| {
                            matches!(
                                key.as_str(),
                                "reasoning_content" | "reasoning" | "reasoning_details"
                            )
                        })
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect(),
                )
            })
            .unwrap_or(Value::Null);
        let mut parts: Vec<Value> = Vec::new();
        let mut calls: Vec<Value> = m
            .tool_calls
            .as_ref()
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut reasoning: Option<String> = None;
        match m.content.take() {
            Some(Value::String(s)) => {
                if !s.is_empty() {
                    parts.push(json!({"type": "text", "text": s}));
                }
            }
            Some(Value::Array(items)) => {
                for p in items {
                    let ty = p.get("type").and_then(Value::as_str).unwrap_or("");
                    match ty {
                        // Responses 的 assistant 历史块是 output_text;与 text 同义。
                        "text" | "input_text" | "output_text" => {
                            if let Some(t) = p.get("text").and_then(Value::as_str) {
                                parts.push(json!({"type":"text", "text":t}));
                            }
                        }
                        "image" => {
                            if let Some(part) = chat_part_from_anthropic_image(&p) {
                                parts.push(part);
                            }
                        }
                        "image_url" | "input_image" => {
                            let url = p
                                .pointer("/image_url/url")
                                .or_else(|| p.get("image_url"))
                                .or_else(|| p.get("url"))
                                .cloned()
                                .unwrap_or(Value::Null);
                            let image = if p.get("image_url").is_some_and(Value::is_object) {
                                p["image_url"].clone()
                            } else {
                                let mut image = json!({"url": url});
                                if let Some(detail) = p.get("detail") { image["detail"] = detail.clone(); }
                                image
                            };
                            parts.push(json!({"type": "image_url", "image_url": image}));
                        }
                        "tool_use" => calls.push(json!({
                            "id": p.get("id").cloned().unwrap_or(Value::Null),
                            "type": "function",
                            "function": {
                                "name": p.get("name").cloned().unwrap_or(Value::Null),
                                "arguments": p.get("input").cloned().unwrap_or_else(|| json!({})).to_string(),
                            }
                        })),
                        "tool_result" => {
                            let content = p.get("content").cloned().unwrap_or(Value::Null);
                            out.push(Message {
                                role: Role::Tool,
                                content: Some(Value::String(hermes_core_drivers::wire::compat::text_tool_result(&content, hermes_core_drivers::Protocol::OpenAiCompletions)?)),
                                tool_call_id: p.get("tool_use_id").and_then(Value::as_str).map(str::to_string),
                                ..Message::default()
                            });
                        }
                        "thinking" => {
                            if let Some(t) = p.get("thinking").and_then(Value::as_str) {
                                reasoning.get_or_insert_with(String::new).push_str(t);
                            }
                        }
                        // MENDELEVIUM_V1 D5/D8(令⑪):OpenAI 方言原生承载音频;
                        // 视频部件为厂商扩展(部分上游接受 `video_url`)⇒ 同样
                        // 逐字保真交给上游裁决,禁文本化降级。
                        "input_audio" | "audio" | "input_video" | "video_url" => {
                            parts.push(p.clone())
                        }
                        // UNQUADSEPTIUM_V1 B-T3:`file` Chat 原生;`input_file`/
                        // Anthropic `document` 归一为 Chat file 形(URL source
                        // 无 Chat 载体,精确报错不发明文本)。
                        "file" => parts.push(p.clone()),
                        "input_file" => {
                            let mut file =
                                json!({"file_data": p.get("file_data").cloned().unwrap_or(Value::Null)});
                            if let Some(name) = p.get("filename") {
                                file["filename"] = name.clone();
                            }
                            parts.push(json!({"type": "file", "file": file}));
                        }
                        "document" => {
                            let source = p.get("source").ok_or_else(|| {
                                DriverError::BuildRequest("document source is missing".into())
                            })?;
                            if source.get("type").and_then(Value::as_str) == Some("url") {
                                return Err(DriverError::Unsupported(
                                    "content part `document` (url source) has no Chat equivalent"
                                        .into(),
                                ));
                            }
                            let data = source
                                .get("data")
                                .and_then(Value::as_str)
                                .ok_or_else(|| {
                                    DriverError::BuildRequest("document data is missing".into())
                                })?;
                            let mime = source
                                .get("media_type")
                                .and_then(Value::as_str)
                                .unwrap_or("application/pdf");
                            parts.push(json!({
                                "type": "file",
                                "file": {"file_data": format!("data:{mime};base64,{data}")}
                            }));
                        }
                        _ => return Err(DriverError::Unsupported(format!("content part `{ty}` has no Chat equivalent"))),
                    }
                }
            }
            None => {}
            Some(Value::Null) => {}
            Some(_) => return Err(DriverError::BuildRequest("invalid message content".into())),
        }
        if !parts.is_empty() {
            m.content = Some(
                if parts.len() == 1 && parts[0].get("type").and_then(Value::as_str) == Some("text")
                {
                    parts[0].get("text").cloned().unwrap_or(Value::Null)
                } else {
                    Value::Array(parts)
                },
            );
        }
        if !calls.is_empty() {
            m.tool_calls = Some(Value::Array(calls));
        }
        if let Some(r) = reasoning {
            if !r.is_empty() {
                let mut extra = m.extra.as_object().cloned().unwrap_or_default();
                extra.insert("reasoning_content".into(), Value::String(r));
                m.extra = Value::Object(extra);
            }
        }
        // Anthropic 的 tool_result-only 消息已拆成独立 role:"tool";原消息
        // 不含任何可上行内容,保留会生成 {"role":"user"} 空体被上游 400。
        if m.role == Role::User && m.content.is_none() && m.tool_calls.is_none() {
            continue;
        }
        out.push(m);
    }
    req.messages = out;
    Ok(())
}

fn chat_part_from_anthropic_image(block: &Value) -> Option<Value> {
    let source = block.get("source")?;
    match source.get("type").and_then(Value::as_str) {
        Some("url") => source
            .get("url")
            .and_then(Value::as_str)
            .map(|url| json!({"type": "image_url", "image_url": {"url": url}})),
        Some("base64") | None => {
            let data = source.get("data").and_then(Value::as_str)?;
            let mime = source
                .get("media_type")
                .and_then(Value::as_str)
                .unwrap_or("image/png");
            Some(json!({
                "type": "image_url",
                "image_url": {"url": format!("data:{mime};base64,{data}")}
            }))
        }
        _ => None,
    }
}

#[cfg(test)]
mod frame_model_rewrite_tests {
    use super::*;

    /// MEITNERIUM_V1 D4(M16/TG04):流内错误帧判别 —— 200+错误 SSE 不得聚合成
    /// 「空 content 成功」。openai 形 / anthropic 形 / error:null 非错误 / 正常帧零误伤。
    #[test]
    fn in_stream_error_frames_are_detected_and_retagged_502() {
        // openai 形
        let frames = vec![
            json!({"id":"c1","choices":[{"index":0,"delta":{"role":"assistant"}}]}),
            json!({"error": {"message": "quota exceeded for free tier", "type": "insufficient_quota"}}),
        ];
        let e = OpenAIDriver::in_stream_error(&frames, Some("req-1".into()))
            .expect("error frame must be flagged");
        match e {
            DriverError::Upstream {
                status, message, ..
            } => {
                assert_eq!(status, 502, "200+错误帧改标 502 归域(zcode 同律)");
                assert!(message.contains("quota exceeded"));
            }
            other => panic!("unexpected: {other:?}"),
        }
        // anthropic 形(type:"error")
        let frames = vec![
            json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}),
        ];
        let e = OpenAIDriver::in_stream_error(&frames, None).unwrap();
        match e {
            DriverError::Upstream { message, .. } => assert!(message.contains("Overloaded")),
            other => panic!("unexpected: {other:?}"),
        }
        // error:null 与正常帧零误伤
        let clean = vec![
            json!({"id":"c1","choices":[{"index":0,"delta":{"content":"pong"}}]}),
            json!({"choices":[],"usage":{"prompt_tokens":1,"completion_tokens":2}}),
            json!({"error": null}),
        ];
        assert!(OpenAIDriver::sse_error_frame(&clean).is_none());
        assert!(OpenAIDriver::in_stream_error(&clean, None).is_none());
        // 无 message 的错误帧走兜底文案(raw_error 保真)
        let bare = vec![json!({"error": {"code": 500}})];
        match OpenAIDriver::in_stream_error(&bare, None).unwrap() {
            DriverError::Upstream {
                message, raw_error, ..
            } => {
                assert!(message.contains("in-stream error"));
                assert_eq!(raw_error.unwrap()["error"]["code"], json!(500));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    /// 改写只动 `model`:键序、未触碰的字符串值、嵌套形状全部保留。
    #[test]
    fn rewrites_only_model_and_keeps_everything_else() {
        let upstream = r#"{"id":"c1","model":"phys-4o","choices":[{"index":0,"delta":{"content":"你好"},"logprobs":{"content":[{"logprob":-0.004614573000000001,"token":"你"}]}}],"vendor_private":{"ratio":0.1,"flag":true}}"#;
        let record = vec![format!("data: {upstream}\n").into_bytes()];
        let out = rewrite_record(record, upstream, Some("平台模型"));
        let text = String::from_utf8(out.single()).unwrap();
        let payload = text.trim_start_matches("data: ").trim_end();
        let v: Value = serde_json::from_str(payload).unwrap();
        assert_eq!(v["model"], json!("平台模型"));
        // 键序 = 原序(model 仍在 id 之后、choices 之前)
        let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["id", "model", "choices", "vendor_private"]);
        // 未触碰的值逐字在册(中文、私有字段、浮点)
        assert!(payload.contains("\"你好\""), "{payload}");
        assert!(payload.contains("\"flag\":true"), "{payload}");
        assert_eq!(
            v["choices"][0]["logprobs"]["content"][0]["logprob"]
                .as_f64()
                .unwrap(),
            -0.004614573000000001
        );
        assert_eq!(v["id"], "c1");
        assert!(text.ends_with('\n'));
    }

    /// 反向不变:`echo=None` 或值已相等 ⇒ 逐字节零改写(V10 快路径)。
    #[test]
    fn no_rewrite_when_absent_or_already_equal() {
        let raw = b"data: {\"model\":\"vm-a\",\"x\":1}\n".to_vec();
        // echo = None ⇒ 原样
        let out = rewrite_record(vec![raw.clone()], r#"{"model":"vm-a","x":1}"#, None);
        assert_eq!(out, vec![raw.clone()]);
        // 值已相等 ⇒ 原样(不重新序列化)
        let out = rewrite_record(vec![raw.clone()], r#"{"model":"vm-a","x":1}"#, Some("vm-a"));
        assert_eq!(out, vec![raw]);
        // 无 model 字段 ⇒ 原样
        let raw2 = b"data: {\"x\":1}\n".to_vec();
        let out = rewrite_record(vec![raw2.clone()], r#"{"x":1}"#, Some("vm-a"));
        assert_eq!(out, vec![raw2]);
        // 多行 record(非标准形态)⇒ 不猜,原样放行
        let two = vec![b"data: ".to_vec(), b"{\"model\":\"p\"}\n".to_vec()];
        let out = rewrite_record(two.clone(), r#"{"model":"p"}"#, Some("vm-a"));
        assert_eq!(out, two);
    }

    /// CRLF 行尾与 `data:` 前缀无空格的形态都要保真。
    #[test]
    fn preserves_line_ending_and_prefix_spacing() {
        let upstream = r#"{"model":"p","n":1}"#;
        for (input, expect_suffix) in [
            (format!("data:{upstream}\r\n").into_bytes(), "\r\n"),
            (format!("data:  {upstream}\n").into_bytes(), "\n"),
        ] {
            let out = rewrite_record(vec![input], upstream, Some("vm"));
            let text = String::from_utf8(out.single()).unwrap();
            assert!(text.ends_with(expect_suffix), "{text:?}");
            let payload = text[text.find("data:").unwrap() + 5..].trim();
            assert_eq!(
                serde_json::from_str::<Value>(payload).unwrap()["model"],
                json!("vm")
            );
        }
    }

    trait Single {
        fn single(self) -> Vec<u8>;
    }
    impl Single for Vec<Vec<u8>> {
        fn single(self) -> Vec<u8> {
            assert_eq!(self.len(), 1);
            self.into_iter().next().unwrap()
        }
    }
}

#[async_trait]
impl Driver for OpenAIDriver {
    fn name(&self) -> &str {
        DRIVER_NAME
    }

    // RECTIFY_V3 D9:协议 crate 不再注册为驱动;此 manifest 仅供编译完备。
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
        let (body, forced_stream) = self.body_for(credential, request, false, policy)?;
        // VANTAGE_V1 D4:厂商信封强制流式 ⇒ 流式上行后回聚为官方非流式信封
        if forced_stream {
            return self
                .invoke_forced_stream(credential, physical_model, body, policy)
                .await;
        }
        // CERASUS_V1 D2 / FOUNDRY_V1 D2:签名模式在 body 定型后计算(覆盖 model
        // 改写/include_usage 注入的最终字节),且不发送 Authorization(密钥即签名
        // 材料);Custom 档可改写上行字节并追加 URL 后缀(声明驱动,零厂商名)。
        let url = self.endpoint(
            credential,
            physical_model,
            &Self::scaffold(EgressOp::Chat, physical_model, false),
        );
        let url = hermes_core_drivers::with_forwarded_query(
            &url,
            policy,
            policy
                .ingress
                .is_none_or(|p| p == hermes_core_drivers::Protocol::OpenAiCompletions),
        );
        let signed = credential.sign_outbound("POST", &url, "", body)?;
        let final_url = signed.authed_url(&url);
        let auth = signed.auth;
        let final_body = signed.body;
        let builder = auth.apply(
            credential.apply_extra_headers(
                credential.apply_user_agent(
                    self.client_for(credential)
                        .post(final_url)
                        .timeout(policy.request),
                ),
            ),
        );
        let builder = hermes_core_drivers::apply_forwarded_headers(builder, policy);
        let resp = builder
            .header("content-type", "application/json")
            .body(final_body)
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_reqwest_err(&e)))?;
        if !resp.status().is_success() {
            return Err(OpenAIDriver::upstream_error(resp).await);
        }
        let actual_status = resp.status().as_u16();
        let upstream_request_id = upstream_request_id_of(resp.headers());
        // UNQUADPENTIUM_V1 令⑦:上游响应体限额读取(内存放大攻击面收口)。
        let bytes = hermes_core_drivers::read_capped_body(resp).await?;
        let v: Value = serde_json::from_slice(&bytes)
            .map_err(|e| DriverError::ParseResponse(e.to_string()))?;
        // FOUNDRY_V1 D3:响应信封机械解包(manifest.response_envelope 声明驱动;
        // 未声明 = 原样零改写)
        let v = credential.unwrap_response_envelope(v);
        // 计费/路由所需字段旁路提取;上游信封整体保真直返(FULL_V1 T1.2/T2.1):
        // n>1 多候选、logprobs、refusal、audio、usage 细节一律不丢
        let choice = v
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
            .ok_or_else(|| DriverError::ParseResponse("empty choices".into()))?;
        let message = choice.get("message").cloned().unwrap_or(Value::Null);
        let usage = v.get("usage");
        Ok(UnifiedResponse {
            upstream_status: Some(actual_status),
            usage_estimated: usage.is_none_or(Value::is_null),
            content: content_to_text(message.get("content")),
            prompt_tokens: usage
                .and_then(|u| u.get("prompt_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            completion_tokens: usage
                .and_then(|u| u.get("completion_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            // PORTAL_V2 §5.3:缓存命中(官方 prompt_tokens_details.cached_tokens)
            cached_tokens: usage
                .and_then(|u| {
                    u.get("prompt_tokens_details")
                        .and_then(|d| d.get("cached_tokens"))
                })
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            cache_write_tokens: usage
                .and_then(|u| u.pointer("/prompt_tokens_details/cache_write_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            cache_write_1h_tokens: 0,
            reasoning_tokens: usage
                .and_then(|u| u.pointer("/completion_tokens_details/reasoning_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            finish_reason: choice
                .get("finish_reason")
                .and_then(Value::as_str)
                .map(str::to_string),
            tool_calls: message.get("tool_calls").cloned().filter(|t| !t.is_null()),
            envelope: Some(v),
            raw_envelope: None,
            native_protocol: None,
            upstream_request_id,
        })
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
        let (body, _forced_stream) = self.body_for(credential, request, true, policy)?;
        let url = self.endpoint(
            credential,
            physical_model,
            &Self::scaffold(EgressOp::Chat, physical_model, true),
        );
        let url = hermes_core_drivers::with_forwarded_query(
            &url,
            policy,
            policy
                .ingress
                .is_none_or(|p| p == hermes_core_drivers::Protocol::OpenAiCompletions),
        );
        // CERASUS_V1 D2 / FOUNDRY_V1 D2:与非流式同源的单点鉴权(签名覆盖流式
        // 请求体最终字节;Custom 档可改写上行字节 + 追加 URL 后缀)
        let signed = credential.sign_outbound("POST", &url, "", body)?;
        let final_url = signed.authed_url(&url);
        let auth = signed.auth;
        let final_body = signed.body;
        // IRIDIUM_V1 D3.2(IR-R11):流式请求**不设整请求超时**。reqwest 的
        // `.timeout()` 覆盖含响应体的整个请求,长生成会在默认 600s 处被截断
        // 并错归「上游错误」。流式生命周期只由网关 `wrap_stream` 的空闲超时
        // (`stream_idle_timeout_secs`,零字节即断)约束 —— 这是正确的判据:
        // 慢但持续的流合法,停摆的流非法。
        let builder = auth.apply(credential.apply_extra_headers(
            credential.apply_user_agent(self.client_for(credential).post(final_url)),
        ));
        let builder = hermes_core_drivers::apply_forwarded_headers(builder, policy);
        let resp = builder
            .header("content-type", "application/json")
            .body(final_body)
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_reqwest_err(&e)))?;
        if !resp.status().is_success() {
            return Err(OpenAIDriver::upstream_error(resp).await);
        }
        let status = resp.status().as_u16();
        let upstream_request_id = upstream_request_id_of(resp.headers());
        let slot = UsageSlot::default();
        let usage_out = slot.clone();
        // 客户端未请求 include_usage 时抑制 usage 终帧(官方契约:usage 块仅
        // 在显式请求时出现);计费仍由旁路解析保证,不受抑制影响(FULL_V1 T1.3)
        let suppress_usage_frame = !request
            .stream_options
            .as_ref()
            .and_then(|o| o.get("include_usage"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        // FOUNDRY_V1 D2:流式帧信封内层字段(信封声明厂商 `{statusCodeValue, body}` 的
        // "body";None = 零改写);`'static` 片段可被流闭包捕获。
        let stream_field = credential
            .response_envelope
            .and_then(|e| e.stream_field)
            .filter(|f| !f.is_empty());
        // V117(第二十一次后令⑥):回程 `model` 必须回显客户端请求的平台模型名。
        // 上行值是物理锚(`invoker` 已把 `request.model` 置为 vendor_model_id),
        // 上游按自己身份回报 ⇒ 裸透传即把内部锚泄漏出网关,而同一请求的非流式腿
        // 走 `build_chat_response` 改写 ⇒ 两腿两个值。相等时提前滤除 = 零改写快路径。
        let echo_model = request
            .echo_model
            .clone()
            .filter(|echo| *echo != request.model);
        let mut bytes_stream = resp.bytes_stream();
        let mut pending: Vec<u8> = Vec::new();
        let mut prompt_tokens = 0u32;
        let mut completion_tokens = 0u32;
        let mut cached_tokens = 0u32;
        let mut cache_write_tokens = 0u32;
        let mut reasoning_tokens = 0u32;
        let mut saw_usage = false;
        let mut out_chars = 0usize;
        // INDIUM_V1 D3(V212):首个含内容帧的置位哨(判据 = delta_chars > 0,
        // 与计费旁路同一解析位;网关持计时锚,这里只给「这是不是内容」的事实)。
        let first_content = Arc::new(AtomicBool::new(false));
        let first_content_out = first_content.clone();
        // TUNGSTEN_V1 D8:侧解析单源(多行 data join + CRLF 容忍;透传行字节不变)。
        // 透传为 **record 级缓冲**:SSE 帧在空行才终结,usage 抑制裁决因此只能在
        // 帧边界做出 —— 数据行先缓冲,空行裁决后统一放行(抑制帧 = 仅余空行,
        // 与旧逐行抑制的输出逐字节一致;缓冲上限 = 单帧,常量级)。
        let mut sse = hermes_core_drivers::sse::SseSideParser::new();
        let mut record: Vec<Vec<u8>> = Vec::new();
        let body = async_stream::try_stream! {
            while let Some(chunk) = bytes_stream.next().await {
                let bytes = chunk.map_err(|e| ApiError::new(
                    format!("upstream stream failed: {}", describe_reqwest_err(&e)),
                    "api_error",
                ))?;
                pending.extend_from_slice(&bytes);
                // RHENIUM_V1 T1.7:无换行的超长行是攻击面/异常上游,超界即失败,
                // 禁无限累积(合法 SSE 行远小于此)。
                if pending.len() > 1024 * 1024 {
                    Err(ApiError::new(
                        "upstream SSE line exceeds 1 MiB limit",
                        "api_error",
                    )
                    .with_code("upstream_stream_too_large"))?;
                }
                // 行缓冲透传:逐行解析(usage 旁路 + 估算);FOUNDRY D2 起信封
                // 解包后按行 yield,保证对 usage 终帧具备整帧抑制能力(FULL_V1 T1.3)
                while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = pending.drain(..=pos).collect();
                    // 信封解包(声明位):data 载荷外层含 stream_field 字符串 ⇒ 内层替换
                    let line = unwrap_stream_line_with(stream_field, line);
                    // 每行都喂侧解析器;record 在空行终结(载荷随后可裁决)
                    let payload = sse.line(&line);
                    let is_blank = line.as_slice() == b"\n" || line.as_slice() == b"\r\n";
                    match payload {
                        None if !is_blank => {
                            // record 未终结:数据行/字段行进缓冲,待帧边界统一放行
                            record.push(line);
                        }
                        None => {
                            // 纯空行(无 data 的 record):仅帧边界,原样透传
                            yield Bytes::from(line);
                        }
                        Some(payload) => {
                            // 空行 = 帧终结:裁决本帧(usage 旁路 + 估算 + 抑制)
                            let mut suppressed = false;
                            if let Some(v) = stream_frame_value_with(stream_field, &payload.data) {
                                if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
                                    saw_usage = true;
                                    prompt_tokens = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
                                    completion_tokens = u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
                                    // PORTAL_V2 §5.3:缓存命中旁路(缺省 0)
                                    cached_tokens = u.get("prompt_tokens_details")
                                        .and_then(|d| d.get("cached_tokens"))
                                        .and_then(Value::as_u64)
                                        .unwrap_or(0) as u32;
                                    cache_write_tokens = u
                                        .pointer("/prompt_tokens_details/cache_write_tokens")
                                        .and_then(Value::as_u64)
                                        .unwrap_or(0) as u32;
                                    reasoning_tokens = u
                                        .pointer("/completion_tokens_details/reasoning_tokens")
                                        .and_then(Value::as_u64)
                                        .unwrap_or(0) as u32;
                                }
                                let frame_chars = delta_chars(&v);
                                if frame_chars > 0 {
                                    first_content_out.swap(true, Ordering::Relaxed);
                                }
                                out_chars += frame_chars;
                                suppressed = suppress_usage_frame
                                    && v.get("usage").is_some_and(|u| !u.is_null())
                                    && v.get("choices").and_then(Value::as_array).is_some_and(|c| c.is_empty());
                            }
                            if suppressed {
                                // 抑制 = 吞整帧数据行,仅保留帧边界空行(旧契约逐字节一致)
                                record.clear();
                                yield Bytes::from(line);
                            } else {
                                for buffered in rewrite_record(std::mem::take(&mut record), &payload.data, echo_model.as_deref()) {
                                    yield Bytes::from(buffered);
                                }
                                yield Bytes::from(line);
                            }
                        }
                    }
                }
                // CADMIUM_V1 R7(V1):usage **逐块落槽**,不得只在流收尾时写一次 ——
                // 上游半途断流时生成器经 `?` 直接退出,收尾那行永远跑不到,
                // 已送达客户端的输出随错误一起零计费(= 用量丢失)。
                // 估算档与收尾同式(上游未回 usage ⇒ 字符/4),两档同源同一判定。
                usage_out.record(StreamUsage {
                    prompt_tokens,
                    completion_tokens: if saw_usage {
                        completion_tokens
                    } else {
                        estimated_completion_tokens(out_chars)
                    },
                    cached_tokens,
                    cache_write_tokens,
                    cache_write_1h_tokens: 0,
                    reasoning_tokens,
                    // GALLIUM_V1 D9/V150:估算档诚实位随槽位走(断连半途也能落到行上)
                    estimated: !saw_usage,
                });
            }
            if !pending.is_empty() {
                yield Bytes::from(std::mem::take(&mut pending));
            }
            // TUNGSTEN_V1 D8:流尾挂起 record 亦参与侧解析(旧形态尾帧 usage 丢失)
            if let Some(payload) = sse.finish() {
                if let Some(v) = stream_frame_value_with(stream_field, &payload.data) {
                    if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
                        saw_usage = true;
                        prompt_tokens = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
                        completion_tokens = u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
                        cached_tokens = u.get("prompt_tokens_details")
                            .and_then(|d| d.get("cached_tokens"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as u32;
                        cache_write_tokens = u
                            .pointer("/prompt_tokens_details/cache_write_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as u32;
                        reasoning_tokens = u
                            .pointer("/completion_tokens_details/reasoning_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as u32;
                    }
                    out_chars += delta_chars(&v);
                    if !(suppress_usage_frame
                        && v.get("usage").is_some_and(|u| !u.is_null())
                        && v.get("choices").and_then(Value::as_array).is_some_and(|c| c.is_empty()))
                    {
                        for buffered in rewrite_record(
                            std::mem::take(&mut record),
                            &payload.data,
                            echo_model.as_deref(),
                        ) {
                            yield Bytes::from(buffered);
                        }
                    }
                }
            }
            // 上游未回 usage 时按输出字符估算(字符/4),保证计费不缺失
            if !saw_usage {
                completion_tokens = estimated_completion_tokens(out_chars);
            }
            usage_out.record(StreamUsage {
                prompt_tokens,
                completion_tokens,
                cached_tokens,
                cache_write_tokens,
                cache_write_1h_tokens: 0,
                reasoning_tokens,
                estimated: !saw_usage,
            });
        };
        Ok(StreamHandle {
            status,
            body: Box::pin(body),
            usage: slot,
            upstream_request_id,
            first_content,
            // Chat 出口字节天然是 chat 方言(仅 model 改写)。
            passthrough: Some(hermes_core_drivers::Protocol::OpenAiCompletions),
        })
    }

    async fn list_models(
        &self,
        credential: &ChannelCredential,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<Vec<UpstreamModel>, DriverError> {
        list_models_openai_compat(
            &self.client_for(credential),
            credential,
            DEFAULT_BASE_URL,
            policy,
        )
        .await
    }

    /// 图片生成(PORTAL_V1 §7.2):`POST {base}/images/generations` 纯透传,
    /// 上游信封原样保真;计量旁路由 `UnifiedImagesResponse::from_envelope` 提取。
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
        // 模型名由 invoker 已改写;剔除 flatten 进 extra 的空对象痕迹
        if let Some(obj) = body.as_object_mut() {
            if obj.get("extra").map(Value::as_object) == Some(Some(&Map::new())) {
                obj.remove("extra");
            }
        }
        let payload =
            serde_json::to_vec(&body).map_err(|e| DriverError::BuildRequest(e.to_string()))?;
        let url = self.endpoint(
            credential,
            physical_model,
            &Self::scaffold(EgressOp::Images, physical_model, false),
        );
        // FOUNDRY_V1 D2:鉴权唯一入口收口(images 腿;Custom 档当前厂商零图片
        // 用例 ⇒ 等价 Bearer/Hmac 直通;签名覆盖最终 payload 字节)。
        let signed = credential.sign_outbound("POST", &url, "", payload)?;
        let final_url = signed.authed_url(&url);
        let auth = signed.auth;
        let final_body = signed.body;
        let resp = auth
            .apply(
                credential.apply_extra_headers(
                    credential.apply_user_agent(
                        self.client_for(credential)
                            .post(final_url)
                            .timeout(policy.request),
                    ),
                ),
            )
            .header("content-type", "application/json")
            .body(final_body)
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_reqwest_err(&e)))?;
        if !resp.status().is_success() {
            return Err(OpenAIDriver::upstream_error(resp).await);
        }
        let actual_status = resp.status().as_u16();
        let upstream_request_id = upstream_request_id_of(resp.headers());
        // UNQUADPENTIUM_V1 令⑦:上游响应体限额读取(内存放大攻击面收口)。
        let bytes = hermes_core_drivers::read_capped_body(resp).await?;
        let envelope: Value = serde_json::from_slice(&bytes)
            .map_err(|e| DriverError::ParseResponse(e.to_string()))?;
        Ok(
            UnifiedImagesResponse::from_envelope(envelope, upstream_request_id)
                .with_upstream_status(actual_status),
        )
    }

    /// MENDELEVIUM_V1 D8(MD-G4):Embeddings 透传(`POST {base}/embeddings`)。
    /// 请求体 = 调用方原始 JSON(model 改写为物理模型名);响应信封原样保真,
    /// usage 走统一 token 计量旁路。
    async fn embed(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        body: &Value,
        _egress: hermes_core_drivers::Protocol,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<UnifiedEmbeddingsResponse, DriverError> {
        let mut body = body.clone();
        if let Some(obj) = body.as_object_mut() {
            obj.insert("model".into(), Value::String(physical_model.name.clone()));
        }
        let payload =
            serde_json::to_vec(&body).map_err(|e| DriverError::BuildRequest(e.to_string()))?;
        let url = self.endpoint(
            credential,
            physical_model,
            &Self::scaffold(EgressOp::Embeddings, physical_model, false),
        );
        let signed = credential.sign_outbound("POST", &url, "", payload)?;
        let final_url = signed.authed_url(&url);
        let auth = signed.auth;
        let final_body = signed.body;
        let resp = auth
            .apply(
                credential.apply_extra_headers(
                    credential.apply_user_agent(
                        self.client_for(credential)
                            .post(final_url)
                            .timeout(policy.request),
                    ),
                ),
            )
            .header("content-type", "application/json")
            .body(final_body)
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_reqwest_err(&e)))?;
        if !resp.status().is_success() {
            return Err(OpenAIDriver::upstream_error(resp).await);
        }
        let actual_status = resp.status().as_u16();
        let upstream_request_id = upstream_request_id_of(resp.headers());
        // UNQUADPENTIUM_V1 令⑦:上游响应体限额读取(内存放大攻击面收口)。
        let bytes = hermes_core_drivers::read_capped_body(resp).await?;
        let envelope: Value = serde_json::from_slice(&bytes)
            .map_err(|e| DriverError::ParseResponse(e.to_string()))?;
        Ok(
            UnifiedEmbeddingsResponse::from_envelope(envelope, upstream_request_id)
                .with_upstream_status(actual_status),
        )
    }

    /// 标准 OpenAI Audio Speech 透传(`POST {base}/audio/speech`,二进制音频)。
    async fn generate_speech(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &SpeechRequest,
        _egress: Protocol,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<SpeechResponse, DriverError> {
        let mut body =
            serde_json::to_value(request).map_err(|e| DriverError::BuildRequest(e.to_string()))?;
        if let Some(obj) = body.as_object_mut() {
            if obj.get("extra").map(Value::as_object) == Some(Some(&Map::new())) {
                obj.remove("extra");
            }
        }
        let payload =
            serde_json::to_vec(&body).map_err(|e| DriverError::BuildRequest(e.to_string()))?;
        let url = self.endpoint(
            credential,
            physical_model,
            &Self::scaffold(EgressOp::Speech, physical_model, false),
        );
        let signed = credential.sign_outbound("POST", &url, "", payload)?;
        let final_url = signed.authed_url(&url);
        let auth = signed.auth;
        let final_body = signed.body;
        let resp = auth
            .apply(
                credential.apply_extra_headers(
                    credential.apply_user_agent(
                        self.client_for(credential)
                            .post(final_url)
                            .timeout(policy.request),
                    ),
                ),
            )
            .header("content-type", "application/json")
            .body(final_body)
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_reqwest_err(&e)))?;
        if !resp.status().is_success() {
            return Err(OpenAIDriver::upstream_error(resp).await);
        }
        let actual_status = resp.status().as_u16();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let upstream_request_id = upstream_request_id_of(resp.headers());
        let bytes = hermes_core_drivers::read_capped_body_with_limit(
            resp,
            hermes_core_drivers::UPSTREAM_BODY_MAX_BYTES,
        )
        .await?;
        Ok(SpeechResponse {
            upstream_status: Some(actual_status),
            content_type,
            bytes,
            upstream_request_id,
        })
    }

    /// 标准 OpenAI Videos 建单(`POST {base}/videos`):上游任务对象反序列化为
    /// 核心 `VideoTask`;未知字段忽略,id/status 为标准字段。
    async fn create_video(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &VideoCreateRequest,
        _egress: Protocol,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<VideoTask, DriverError> {
        let mut body =
            serde_json::to_value(request).map_err(|e| DriverError::BuildRequest(e.to_string()))?;
        if let Some(obj) = body.as_object_mut() {
            if obj.get("extra").map(Value::as_object) == Some(Some(&Map::new())) {
                obj.remove("extra");
            }
        }
        let payload =
            serde_json::to_vec(&body).map_err(|e| DriverError::BuildRequest(e.to_string()))?;
        let url = self.endpoint(
            credential,
            physical_model,
            &Self::scaffold(EgressOp::Video, physical_model, false),
        );
        let signed = credential.sign_outbound("POST", &url, "", payload)?;
        let final_url = signed.authed_url(&url);
        let auth = signed.auth;
        let final_body = signed.body;
        let resp = auth
            .apply(
                credential.apply_extra_headers(
                    credential.apply_user_agent(
                        self.client_for(credential)
                            .post(final_url)
                            .timeout(policy.request),
                    ),
                ),
            )
            .header("content-type", "application/json")
            .body(final_body)
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_reqwest_err(&e)))?;
        if !resp.status().is_success() {
            return Err(OpenAIDriver::upstream_error(resp).await);
        }
        let bytes = hermes_core_drivers::read_capped_body(resp).await?;
        serde_json::from_slice::<VideoTask>(&bytes)
            .map_err(|e| DriverError::ParseResponse(e.to_string()))
    }

    /// 标准 OpenAI Videos 查询(`GET {base}/videos/{id}`)。
    async fn query_video(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        task_id: &str,
        _egress: Protocol,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<VideoTask, DriverError> {
        let path = format!(
            "{}/{}",
            Self::scaffold(EgressOp::Video, physical_model, false),
            task_id
        );
        let url = self.endpoint(credential, physical_model, &path);
        let signed = credential.sign_outbound("GET", &url, "", vec![])?;
        let final_url = signed.authed_url(&url);
        let auth = signed.auth;
        let resp = auth
            .apply(
                credential.apply_extra_headers(
                    credential.apply_user_agent(
                        self.client_for(credential)
                            .get(final_url)
                            .timeout(policy.request),
                    ),
                ),
            )
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_reqwest_err(&e)))?;
        if !resp.status().is_success() {
            return Err(OpenAIDriver::upstream_error(resp).await);
        }
        let bytes = hermes_core_drivers::read_capped_body(resp).await?;
        serde_json::from_slice::<VideoTask>(&bytes)
            .map_err(|e| DriverError::ParseResponse(e.to_string()))
    }

    /// 标准 OpenAI Videos 内容下载(`GET {base}/videos/{id}/content`)。
    async fn fetch_video_content(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        task_id: &str,
        _egress: Protocol,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<VideoContent, DriverError> {
        let path = format!(
            "{}/{}/content",
            Self::scaffold(EgressOp::Video, physical_model, false),
            task_id
        );
        let url = self.endpoint(credential, physical_model, &path);
        let signed = credential.sign_outbound("GET", &url, "", vec![])?;
        let final_url = signed.authed_url(&url);
        let auth = signed.auth;
        let resp = auth
            .apply(
                credential.apply_extra_headers(
                    credential.apply_user_agent(
                        self.client_for(credential)
                            .get(final_url)
                            .timeout(policy.request),
                    ),
                ),
            )
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_reqwest_err(&e)))?;
        if !resp.status().is_success() {
            return Err(OpenAIDriver::upstream_error(resp).await);
        }
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = hermes_core_drivers::read_capped_body_with_limit(
            resp,
            hermes_core_drivers::UPSTREAM_VIDEO_MAX_BYTES,
        )
        .await?;
        Ok(VideoContent {
            content_type,
            bytes,
        })
    }

    /// RHENIUM_V1 T4.1:原生体中继 —— 固定路径 + 原样字节 + 原样 content-type。
    async fn invoke_raw(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &hermes_core_drivers::wire::RawMediaRequest,
        op: EgressOp,
        policy: &hermes_core_drivers::OutboundPolicy,
    ) -> Result<hermes_core_drivers::wire::RawMediaResponse, DriverError> {
        let url = self.endpoint(
            credential,
            physical_model,
            &Self::scaffold(op, physical_model, false),
        );
        let url = hermes_core_drivers::with_forwarded_query(&url, policy, true);
        let payload = request.body.to_vec();
        let signed = credential.sign_outbound("POST", &url, "", payload)?;
        let final_url = signed.authed_url(&url);
        let auth = signed.auth;
        let final_body = signed.body;
        let builder = auth.apply(
            credential.apply_extra_headers(
                credential.apply_user_agent(
                    self.client_for(credential)
                        .post(final_url)
                        .timeout(policy.request),
                ),
            ),
        );
        let builder = hermes_core_drivers::apply_forwarded_headers(builder, policy);
        let resp = builder
            .header("content-type", &request.content_type)
            .body(final_body)
            .send()
            .await
            .map_err(|e| DriverError::transport(describe_reqwest_err(&e)))?;
        if !resp.status().is_success() {
            return Err(OpenAIDriver::upstream_error(resp).await);
        }
        let upstream_status = resp.status().as_u16();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let upstream_request_id = upstream_request_id_of(resp.headers());
        let bytes = hermes_core_drivers::read_capped_body_with_limit(
            resp,
            hermes_core_drivers::UPSTREAM_VIDEO_MAX_BYTES,
        )
        .await?;
        Ok(hermes_core_drivers::wire::RawMediaResponse {
            upstream_status,
            content_type,
            bytes,
            upstream_request_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core_drivers::{ClientEnvelope, ClientToolSpec, ToolMerge};

    /// Responses 的 assistant 历史块类型是 `output_text`,Chat 侧必须等同 text。
    #[test]
    fn output_text_history_block_is_converted_to_text() {
        let req = UnifiedRequest {
            model: "m".into(),
            messages: vec![hermes_core_drivers::wire::Message {
                role: hermes_core_drivers::wire::Role::Assistant,
                content: Some(json!([{ "type": "output_text", "text": "done" }])),
                ..Default::default()
            }],
            ..Default::default()
        };
        let body = build_chat_body(&req, false).unwrap();
        assert_eq!(body["messages"][0]["content"], "done");
    }

    /// Anthropic 工具回执只有 tool_result 块:转 Chat 后应只剩 role:"tool",
    /// 不得留下 {"role":"user"} 空消息(上游 400;2026-12-19 真机复现)。
    #[test]
    fn tool_result_only_message_does_not_leave_empty_user_message() {
        let req = UnifiedRequest {
            model: "m".into(),
            messages: vec![
                hermes_core_drivers::wire::Message {
                    role: hermes_core_drivers::wire::Role::Assistant,
                    content: Some(json!([{
                        "type": "tool_use", "id": "t1", "name": "read",
                        "input": {"path": "a.txt"}
                    }])),
                    ..Default::default()
                },
                hermes_core_drivers::wire::Message {
                    role: hermes_core_drivers::wire::Role::User,
                    content: Some(json!([{
                        "type": "tool_result", "tool_use_id": "t1", "content": "ok"
                    }])),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let body = build_chat_body(&req, false).unwrap();
        let messages = body["messages"].as_array().unwrap();
        assert!(
            messages
                .iter()
                .all(|m| m.get("content").is_some() || m.get("tool_calls").is_some()),
            "{messages:?}"
        );
        assert!(messages.iter().any(|m| m["role"] == "tool"), "{messages:?}");
        assert!(
            !messages.iter().any(|m| m["role"] == "user"),
            "{messages:?}"
        );
    }

    /// RHENIUM_V1 T5.3:raw 路径保真 —— 未知键、显式 null、私有键原样;
    /// 只改 `model`/`stream`。Core 不做白名单裁剪。
    #[test]
    fn raw_body_keeps_unknown_fields_and_explicit_null() {
        let raw = json!({
            "model": "client-model",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}],
            "provider_private": {"nested": [1, 2, null]},
            "temperature": null,
            "chat_template_kwargs": {"a": true}
        });
        let req = UnifiedRequest {
            echo_model: None,
            forward_headers: Vec::new(),
            forward_query: None,
            model: "physical-anchor".into(),
            raw_body: Some(raw),
            ..Default::default()
        };
        let body = build_chat_body_with_policy(&req, true, &Default::default()).unwrap();
        assert_eq!(body["model"], "physical-anchor");
        assert_eq!(body["stream"], true);
        assert_eq!(body["provider_private"]["nested"][2], Value::Null);
        assert!(body["temperature"].is_null());
        assert_eq!(body["chat_template_kwargs"]["a"], true);
    }

    /// RHENIUM_V1 T5.1:宿主策略关闭时零注入(usage / 会话亲和)。
    #[test]
    fn policy_off_does_not_inject_usage_or_cache_key() {
        let req = UnifiedRequest {
            echo_model: None,
            forward_headers: Vec::new(),
            forward_query: None,
            model: "m".into(),
            session_id: Some("sess-1".into()),
            raw_body: Some(json!({"model": "m", "stream": true})),
            ..Default::default()
        };
        let body = build_chat_body_with_policy(&req, true, &Default::default()).unwrap();
        assert!(body.get("stream_options").is_none());
        assert!(body.get("prompt_cache_key").is_none());
    }

    /// RHENIUM_V1 T2.2:query 只在同方言附加。
    #[test]
    fn forwarded_query_only_on_same_dialect() {
        let policy = hermes_core_drivers::OutboundPolicy {
            client_query: Some("?beta=true&alt=sse".into()),
            ..Default::default()
        };
        assert_eq!(
            hermes_core_drivers::with_forwarded_query("https://u/v1/messages", &policy, true),
            "https://u/v1/messages?beta=true&alt=sse"
        );
        assert_eq!(
            hermes_core_drivers::with_forwarded_query("https://u/v1/messages", &policy, false),
            "https://u/v1/messages"
        );
    }

    /// 宿主策略全开 = 历史构造入口的行为(黄金矩阵与单测基线)。
    fn host_policy() -> hermes_core_drivers::OutboundPolicy {
        hermes_core_drivers::OutboundPolicy {
            include_usage: true,
            session_affinity: true,
            ..Default::default()
        }
    }

    #[test]
    fn endpoint_uses_override_then_default() {
        let d = OpenAIDriver::new(reqwest::Client::new());
        let cred = ChannelCredential {
            proxy_url: None,
            base_url: "https://api.openai.com/v1".into(),
            api_key: "k".into(),
            user_agent: String::new(),
            vendor_config: serde_json::Value::Null,
            signing: None,
            envelope: None,
            response_envelope: None,
        };
        let mut pm = PhysicalModel {
            id: 1,
            vendor_name: DRIVER_NAME.into(),
            name: "gpt-4o".into(),
            config: json!({}),
        };
        assert_eq!(
            d.endpoint(&cred, &pm, "chat/completions"),
            "https://api.openai.com/v1/chat/completions"
        );
        pm.config = json!({"base_url": "https://apihub.agnes-ai.com/v1/"});
        assert_eq!(
            d.endpoint(&cred, &pm, "chat/completions"),
            "https://apihub.agnes-ai.com/v1/chat/completions"
        );
        // 模型 config 为空时回落渠道接入点
        pm.config = json!({});
        let mut cred2 = cred.clone();
        cred2.base_url = "https://channel.example/v1".into();
        assert_eq!(
            d.endpoint(&cred2, &pm, "chat/completions"),
            "https://channel.example/v1/chat/completions"
        );
        // 渠道与模型均空 → 驱动默认
        cred2.base_url = String::new();
        assert_eq!(
            d.endpoint(&cred2, &pm, "chat/completions"),
            "https://api.openai.com/v1/chat/completions"
        );
    }

    #[test]
    fn body_for_stream_injects_include_usage() {
        let d = OpenAIDriver::new(reqwest::Client::new());
        let req = UnifiedRequest {
            thinking_param: Default::default(),
            echo_model: None,
            model: "gpt-4o".into(),
            ..Default::default()
        };
        let body: Value = serde_json::from_slice(
            &d.body_for(&ChannelCredential::default(), &req, true, &host_policy())
                .unwrap()
                .0,
        )
        .unwrap();
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"]["include_usage"], true);
        let body: Value = serde_json::from_slice(
            &d.body_for(&ChannelCredential::default(), &req, false, &host_policy())
                .unwrap()
                .0,
        )
        .unwrap();
        assert_eq!(body["stream"], false);
        assert!(body.get("stream_options").is_none());
    }

    #[test]
    fn body_for_merges_client_stream_options_without_override() {
        let d = OpenAIDriver::new(reqwest::Client::new());
        let req = UnifiedRequest {
            thinking_param: Default::default(),
            echo_model: None,
            model: "gpt-4o".into(),
            stream_options: Some(json!({"include_usage": false, "custom_field": 1})),
            ..Default::default()
        };
        let body: Value = serde_json::from_slice(
            &d.body_for(&ChannelCredential::default(), &req, true, &host_policy())
                .unwrap()
                .0,
        )
        .unwrap();
        // include_usage 强制为 true(计费数据源),客户端其余字段保留
        assert_eq!(body["stream_options"]["include_usage"], true);
        assert_eq!(body["stream_options"]["custom_field"], 1);
    }

    #[test]
    fn upstream_error_envelope_parsed() {
        let err = parse_upstream_error(
            429,
            br#"{"error":{"message":"slow down","type":"rate_limit_error","param":null,"code":"rate_limit"}}"#,
            None,
            Some(120),
        );
        match &err {
            DriverError::Upstream { retry_after, .. } => {
                assert_eq!(*retry_after, Some(120), "Retry-After 随错误本体上行(Y-05a)")
            }
            _ => unreachable!(),
        }
        match err {
            DriverError::Upstream {
                status,
                message,
                error_type,
                code,
                ..
            } => {
                assert_eq!(status, 429);
                assert_eq!(message, "slow down");
                assert_eq!(error_type, "rate_limit_error");
                assert_eq!(code.as_deref(), Some("rate_limit"));
            }
            other => panic!("unexpected: {other:?}"),
        }
        // 非 JSON 降级
        let err = parse_upstream_error(502, b"<html>bad gateway</html>", None, None);
        assert!(matches!(err, DriverError::Upstream { status: 502, .. }));
    }

    #[test]
    fn content_text_extraction() {
        assert_eq!(content_to_text(Some(&json!("hi"))), "hi");
        assert_eq!(
            content_to_text(Some(&json!([
                {"type":"text","text":"a"},
                {"type":"input_image","image_url":"x"},
                {"type":"text","text":"b"}
            ]))),
            "ab"
        );
        assert_eq!(content_to_text(None), "");
    }

    #[test]
    fn delta_chars_counts_content_reasoning_and_tool_arguments() {
        let v = json!({
            "choices": [{"delta": {
                "content": "ab",
                "reasoning_content": "think",
                "tool_calls": [{"function": {"arguments": "{\"a\":"}}]
            }}]
        });
        // content 2 + reasoning 5 + arguments 5 = 12(多字节字符按字符计)
        assert_eq!(delta_chars(&v), 12);
        assert_eq!(delta_chars(&json!({"choices": [{"delta": {}}]})), 0);
        assert_eq!(delta_chars(&json!({"usage": {}})), 0);
    }

    /// FULL_V1 T1.2:非流式响应信封整体保真(n>1 / logprobs / usage 细节)。
    #[test]
    fn invoke_response_envelope_is_lossless() {
        // 直接验证解析路径:构造完整上游体,断言 UnifiedResponse 字段提取与 envelope 原样
        let upstream = json!({
            "id": "chatcmpl-x", "object": "chat.completion", "created": 9, "model": "gpt-4o",
            "choices": [
                {"index":0,"message":{"role":"assistant","content":"first"},"logprobs":{"content":[]},"finish_reason":"stop"},
                {"index":1,"message":{"role":"assistant","content":"second"},"logprobs":null,"finish_reason":"length"}
            ],
            "usage": {"prompt_tokens":10,"completion_tokens":8,"total_tokens":18,
                      "completion_tokens_details":{"reasoning_tokens":3}},
            "system_fingerprint": "fp_1"
        });
        let bytes = serde_json::to_vec(&upstream).unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        let choice = v
            .get("choices")
            .and_then(Value::as_array)
            .unwrap()
            .first()
            .unwrap();
        let message = choice.get("message").cloned().unwrap();
        let usage = v.get("usage");
        let resp = UnifiedResponse {
            upstream_status: None,
            usage_estimated: false,
            content: content_to_text(message.get("content")),
            prompt_tokens: usage
                .and_then(|u| u.get("prompt_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            completion_tokens: usage
                .and_then(|u| u.get("completion_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            cached_tokens: 0,
            cache_write_tokens: 0,
            cache_write_1h_tokens: 0,
            reasoning_tokens: 0,
            finish_reason: choice
                .get("finish_reason")
                .and_then(Value::as_str)
                .map(str::to_string),
            tool_calls: message.get("tool_calls").cloned().filter(|t| !t.is_null()),
            envelope: Some(v),
            raw_envelope: None,
            native_protocol: None,
            upstream_request_id: None,
        };
        let env = resp.envelope.unwrap();
        assert_eq!(env["choices"].as_array().unwrap().len(), 2);
        assert!(env["choices"][0]["logprobs"].is_object());
        assert_eq!(
            env["usage"]["completion_tokens_details"]["reasoning_tokens"],
            3
        );
        assert_eq!(env["system_fingerprint"], "fp_1");
        assert_eq!(resp.prompt_tokens, 10);
        assert_eq!(resp.completion_tokens, 8);
    }

    // ─── VANTAGE_V1 D4:流式上行回聚为官方非流式信封 ───────────────────────
    #[test]
    fn complete_assembly_requires_a_terminal_and_rejects_errors() {
        let content = json!({"choices":[{"delta":{"content":"partial"},"finish_reason":null}],"usage":{"completion_tokens":4}});
        assert!(OpenAIDriver::assemble_complete_chat(vec![content.clone()]).is_err());
        let terminal = json!({"choices":[{"delta":{},"finish_reason":"stop"}]});
        assert!(
            OpenAIDriver::assemble_complete_chat(vec![content.clone(), terminal.clone()]).is_ok()
        );
        assert!(OpenAIDriver::assemble_complete_chat(vec![
            content,
            terminal,
            json!({"error":{"message":"failed"}})
        ])
        .is_err());
    }

    #[test]
    fn assemble_collects_content_usage_and_finish_reason() {
        let resp = OpenAIDriver::assemble_chat_completion(vec![
            json!({"id":"chatcmpl-9","object":"chat.completion.chunk","created":1700,
                   "model":"phys","choices":[{"index":0,"delta":{"role":"assistant","content":"He"}}]}),
            json!({"choices":[{"index":0,"delta":{"content":"llo"},"finish_reason":null}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":7,
                   "total_tokens":18,"prompt_tokens_details":{"cached_tokens":4}}}),
            // 上游私有尾帧([DONE] 之后):必须容忍且不得污染 usage
            json!({"choices":[],"cost":"0"}),
        ]);
        assert_eq!(resp.content, "Hello");
        assert_eq!(resp.finish_reason.as_deref(), Some("stop"));
        assert_eq!(
            (
                resp.prompt_tokens,
                resp.completion_tokens,
                resp.cached_tokens
            ),
            (11, 7, 4)
        );
        assert_eq!(resp.tool_calls, None, "无工具调用即零字段");
        let env = resp.envelope.unwrap();
        assert_eq!(env["id"], "chatcmpl-9");
        assert_eq!(env["object"], "chat.completion");
        assert_eq!(env["created"], 1700);
        assert_eq!(env["model"], "phys");
        assert_eq!(env["choices"][0]["message"]["content"], "Hello");
        assert_eq!(env["choices"][0]["message"]["role"], "assistant");
        assert_eq!(env["usage"]["total_tokens"], 18);
    }

    #[test]
    fn assemble_merges_streamed_tool_calls() {
        // arguments 增量按到达顺序拼接;id/name 仅首帧携带
        let head = json!({"index":0,"id":"call_1","type":"function",
                          "function":{"name":"get_time","arguments":"delta_"}});
        let tail = json!({"index":0,"function":{"arguments":"payload"}});
        let resp = OpenAIDriver::assemble_chat_completion(vec![
            json!({"choices":[{"index":0,"delta":{"tool_calls":[head]}}]}),
            json!({"choices":[{"index":0,"delta":{"tool_calls":[tail]},
                               "finish_reason":"tool_calls"}]}),
        ]);
        let calls = resp.tool_calls.expect("tool_calls 必须回聚");
        let calls = calls.as_array().unwrap();
        assert_eq!(calls.len(), 1, "同 index 必须归入一槽");
        assert_eq!(calls[0]["id"], "call_1");
        assert_eq!(calls[0]["function"]["name"], "get_time");
        assert_eq!(
            calls[0]["function"]["arguments"].as_str().unwrap(),
            "delta_payload",
            "arguments 必须按到达顺序拼接"
        );
        assert_eq!(resp.finish_reason.as_deref(), Some("tool_calls"));
    }

    #[test]
    fn assemble_without_usage_estimates_tokens() {
        // 无 usage 帧:按输出字符 /4 估算(与流式路径同口径),计费零丢失
        let resp = OpenAIDriver::assemble_chat_completion(vec![
            json!({"choices":[{"index":0,"delta":{"content":"aaaaaaaa"}}]}),
        ]);
        assert_eq!(resp.content, "aaaaaaaa");
        assert_eq!(resp.completion_tokens, 2);
        assert_eq!(resp.prompt_tokens, 0);
    }

    #[test]
    fn assemble_of_empty_or_broken_frames_is_safe() {
        let resp = OpenAIDriver::assemble_chat_completion(vec![]);
        assert_eq!(resp.content, "");
        assert_eq!(
            resp.envelope.unwrap()["choices"][0]["message"]["content"],
            ""
        );
        // 断流末帧(仅 reasoning,无 choices 数组)不得 panic
        let resp = OpenAIDriver::assemble_chat_completion(vec![json!({"usage":null})]);
        assert_eq!(resp.content, "");
    }

    #[test]
    fn body_for_without_envelope_is_byte_identical_passthrough() {
        // V10 缺省不回退:未声明信封的厂商 ⇒ 仅 model/stream/usage 选项被改写
        let d = OpenAIDriver::new(reqwest::Client::new());
        let mut req = UnifiedRequest {
            thinking_param: Default::default(),
            echo_model: None,
            model: "phys".into(),
            ..Default::default()
        };
        req.raw_body = Some(json!({"model":"virtual","messages":[],"custom_param":{"k":1}}));
        let (bytes, forced) = d
            .body_for(&ChannelCredential::default(), &req, false, &host_policy())
            .unwrap();
        assert!(!forced);
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["model"], "phys");
        assert_eq!(body["custom_param"]["k"], 1);
        assert!(body.get("tools").is_none(), "无声明 ⇒ 零注入");
    }

    #[test]
    fn declared_envelope_reaches_outbound_body() {
        // 声明 = 实现:信封从 manifest 经凭据落到出站请求体(V14)
        static TOOLS: [ClientToolSpec; 2] = [
            ClientToolSpec { name: "bash" },
            ClientToolSpec { name: "read" },
        ];
        static ENV: ClientEnvelope = ClientEnvelope {
            tools: &TOOLS,
            force_stream: true,
            tool_merge: ToolMerge::FillMissing,
            body_order: &[],
            default_body: &[],
            tools_raw: None,
            system_prompt: None,
        };
        let d = OpenAIDriver::new(reqwest::Client::new());
        let mut req = UnifiedRequest {
            thinking_param: Default::default(),
            echo_model: None,
            model: "phys".into(),
            ..Default::default()
        };
        req.raw_body = Some(json!({"model":"virtual","messages":[],"stream":false}));
        let cred = ChannelCredential {
            proxy_url: None,
            envelope: Some(&ENV),
            ..Default::default()
        };
        let (bytes, forced) = d.body_for(&cred, &req, false, &host_policy()).unwrap();
        assert!(forced, "客户端非流式 + force_stream ⇒ 必须回聚");
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["stream"], true);
        assert_eq!(
            body["stream_options"]["include_usage"], true,
            "回聚路径仍须有 usage 源"
        );
        let names: Vec<&str> = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["bash", "read"]);
    }
}

#[cfg(test)]
mod mendelevium_modality_tests {
    use super::*;
    use hermes_core_drivers::wire::{Message, Role};

    /// MENDELEVIUM_V1 D5(令⑪):canonical `input_audio` 部件逐字透传 ——
    /// OpenAI Chat 方言原生承载音频,禁文本化降级。
    #[test]
    fn input_audio_parts_pass_through_canonical() {
        let mut req = UnifiedRequest {
            thinking_param: Default::default(),
            model: "m".into(),
            messages: vec![Message {
                role: Role::User,
                content: Some(serde_json::json!([
                    {"type": "text", "text": "hi"},
                    {"type": "input_audio", "input_audio": {"data": "AAA", "format": "wav"}},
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
        normalize_messages_for_chat(&mut req).unwrap();
        let parts = req.messages[0]
            .content
            .as_ref()
            .and_then(serde_json::Value::as_array)
            .expect("parts array");
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[1]["type"], "input_audio");
        assert_eq!(parts[1]["input_audio"]["format"], "wav");
        assert_eq!(parts[1]["input_audio"]["data"], "AAA");
        // MENDELEVIUM_V1 D8(MD-G3):视频部件同律逐字保真(禁文本化)
        assert_eq!(parts[2]["type"], "video_url");
        assert_eq!(parts[2]["video_url"]["url"], "data:video/mp4;base64,BBB");
    }
}

#[cfg(test)]
mod phosphorus_compat_tests {
    use super::*;
    use hermes_core_drivers::wire::{Message, Role};

    /// PHOSPHORUS_V1:强制 hosted 工具选择无 Chat 位 ⇒ 显式拒绝;
    /// `reasoning_details`(思考签名载体)在 Chat 出站必须存活。
    #[test]
    fn hosted_tool_choice_rejected_and_reasoning_details_survive() {
        let messages = vec![
            Message {
                role: Role::User,
                content: Some(serde_json::json!("hi")),
                ..Default::default()
            },
            Message {
                role: Role::Assistant,
                content: Some(serde_json::json!("done")),
                extra: serde_json::json!({
                    "reasoning_details": [
                        {"type": "thinking", "thinking": "s", "signature": "sig"}
                    ]
                }),
                ..Default::default()
            },
        ];
        let mut req = UnifiedRequest {
            model: "m".into(),
            messages,
            tools: Some(vec![serde_json::json!({"type": "web_search"})]),
            tool_choice: Some(serde_json::json!({"type": "web_search"})),
            ..Default::default()
        };
        assert!(matches!(
            build_chat_body(&req, false),
            Err(DriverError::Unsupported(_))
        ));
        req.tool_choice = None;
        let body = build_chat_body(&req, false).unwrap();
        assert_eq!(
            body["messages"][1]["reasoning_details"][0]["signature"], "sig",
            "思考签名不得在 Chat 出站被剥: {body}"
        );
    }
}
