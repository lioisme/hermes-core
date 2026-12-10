//! RADON_V1 D2 — 厂商驱动共享技术底座(非驱动;零 `inventory` 注册)。
//!
//! 全部 vendor crate 只声明事实(计数住 Cargo.toml/workspace 成员,禁散文复述)(manifest / 目录 / 缺省 Base URL / OAuth),
//! 协议编解码与出站纪律全部复用 `protocols/*` 脚手架与 trait 单点:
//! * 驱动零共享可变态(C9)、零自建 HTTP client(C10);
//! * 驱动实例由装配层注入 `reqwest::Client`;
//! * 声明 = 实现:目录能力/来源/协议集全部由 [`VendorSpec`] 机械导出。
//!
//! 本 crate 刻意**不**提交 `DriverRegistration`/`DriverI18n` —— 它不构成第 23 家
//! 驱动;`vendor_registration_parity` D3-1 的精确闭集把本目录排除在 drivers 之外。

use async_trait::async_trait;
use hermes_core_drivers::wire::{
    ImagesGenerationRequest, PhysicalModel, SpeechRequest, SpeechResponse, StreamHandle,
    UnifiedEmbeddingsResponse, UnifiedImagesResponse, UnifiedRequest, UnifiedResponse,
    VideoContent, VideoCreateRequest, VideoTask,
};
use hermes_core_drivers::{
    CatalogFetch, CatalogSource, CatalogSpec, ChannelCredential, Driver, DriverCapabilities,
    DriverError, DriverManifest, OutboundPolicy, Protocol, UpstreamModel,
};
pub use hermes_core_protocol_anthropic_messages::AnthropicAuth;
use hermes_core_protocol_anthropic_messages::AnthropicDriver;
use hermes_core_protocol_gemini::ingress::{build_gemini_body, parse_gemini_response};
use hermes_core_protocol_openai_completions::OpenAIDriver;
use hermes_core_protocol_openai_responses::ResponsesDriver;

/// 一家厂商的静态事实集(编译期常量;驱动运行期零厂商名分支)。
pub struct VendorSpec {
    pub manifest: &'static DriverManifest,
    /// 远端目录声明(与 `catalog_snapshot` 二选一;可同时声明,快照优先)。
    pub catalog: Option<&'static CatalogSpec>,
    /// 内嵌静态目录(离线兜底;必须诚实声明,见 trait 文档)。
    pub catalog_snapshot: Option<&'static [&'static str]>,
    /// 厂商私有目录形状(`list_models` 覆写位;声明可见)。
    pub catalog_bespoke: bool,
    /// UNBITRIUM_V1 D6:厂商不接受的请求参数(声明 = 机械剥离)。闭集 =
    /// temperature / top_p / top_k(采样族;结构化字段 + raw_body 双剥离)。
    /// 证据源:上游 400 `Unsupported parameter`(实测 2026-11-13,业主令⑭)。
    pub drop_request_params: &'static [&'static str],
    /// UNHEXHEXIUM_V1 W8(令⑤):出站 `thinking` 方言形态声明。缺省
    /// `PassThrough`(客户端原形透传,零回归);不接受思考的上游声明 `Drop`,
    /// 要求布尔/对象/`enable_thinking` 的上游声明对应形态,由协议出站投影。
    /// 声明与行为同源:投影单源 = `hermes_core_drivers::wire::apply_thinking_param`。
    pub thinking_param: hermes_core_drivers::wire::ThinkingParam,
    /// WO-150 T6(业主令⑥):anthropic-messages 腿的鉴权档(声明 = 实现)。
    /// 缺省 = `XApiKey`(官方 Anthropic 风格);Bearer 型 Key 的厂商(如 moss
    /// 的 `sk-` 直发)声明 `Bearer`。
    pub anthropic_auth: AnthropicAuth,
}

/// 通用厂商驱动:按 `egress` 分派协议脚手架,目录按声明机械拉取。
pub struct VendorDriver {
    spec: &'static VendorSpec,
    openai: OpenAIDriver,
    responses: ResponsesDriver,
    anthropic: AnthropicDriver,
    client: reqwest::Client,
}

