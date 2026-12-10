//! BOHRIUM_V1 D8(令⑨,契约 §B1-3/V-BH3):派生门面 —— 同一驱动实现派生 N 份
//! **门面**(facade)供上层识别为多个提供商。设计判据 = **一参数化实现 + N static
//! 实例 + 穷举 adapter_for**;地区差异不通过账号字段表达(共享目录缓存、
//! 共享规则命名空间与跨区路由都会因此失真)。
//!
//! 机制:一 vendor crate 参数化提交 N 个 `DriverRegistration`(轻量包装对象
//! 仅换 manifest 视图,实现/出站行为单源)——[`FacadeDriver`] 包住共享实现
//! `Arc<dyn Driver>`,`manifest()`/`name()` 走门面视图,其余方法全数委托。
//! **实现禁止按门面分支出站行为**(门面差异只住 manifest 声明面:内置接入点
//! 子集/缺省变体/展示名;出站指纹/协议逐字节同源)。
//!
//! 门面住 vendor crate 内;基座 `MANIFEST` 常量保留为门面**字段模板**。
//! COPERNICIUM_V1 S03(G2-T1,令⑧):门面**唯一注册** —— 基座注册退役,可选
//! 提供商闭集 = 门面集合;「配置里选区域」融合态拆除,区域由门面身份唯一
//! 决定(manifest `default_config` 固化);存量基座行由迁移 144 一次性改指
//! 门面(区域键同步清零,令㉒)。

use std::sync::Arc;

use crate::wire::{PhysicalModel, StreamHandle, UnifiedRequest, UnifiedResponse};
use crate::{
    ChannelCredential, Driver, DriverError, DriverManifest, OutboundPolicy, Protocol, UpstreamModel,
};

/// 派生门面:包装共享实现 + 门面 manifest 视图。
pub struct FacadeDriver {
    /// 共享实现(基座注册的驱动实例;出站行为单源)
    inner: Arc<dyn Driver>,
    /// 门面 manifest 视图(独立 name/display/内置接入点子集/缺省变体)
    view: &'static DriverManifest,
}

impl std::fmt::Debug for FacadeDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FacadeDriver")
            .field("facade", &self.view.name)
            .field("inner", &self.inner.name())
            .finish()
    }
}

impl FacadeDriver {
    /// 组装门面(vendor crate 编译期调用;`inner` = 基座实现实例)。
    pub fn new(inner: Arc<dyn Driver>, view: &'static DriverManifest) -> Self {
        Self { inner, view }
    }
}

#[async_trait::async_trait]
impl Driver for FacadeDriver {
    fn name(&self) -> &str {
        self.view.name
    }