impl VendorDriver {
    /// BOHRIUM_V1 D5(令⑤,契约 §B1-4/V-BH4):出站客户端解析 —— 凭据携代理
    /// URL 时取代理工厂客户端(单源 `drivers_trait::proxy`;构建失败落回装配
    /// 注入的直连 + warn)。仅服务 VendorDriver 自持的腿(gemini/目录);
    /// OpenAI/Responses/Anthropic 腿由各自 scaffold 的 `client_for` 解析。
    fn client_for(&self, credential: &ChannelCredential) -> reqwest::Client {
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

impl std::fmt::Debug for VendorDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VendorDriver(")?;
        f.write_str(self.spec.manifest.name)?;
        f.write_str(")")
    }
}

impl VendorDriver {
    /// UNBITRIUM_V1 D6:声明式参数剥离(`VendorSpec.drop_request_params`;闭集
    /// = 采样族)。结构化字段 + `raw_body` 双剥离 —— 原生直传体不剥等于白剥
    /// (raw 字节保真优先级更高)。上游 400 `Unsupported parameter` 类问题在
    /// 声明位根治,协议层零厂商名(FND-5)。
    fn apply_param_policy<'a>(
        &self,
        request: &'a UnifiedRequest,
    ) -> std::borrow::Cow<'a, UnifiedRequest> {
        // UNHEXHEXIUM_V1 W8(令⑤):`drop_request_params` 含 `thinking` 等价于
        // `ThinkingParam::Drop`(历史声明保留,语义统一到声明位)。
        let thinking_param = if self.spec.drop_request_params.contains(&"thinking") {
            hermes_core_drivers::wire::ThinkingParam::Drop
        } else {
            self.spec.thinking_param
        };
        if self.spec.drop_request_params.is_empty()
            && thinking_param == hermes_core_drivers::wire::ThinkingParam::PassThrough
        {
            return std::borrow::Cow::Borrowed(request);
        }
        let mut req = request.clone();
        req.thinking_param = thinking_param;
        for key in self.spec.drop_request_params {
            match *key {
                "temperature" => req.temperature = None,
                "top_p" => req.top_p = None,
                "top_k" => req.top_k = None,
                _ => {}
            }
            if let Some(obj) = req
                .raw_body
                .as_mut()
                .and_then(serde_json::Value::as_object_mut)
            {
                obj.shift_remove(*key);
            }
        }
        // Drop 声明必须同时清 canonical 推理意图:跨协议路径由各方言 builder
        // 重建 thinking/reasoning,不清等于剥离声明失效(moss 实证)。
        if thinking_param == hermes_core_drivers::wire::ThinkingParam::Drop {
            req.reasoning_effort = None;
            req.reasoning_budget_tokens = None;
        }
        std::borrow::Cow::Owned(req)
    }

    pub fn new(spec: &'static VendorSpec, client: reqwest::Client) -> Self {
        Self {
            spec,
            openai: OpenAIDriver::new(client.clone()),
            responses: ResponsesDriver::new(client.clone()),
            anthropic: AnthropicDriver::new_with_auth(client.clone(), spec.anthropic_auth),
            client,
        }
    }

    fn gemini_endpoint(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        action: &str,
    ) -> String {
        let base = physical_model
            .base_url_override()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&credential.base_url)
            .trim()
            .trim_end_matches('/');
        format!(
            "{base}/v1beta/models/{}:{action}",
            physical_model.name.trim_start_matches("models/")
        )
    }

    fn gemini_post(
        &self,
        credential: &ChannelCredential,
        url: &str,
        policy: &OutboundPolicy,
        stream: bool,
    ) -> reqwest::RequestBuilder {
        let base = credential.apply_user_agent(self.client_for(credential).post(url));
        // 流式只有空闲超时(由宿主读循环判),不设整请求总时长。
        let base = if stream {
            base
        } else {
            base.timeout(policy.request)
        };
        let builder = credential.apply_extra_headers(
            base.header("content-type", "application/json")
                .header("x-goog-api-key", &credential.api_key),
        );
        // RHENIUM_V1 T2.1:客户端协议头(宿主白名单)最后叠加,禁覆盖鉴权。
        hermes_core_drivers::apply_forwarded_headers(builder, policy)
    }

    async fn gemini_error(resp: reqwest::Response) -> DriverError {
        let status = resp.status().as_u16();
        let request_id =
            hermes_core_drivers::wire::upstream_request_id_of(resp.headers()).map(Box::new);
        let retry_after = hermes_core_drivers::fault::parse_retry_after(
            resp.headers()
                .get("retry-after")
                .and_then(|s| s.to_str().ok()),
        );
        let body = hermes_core_drivers::read_capped_body(resp)
            .await
            .unwrap_or_default();
        let raw: serde_json::Value =
            serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
        DriverError::Upstream {
            status,
            message: raw
                .pointer("/error/message")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| format!("upstream returned HTTP {status}")),
            error_type: "upstream_error".into(),
            param: None,
            code: Some("upstream_error".into()),
            raw_error: (!raw.is_null()).then(|| Box::new(raw)),
            request_id,
            retry_after,
        }
    }

    /// Gemini 出站单点(与 universal 期逐字节同形;`x-goog-api-key` 官方载体)。
    async fn invoke_gemini(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &UnifiedRequest,
        policy: &OutboundPolicy,
    ) -> Result<UnifiedResponse, DriverError> {
        let url = self.gemini_endpoint(credential, physical_model, "generateContent");
        let body = build_gemini_body(request)?;
        let resp = self
            .gemini_post(credential, &url, policy, false)
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| DriverError::transport(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(Self::gemini_error(resp).await);
        }
        let bytes = hermes_core_drivers::read_capped_body(resp).await?;
        let v: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|_| DriverError::ParseResponse("invalid json response".into()))?;
        parse_gemini_response(&v)
    }

    async fn invoke_gemini_stream(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &UnifiedRequest,
        policy: &OutboundPolicy,
    ) -> Result<StreamHandle, DriverError> {
        use hermes_core_drivers::wire::openai::ApiError;
        use hermes_core_drivers::wire::upstream_request_id_of;
        use hermes_core_drivers::wire::UsageSlot;
        let url = format!(
            "{}?alt=sse",
            self.gemini_endpoint(credential, physical_model, "streamGenerateContent")
        );
        let body = build_gemini_body(request)?;
        let resp = self
            .gemini_post(credential, &url, policy, true)
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| DriverError::transport(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(Self::gemini_error(resp).await);
        }
        let status = resp.status().as_u16();
        let upstream_request_id = upstream_request_id_of(resp.headers());
        let slot = UsageSlot::default();
        let usage_out = slot.clone();
        let first_content = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let first_content_out = first_content.clone();
        let mut bytes_stream = resp.bytes_stream();
        // RHENIUM_V1 T1.1:入口即 Gemini ⇒ 原生字节直通(修复旧形态:驱动出原生
        // 帧、网关却按 canonical 翻译 ⇒ 恒空流);跨方言时翻成 canonical。
        let passthrough = policy.ingress == Some(Protocol::Gemini);
        let echo = request
            .echo_model
            .clone()
            .unwrap_or_else(|| request.model.clone());
        let request_id = format!("chatcmpl-{}", uuid::Uuid::new_v4().simple());
        let created = hermes_core_primitives::time::now_epoch();
        let mut tr = hermes_core_protocol_gemini::ingress::GeminiIngressTranslator::new(
            &echo,
            &request_id,
            created,
        );
        let body_stream = async_stream::try_stream! {
            use futures::StreamExt as _;
            let mut pending: Vec<u8> = Vec::new();
            while let Some(chunk) = bytes_stream.next().await {
                let bytes = chunk.map_err(|e| {
                    ApiError::new(format!("upstream stream failed: {e}"), "api_error")
                })?;
                if passthrough {
                    // 侧解析只取事实(usage/首字),字节一个不改。
                    for b in bytes.iter() {
                        pending.push(*b);
                        if *b == b'\n' {
                            let line = std::mem::take(&mut pending);
                            tr.feed_line(&line);
                        }
                    }
                    // PHOSPHORUS_V1:直通分支也必须有单行上限 —— 无换行巨帧
                    // 曾在直通路径无界累积(内存放大面与非直通分支不对称)。
                    if pending.len() > 1024 * 1024 {
                        Err(ApiError::new("upstream SSE line exceeds 1 MiB limit", "api_error")
                            .with_code("upstream_stream_too_large"))?;
                    }
                    if tr.has_content() {
                        first_content_out.swap(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    usage_out.record(tr.usage());
                    yield bytes;
                } else {
                    pending.extend_from_slice(&bytes);
                    if pending.len() > 1024 * 1024 {
                        Err(ApiError::new("upstream SSE line exceeds 1 MiB limit", "api_error")
                            .with_code("upstream_stream_too_large"))?;
                    }
                    while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
                        let line: Vec<u8> = pending.drain(..=pos).collect();
                        for frame in tr.feed_line(&line) {
                            yield bytes::Bytes::from(frame);
                        }
                        if tr.has_content() {
                            first_content_out.swap(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                    usage_out.record(tr.usage());
                }
            }
            if !passthrough {
                if !pending.is_empty() {
                    let tail = std::mem::take(&mut pending);
                    for frame in tr.feed_line(&tail) {
                        yield bytes::Bytes::from(frame);
                    }
                }
                for frame in tr.finish_frames() {
                    yield bytes::Bytes::from(frame);
                }
                if !tr.completed() {
                    Err(ApiError::new("upstream ended without a successful terminal", "api_error")
                        .with_code("upstream_stream_incomplete"))?;
                }
                usage_out.record(tr.usage());
            }
        };
        Ok(StreamHandle {
            status,
            body: Box::pin(body_stream),
            usage: slot,
            upstream_request_id,
            first_content,
            passthrough: passthrough.then_some(hermes_core_drivers::Protocol::Gemini),
        })
    }
}

#[async_trait]
impl Driver for VendorDriver {
    fn name(&self) -> &str {
        self.spec.manifest.name
    }

    fn manifest(&self) -> &'static DriverManifest {
        self.spec.manifest
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            // CALIFORNIUM_V1 D3(CF-09):能力位只认**实时**来源(端点/定制解析);
            // 快照不再是「获取」能力(降为种子数据源)⇒ 纯快照驱动如实 409。
            list_models: self.spec.catalog.is_some() || self.spec.catalog_bespoke,
            query_balance: false,
        }
    }

    async fn invoke(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &UnifiedRequest,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<UnifiedResponse, DriverError> {
        let request = &self.apply_param_policy(request);
        match egress {
            Protocol::AnthropicMessages => {
                self.anthropic
                    .invoke(credential, physical_model, request, egress, policy)
                    .await
            }
            Protocol::OpenAiResponses => {
                self.responses
                    .invoke(credential, physical_model, request, egress, policy)
                    .await
            }
            Protocol::OpenAiCompletions => {
                self.openai
                    .invoke(credential, physical_model, request, egress, policy)
                    .await
            }
            Protocol::Gemini => {
                let effective =
                    hermes_core_drivers::wire::request_for_egress(request, egress, policy);
                let request = effective.as_ref();
                self.invoke_gemini(credential, physical_model, request, policy)
                    .await
            }
        }
    }

    async fn invoke_stream(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &UnifiedRequest,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<StreamHandle, DriverError> {
        let request = &self.apply_param_policy(request);
        match egress {
            Protocol::AnthropicMessages => {
                self.anthropic
                    .invoke_stream(credential, physical_model, request, egress, policy)
                    .await
            }
            Protocol::OpenAiResponses => {
                self.responses
                    .invoke_stream(credential, physical_model, request, egress, policy)
                    .await
            }
            Protocol::OpenAiCompletions => {
                self.openai
                    .invoke_stream(credential, physical_model, request, egress, policy)
                    .await
            }
            Protocol::Gemini => {
                let effective =
                    hermes_core_drivers::wire::request_for_egress(request, egress, policy);
                let request = effective.as_ref();
                self.invoke_gemini_stream(credential, physical_model, request, policy)
                    .await
            }
        }
    }

    async fn count_tokens(
        &self,
        credential: &ChannelCredential,
        request: &UnifiedRequest,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<u32, DriverError> {
        let request = &self.apply_param_policy(request);
        match egress {
            Protocol::AnthropicMessages => {
                self.anthropic
                    .count_tokens(credential, request, egress, policy)
                    .await
            }
            Protocol::Gemini => {
                let effective =
                    hermes_core_drivers::wire::request_for_egress(request, egress, policy);
                let request = effective.as_ref();
                let mut generate = build_gemini_body(request)?;
                // CountTokens.generateContentRequest is the full GenerateContentRequest schema.
                generate["model"] = serde_json::json!(format!(
                    "models/{}",
                    request.model.trim_start_matches("models/")
                ));
                let physical = PhysicalModel {
                    id: 0,
                    vendor_name: String::new(),
                    name: request.model.clone(),
                    config: serde_json::Value::Null,
                };
                let url = self.gemini_endpoint(credential, &physical, "countTokens");
                let resp = self
                    .gemini_post(credential, &url, policy, false)
                    .json(&serde_json::json!({"generateContentRequest": generate}))
                    .send()
                    .await
                    .map_err(|e| {
                        DriverError::transport(if e.is_timeout() {
                            "request timed out"
                        } else {
                            "token count transport failed"
                        })
                    })?;
                if !resp.status().is_success() {
                    return Err(Self::gemini_error(resp).await);
                }
                let bytes = hermes_core_drivers::read_capped_body(resp).await?;
                let value: serde_json::Value = serde_json::from_slice(&bytes)
                    .map_err(|_| DriverError::ParseResponse("invalid token count JSON".into()))?;
                hermes_core_drivers::wire::compat::parse_token_count(&value, "totalTokens")
            }
            Protocol::OpenAiCompletions | Protocol::OpenAiResponses => {
                Err(DriverError::Unsupported(
                    "native token counting has no standard OpenAI endpoint".into(),
                ))
            }
        }
    }

    async fn list_models(
        &self,
        credential: &ChannelCredential,
        policy: &OutboundPolicy,
    ) -> Result<Vec<UpstreamModel>, DriverError> {
        // CALIFORNIUM_V1 D3(令③ / CF-09):目录读取 = **纯实时** —— 业主令
        // 「此功能必须是提供商本身就支持获取实时的模型,禁止是提供商驱动内置的
        // 模型」。FRANCIUM D10 的「远端优先、快照兜底」半区退役(兜底曾令远端
        // 失败静默回内置清单 = 令文所禁);内置快照退役为**创建时种子化**数据源
        // (CF-10,宿主实例种子化入口)。失败/空 = 显式错误,
        // 消费面(422/409/前端错误卡)据此呈现,拿到的清单必然来自上游。
        let Some(spec) = self.spec.catalog else {
            return Err(DriverError::Unsupported(
                "this vendor does not provide a live model catalog".into(),
            ));
        };
        match hermes_core_drivers::fetch_catalog(
            &self.client_for(credential),
            &credential.base_url,
            spec,
            credential,
            policy,
        )
        .await
        {
            Ok(models) if !models.is_empty() => Ok(models),
            Ok(_) => Err(DriverError::ParseResponse(
                "catalog endpoint returned no models".into(),
            )),
            Err(e) => Err(e),
        }
    }

    fn catalog(&self) -> Option<&'static CatalogSpec> {
        self.spec.catalog
    }

    fn catalog_bespoke(&self) -> bool {
        self.spec.catalog_bespoke
    }

    fn catalog_snapshot(&self) -> Option<&'static [&'static str]> {
        self.spec.catalog_snapshot
    }

    fn catalog_source(&self) -> CatalogSource {
        if self.spec.catalog.is_some() {
            CatalogSource::Endpoint
        } else if self.spec.catalog_snapshot.is_some() {
            CatalogSource::BuiltinSnapshot
        } else if self.spec.catalog_bespoke {
            CatalogSource::Bespoke
        } else if self.spec.catalog.is_some() {
            CatalogSource::Endpoint
        } else {
            CatalogSource::Unsupported
        }
    }

    async fn validate(
        &self,
        credential: &ChannelCredential,
        policy: &OutboundPolicy,
    ) -> Result<(), DriverError> {
        if self.spec.catalog_snapshot.is_some() {
            // 静态清单厂商没有可探测的目录端点;凭据格式由提交层校验。
            return Ok(());
        }
        if self.spec.catalog.is_some() || self.spec.catalog_bespoke {
            self.list_models(credential, policy).await.map(|_| ())
        } else {
            Err(DriverError::Unsupported(
                "this vendor does not provide a credential validation endpoint".into(),
            ))
        }
    }

    async fn generate_images(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &ImagesGenerationRequest,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<UnifiedImagesResponse, DriverError> {
        match egress {
            // PHOSPHORUS_V1:Images wire 与 chat dialect 无关,但只有
            // openai-completions 出口腿实现了 `/images/generations`;
            // Responses 出口委托同一端点会形成双协议歧义,显式拒绝。
            Protocol::OpenAiCompletions => {
                self.openai
                    .generate_images(credential, physical_model, request, egress, policy)
                    .await
            }
            Protocol::OpenAiResponses => Err(DriverError::Unsupported(
                "images over openai-responses egress is not supported; route images via an openai-completions leg".into(),
            )),
            Protocol::AnthropicMessages | Protocol::Gemini => Err(DriverError::Unsupported(
                "images are not supported over this protocol".into(),
            )),
        }
    }

    /// 标准 OpenAI Audio Speech 委托(仅 openai-completions 家族)。
    async fn generate_speech(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &SpeechRequest,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<SpeechResponse, DriverError> {
        match egress {
            Protocol::OpenAiCompletions => {
                self.openai
                    .generate_speech(credential, physical_model, request, egress, policy)
                    .await
            }
            _ => Err(DriverError::Unsupported(
                "speech is only supported over the openai-completions wire".into(),
            )),
        }
    }

    /// 标准 OpenAI Videos 建单委托。
    async fn create_video(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &VideoCreateRequest,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<VideoTask, DriverError> {
        match egress {
            Protocol::OpenAiCompletions => {
                self.openai
                    .create_video(credential, physical_model, request, egress, policy)
                    .await
            }
            _ => Err(DriverError::Unsupported(
                "video is only supported over the openai-completions wire".into(),
            )),
        }
    }

    /// 标准 OpenAI Videos 查询委托。
    async fn query_video(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        task_id: &str,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<VideoTask, DriverError> {
        match egress {
            Protocol::OpenAiCompletions => {
                self.openai
                    .query_video(credential, physical_model, task_id, egress, policy)
                    .await
            }
            _ => Err(DriverError::Unsupported(
                "video is only supported over the openai-completions wire".into(),
            )),
        }
    }

    /// 标准 OpenAI Videos 内容下载委托。
    async fn fetch_video_content(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        task_id: &str,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<VideoContent, DriverError> {
        match egress {
            Protocol::OpenAiCompletions => {
                self.openai
                    .fetch_video_content(credential, physical_model, task_id, egress, policy)
                    .await
            }
            _ => Err(DriverError::Unsupported(
                "video is only supported over the openai-completions wire".into(),
            )),
        }
    }

    /// RHENIUM_V1 T4.1:原生体中继委托(仅 openai-completions 家族)。
    async fn invoke_raw(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &hermes_core_drivers::wire::RawMediaRequest,
        op: hermes_core_drivers::EgressOp,
        policy: &OutboundPolicy,
    ) -> Result<hermes_core_drivers::wire::RawMediaResponse, DriverError> {
        self.openai
            .invoke_raw(credential, physical_model, request, op, policy)
            .await
    }

    /// MENDELEVIUM_V1 D8(MD-G4):Embeddings 腿 —— openai-completions 方言单源委托。
    async fn embed(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        body: &serde_json::Value,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<UnifiedEmbeddingsResponse, DriverError> {
        match egress {
            Protocol::OpenAiCompletions => {
                self.openai
                    .embed(credential, physical_model, body, egress, policy)
                    .await
            }
            _ => Err(DriverError::Unsupported(
                "embeddings are only supported over the openai-completions wire".into(),
            )),
        }
    }
}

/// 目录拉取的 `truncated` 事实(供管理端/测试直接消费;不改变 `list_models` 契约)。
pub async fn fetch_catalog_fact(
    client: &reqwest::Client,
    base_url: &str,
    spec: &CatalogSpec,
    credential: &ChannelCredential,
    policy: &OutboundPolicy,
) -> Result<CatalogFetch, DriverError> {
    hermes_core_drivers::fetch_catalog_page(client, base_url, spec, credential, policy).await
}

pub mod oauth;
pub mod openai_billing;