    fn manifest(&self) -> &'static DriverManifest {
        self.view
    }

    fn capabilities(&self) -> crate::DriverCapabilities {
        // 能力位委托实现单源(目录/余额等能力由实现驱动;门面差异只住
        // manifest 声明面,能力位不在其列)
        self.inner.capabilities()
    }

    fn max_tokens_convergence(&self) -> Option<crate::MaxTokensConvergence> {
        self.inner.max_tokens_convergence()
    }

    fn max_request_body_bytes(&self) -> Option<u64> {
        self.inner.max_request_body_bytes()
    }

    async fn invoke(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &UnifiedRequest,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<UnifiedResponse, DriverError> {
        self.inner
            .invoke(credential, physical_model, request, egress, policy)
            .await
    }

    async fn invoke_stream(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &UnifiedRequest,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<StreamHandle, DriverError> {
        self.inner
            .invoke_stream(credential, physical_model, request, egress, policy)
            .await
    }

    async fn count_tokens(
        &self,
        credential: &ChannelCredential,
        request: &UnifiedRequest,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<u32, DriverError> {
        self.inner
            .count_tokens(credential, request, egress, policy)
            .await
    }

    async fn list_models(
        &self,
        credential: &ChannelCredential,
        policy: &OutboundPolicy,
    ) -> Result<Vec<UpstreamModel>, DriverError> {
        self.inner.list_models(credential, policy).await
    }

    async fn validate(
        &self,
        credential: &ChannelCredential,
        policy: &OutboundPolicy,
    ) -> Result<(), DriverError> {
        self.inner.validate(credential, policy).await
    }

    fn catalog(&self) -> Option<&'static crate::CatalogSpec> {
        self.inner.catalog()
    }

    fn default_base_url(&self) -> Option<&'static str> {
        // 门面差异只住声明面(契约 §B1-3):**先看门面 manifest 的内置接入点**
        // (agnes-intl / agnes-cn 这类区域门面 = 同一实现对不同地址),门面未声明
        // 内置面时才回落实现单源(workbuddy 等由实现按 realm 计算缺省地址)。
        self.manifest()
            .built_in
            .and_then(|b| b.endpoints.first())
            .map(|e| e.url)
            .or_else(|| self.inner.default_base_url())
    }

    fn fallback_base_url(&self, credential: &ChannelCredential) -> Option<String> {
        self.inner.fallback_base_url(credential)
    }

    async fn query_balance(
        &self,
        credential: &ChannelCredential,
        policy: &OutboundPolicy,
    ) -> Result<crate::DriverBalance, DriverError> {
        self.inner.query_balance(credential, policy).await
    }

    fn protocol_base_suffix(&self, protocol: Protocol) -> Option<&'static str> {
        self.inner.protocol_base_suffix(protocol)
    }

    async fn generate_images(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &crate::ImagesGenerationRequest,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<crate::UnifiedImagesResponse, DriverError> {
        self.inner
            .generate_images(credential, physical_model, request, egress, policy)
            .await
    }

    async fn generate_speech(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &crate::SpeechRequest,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<crate::SpeechResponse, DriverError> {
        self.inner
            .generate_speech(credential, physical_model, request, egress, policy)
            .await
    }

    async fn create_video(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &crate::VideoCreateRequest,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<crate::VideoTask, DriverError> {
        self.inner
            .create_video(credential, physical_model, request, egress, policy)
            .await
    }

    async fn query_video(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        task_id: &str,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<crate::VideoTask, DriverError> {
        self.inner
            .query_video(credential, physical_model, task_id, egress, policy)
            .await
    }

    async fn fetch_video_content(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        task_id: &str,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<crate::VideoContent, DriverError> {
        self.inner
            .fetch_video_content(credential, physical_model, task_id, egress, policy)
            .await
    }

    async fn invoke_raw(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &crate::wire::RawMediaRequest,
        op: crate::EgressOp,
        policy: &OutboundPolicy,
    ) -> Result<crate::wire::RawMediaResponse, DriverError> {
        self.inner
            .invoke_raw(credential, physical_model, request, op, policy)
            .await
    }

    async fn embed(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &serde_json::Value,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<crate::UnifiedEmbeddingsResponse, DriverError> {
        self.inner
            .embed(credential, physical_model, request, egress, policy)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Role;
    use crate::{AccountKind, DriverType};
    use std::sync::atomic::AtomicUsize;

    /// 计数实现:验证委托路径(name/manifest 走视图,invoke 走 inner)。
    #[derive(Debug)]
    struct CountingDriver {
        invokes: AtomicUsize,
        speeches: AtomicUsize,
    }

    const INNER_MANIFEST: DriverManifest = DriverManifest {
        driver_type: DriverType::OpenApi,
        tags: &[],
        website: None,
        name: "inner",
        display_name: "Inner",
        description: "",
        account_kinds: &[AccountKind::Key],
        credential_acquisition: &[],
        protocols: &[],
        form_schema: &[],
        ignored_config_keys: &[],
        built_in: None,
        default_account_kind: None,
        default_config: &[],
        egress_proxy_allowed: false,
        user_agent_policy: crate::UserAgentPolicy::Driver,
        icon_key: None,
        client_envelope: None,
        response_envelope: None,
        transport: None,
        error_signals: None,
        credential_schema: &[],
    };

    const FACADE_MANIFEST: DriverManifest = DriverManifest {
        driver_type: DriverType::OpenApi,
        tags: &[],
        website: None,
        name: "inner-facade",
        display_name: "Inner Facade",
        description: "facade view",
        account_kinds: &[AccountKind::Key],
        credential_acquisition: &[],
        protocols: &[],
        form_schema: &[],
        ignored_config_keys: &[],
        built_in: None,
        default_account_kind: None,
        default_config: &[],
        egress_proxy_allowed: false,
        user_agent_policy: crate::UserAgentPolicy::Driver,
        icon_key: None,
        client_envelope: None,
        response_envelope: None,
        transport: None,
        error_signals: None,
        credential_schema: &[],
    };

    #[async_trait::async_trait]
    impl Driver for CountingDriver {
        fn name(&self) -> &str {
            "inner"
        }
        fn manifest(&self) -> &'static DriverManifest {
            &INNER_MANIFEST
        }
        fn capabilities(&self) -> crate::DriverCapabilities {
            crate::DriverCapabilities {
                list_models: false,
                query_balance: false,
            }
        }
        async fn invoke(
            &self,
            _credential: &ChannelCredential,
            _physical_model: &PhysicalModel,
            _request: &UnifiedRequest,
            _egress: Protocol,
            _policy: &OutboundPolicy,
        ) -> Result<UnifiedResponse, DriverError> {
            self.invokes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(UnifiedResponse {
                upstream_status: None,
                usage_estimated: false,
                content: "ok".into(),
                prompt_tokens: 0,
                completion_tokens: 0,
                cached_tokens: 0,
                cache_write_tokens: 0,
                cache_write_1h_tokens: 0,
                reasoning_tokens: 0,
                finish_reason: None,
                tool_calls: None,
                envelope: None,
                raw_envelope: None,
                native_protocol: None,
                upstream_request_id: None,
            })
        }

        async fn invoke_stream(
            &self,
            _credential: &ChannelCredential,
            _physical_model: &PhysicalModel,
            _request: &UnifiedRequest,
            _egress: Protocol,
            _policy: &OutboundPolicy,
        ) -> Result<StreamHandle, DriverError> {
            Err(DriverError::Unsupported("test".into()))
        }

        async fn list_models(
            &self,
            _credential: &ChannelCredential,
            _policy: &OutboundPolicy,
        ) -> Result<Vec<UpstreamModel>, DriverError> {
            Err(DriverError::Unsupported("test".into()))
        }

        async fn generate_speech(
            &self,
            _credential: &ChannelCredential,
            _physical_model: &PhysicalModel,
            _request: &crate::SpeechRequest,
            _egress: Protocol,
            _policy: &OutboundPolicy,
        ) -> Result<crate::SpeechResponse, DriverError> {
            self.speeches
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(crate::SpeechResponse {
                upstream_status: Some(200),
                content_type: Some("audio/mpeg".into()),
                bytes: bytes::Bytes::new(),
                upstream_request_id: None,
            })
        }
    }

    fn test_credential() -> ChannelCredential {
        ChannelCredential {
            base_url: String::new(),
            api_key: String::new(),
            user_agent: String::new(),
            vendor_config: serde_json::Value::Null,
            signing: None,
            envelope: None,
            response_envelope: None,
            proxy_url: None,
        }
    }

    fn test_request() -> UnifiedRequest {
        UnifiedRequest {
            thinking_param: Default::default(),
            model: "m".into(),
            messages: vec![crate::wire::Message {
                role: Role::User,
                content: Some(serde_json::json!("hi")),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn facade_view_and_delegation() {
        let inner = Arc::new(CountingDriver {
            invokes: AtomicUsize::new(0),
            speeches: AtomicUsize::new(0),
        });
        let facade = FacadeDriver::new(inner.clone(), &FACADE_MANIFEST);
        // 门面视图:name/manifest 走 view
        assert_eq!(facade.name(), "inner-facade");
        assert_eq!(facade.manifest().name, "inner-facade");
        assert_eq!(facade.manifest().display_name, "Inner Facade");
        // 委托:能力与 invoke 走 inner
        assert!(!facade.capabilities().list_models);
        let physical = PhysicalModel {
            id: 0,
            vendor_name: "inner".into(),
            name: "m".into(),
            config: serde_json::Value::Null,
        };
        let out = facade
            .invoke(
                &test_credential(),
                &physical,
                &test_request(),
                Protocol::OpenAiCompletions,
                &OutboundPolicy::default(),
            )
            .await
            .unwrap();
        assert_eq!(out.content, "ok");
        assert_eq!(inner.invokes.load(std::sync::atomic::Ordering::SeqCst), 1);
        // Speech must reach the inner driver too; a missing facade delegation
        // would silently fall back to the trait default (Unsupported).
        let speech = crate::SpeechRequest {
            model: "m".into(),
            input: "hi".into(),
            voice: Some("alloy".into()),
            response_format: None,
            speed: None,
            instructions: None,
            extra: serde_json::Value::Null,
        };
        let audio = facade
            .generate_speech(
                &test_credential(),
                &physical,
                &speech,
                Protocol::OpenAiCompletions,
                &OutboundPolicy::default(),
            )
            .await
            .unwrap();
        assert_eq!(audio.content_type.as_deref(), Some("audio/mpeg"));
        assert_eq!(inner.speeches.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
