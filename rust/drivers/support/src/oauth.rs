//! RADON_V1 D7 — 上游 OAuth 通用引擎(声明式)。
//!
//! 每家厂商只声明授权端点/客户端 id/流型;协议动作(授权码 + PKCE、设备码、
//! 扫码、短信、刷新)在本文件单点实现。底座零厂商名分支(FND-5),
//! 驱动零共享可变态(C9),在途流由 宿主 OAuth 落表处 落表。
//!
//! **边界纪律(ADR-RD-07)**:本文件只做「拿 token」,不建质量分/权重/冷却/
//! 状态机 —— 治理件明确不移植。

use async_trait::async_trait;
use base64::Engine;
use hermes_core_drivers::{
    DriverError, UpstreamChannelCtx, UpstreamFlowKind, UpstreamFlowOutcome, UpstreamFlowStart,
    UpstreamOAuthProvider, UpstreamTokens,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// 一家厂商的上游 OAuth 静态事实。
pub struct OAuthVendorSpec {
    pub id: &'static str,
    pub display_name: &'static str,
    pub vendor: &'static str,
    pub flows: &'static [UpstreamFlowKind],
    /// 授权码流浏览器跳转端点
    pub authorization_url: &'static str,
    /// token 端点(授权码/设备码/刷新共用)
    pub token_url: &'static str,
    /// 设备码发起端点
    pub device_authorization_url: &'static str,
    /// 扫码流发起端点
    pub qr_start_url: &'static str,
    /// 短信流发码端点
    pub sms_start_url: &'static str,
    pub client_id: &'static str,
    pub scope: &'static str,
    /// 网关回调路径(完整 URL 由 `public_base_url` 拼接,提供方禁自拼)
    pub redirect_path: &'static str,
}

pub struct GenericOAuthProvider {
    spec: &'static OAuthVendorSpec,
}

impl std::fmt::Debug for GenericOAuthProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GenericOAuthProvider(")?;
        f.write_str(self.spec.id)?;
        f.write_str(")")
    }
}

impl GenericOAuthProvider {
    pub const fn new(spec: &'static OAuthVendorSpec) -> Self {
        Self { spec }
    }

    fn authorize_url(&self, redirect_uri: &str, state: &str, challenge: &str) -> String {
        let mut u = url::Url::parse(self.spec.authorization_url)
            .unwrap_or_else(|_| url::Url::parse("https://invalid.local/authorize").unwrap());
        {
            let mut q = u.query_pairs_mut();
            q.append_pair("response_type", "code");
            q.append_pair("client_id", self.spec.client_id);
            q.append_pair("redirect_uri", redirect_uri);
            q.append_pair("scope", self.spec.scope);
            q.append_pair("state", state);
            q.append_pair("code_challenge", challenge);
            q.append_pair("code_challenge_method", "S256");
        }
        u.to_string()
    }
}

fn pkce_pair() -> (String, String) {
    let verifier =
        uuid::Uuid::new_v4().simple().to_string() + &uuid::Uuid::new_v4().simple().to_string();
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

fn parse_tokens(v: &Value) -> UpstreamTokens {
    let access = v
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let refresh = v
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::to_string);
    let expires = v.get("expires_in").and_then(|x| x.as_i64());
    let mut meta = serde_json::Map::new();
    for key in ["uid", "user_id", "email", "name", "machine_id", "account"] {
        if let Some(val) = v.get(key) {
            meta.insert(key.to_string(), val.clone());
        }
    }
    UpstreamTokens {
        access_token: access,
        refresh_token: refresh,
        expires_in: expires,
        meta: Value::Object(meta),
    }
}

async fn post_form(
    http: &reqwest::Client,
    url: &str,
    form: &[(&str, &str)],
) -> Result<Value, DriverError> {
    let resp = http
        .post(url)
        .form(form)
        .send()
        .await
        .map_err(|e| DriverError::Transport(format!("oauth request failed: {e}")))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if !status.is_success() {
        let code = body
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("oauth_upstream_error");
        // RFC 8628:authorization_pending / slow_down 是「继续轮询」而非失败。
        if code == "authorization_pending" || code == "slow_down" {
            return Ok(json!({ "pending": true, "error": code }));
        }
        return Err(DriverError::Upstream {
            status: status.as_u16(),
            message: body
                .get("error_description")
                .and_then(Value::as_str)
                .unwrap_or(&text)
                .to_string(),
            error_type: "oauth_error".into(),
            param: None,
            code: Some(code.to_string()),
            raw_error: Some(Box::new(body)),
            request_id: None,
            retry_after: None,
        });
    }
    Ok(body)
}

#[async_trait]
impl UpstreamOAuthProvider for GenericOAuthProvider {
    fn id(&self) -> &'static str {
        self.spec.id
    }

    fn display_name(&self) -> &'static str {
        self.spec.display_name
    }

    fn vendor(&self) -> &'static str {
        self.spec.vendor
    }

    fn flows(&self) -> &'static [UpstreamFlowKind] {
        self.spec.flows
    }

    async fn start(
        &self,
        http: &reqwest::Client,
        redirect_uri: Option<&str>,
        _ctx: &UpstreamChannelCtx,
    ) -> Result<UpstreamFlowStart, DriverError> {
        // 流型分派单点:授权码流走浏览器跳转;设备码流走上游设备授权端点;
        // 扫码/短信流有专用入口(start_qr/start_sms,短信必须携手机号)。
        if self
            .spec
            .flows
            .contains(&UpstreamFlowKind::AuthorizationCode)
        {
            let redirect = redirect_uri.ok_or_else(|| {
                DriverError::BuildRequest("authorization_code flow requires a redirect_uri".into())
            })?;
            let state = uuid::Uuid::new_v4().to_string();
            let (verifier, challenge) = pkce_pair();
            return Ok(UpstreamFlowStart::AuthorizationCode {
                url: self.authorize_url(redirect, &state, &challenge),
                state,
                redirect_uri: redirect.to_string(),
                flow_state: json!({ "code_verifier": verifier }),
            });
        }
        if self.spec.flows.contains(&UpstreamFlowKind::DeviceCode) {
            return start_device_code(http, self.spec).await;
        }
        Err(DriverError::Unsupported(
            "this provider has no browser-startable authorization flow".into(),
        ))
    }

    async fn start_qr(
        &self,
        http: &reqwest::Client,
        _ctx: &UpstreamChannelCtx,
    ) -> Result<UpstreamFlowStart, DriverError> {
        if !self.spec.flows.contains(&UpstreamFlowKind::Qr) {
            return Err(DriverError::Unsupported(
                "this provider does not implement the qr authorization flow".into(),
            ));
        }
        let body = post_form(
            http,
            self.spec.qr_start_url,
            &[("client_id", self.spec.client_id)],
        )
        .await?;
        Ok(UpstreamFlowStart::Qr {
            qr_content: body
                .get("qr_content")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            poll_credential: body.get("poll_credential").cloned().unwrap_or(Value::Null),
            expires_in: body
                .get("expires_in")
                .and_then(Value::as_i64)
                .unwrap_or(300),
            interval: body.get("interval").and_then(Value::as_i64).unwrap_or(2),
        })
    }

    async fn start_sms(
        &self,
        http: &reqwest::Client,
        phone: &str,
        _ctx: &UpstreamChannelCtx,
    ) -> Result<UpstreamFlowStart, DriverError> {
        if !self.spec.flows.contains(&UpstreamFlowKind::Sms) {
            return Err(DriverError::Unsupported(
                "this provider does not implement the sms authorization flow".into(),
            ));
        }
        let body = post_form(
            http,
            self.spec.sms_start_url,
            &[("client_id", self.spec.client_id), ("phone", phone)],
        )
        .await?;
        Ok(UpstreamFlowStart::Sms {
            phone_hint: body
                .get("phone_hint")
                .and_then(Value::as_str)
                .map(str::to_string),
            poll_credential: body.get("poll_credential").cloned().unwrap_or(Value::Null),
            expires_in: body
                .get("expires_in")
                .and_then(Value::as_i64)
                .unwrap_or(300),
            interval: body.get("interval").and_then(Value::as_i64).unwrap_or(2),
        })
    }

    async fn complete(
        &self,
        http: &reqwest::Client,
        flow: &UpstreamFlowStart,
        code: Option<&str>,
        _poll_credential: Option<&Value>,
    ) -> Result<UpstreamFlowOutcome, DriverError> {
        match flow {
            UpstreamFlowStart::AuthorizationCode {
                redirect_uri,
                flow_state,
                ..
            } => {
                let code = code.ok_or_else(|| {
                    DriverError::BuildRequest("authorization code is required".into())
                })?;
                let verifier = flow_state
                    .get("code_verifier")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let body = post_form(
                    http,
                    self.spec.token_url,
                    &[
                        ("grant_type", "authorization_code"),
                        ("code", code),
                        ("redirect_uri", redirect_uri),
                        ("client_id", self.spec.client_id),
                        ("code_verifier", &verifier),
                    ],
                )
                .await?;
                Ok(UpstreamFlowOutcome::Tokens(parse_tokens(&body)))
            }
            UpstreamFlowStart::DeviceCode {
                poll_credential: flow_poll,
                ..
            }
            | UpstreamFlowStart::Qr {
                poll_credential: flow_poll,
                ..
            }
            | UpstreamFlowStart::Sms {
                poll_credential: flow_poll,
                ..
            } => {
                let pending = flow_poll.clone();
                let device_code = pending
                    .get("device_code")
                    .or_else(|| pending.get("ticket"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let body = post_form(
                    http,
                    self.spec.token_url,
                    &[
                        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                        ("device_code", &device_code),
                        ("client_id", self.spec.client_id),
                    ],
                )
                .await?;
                if body.get("pending").and_then(Value::as_bool) == Some(true) {
                    return Ok(UpstreamFlowOutcome::Pending);
                }
                Ok(UpstreamFlowOutcome::Tokens(parse_tokens(&body)))
            }
            // MEITNERIUM_V1 D1:直回令牌流 —— `complete(code)` 的 `code` 即用户
            // 粘贴的回跳 URL/裸令牌;通用提供方按「令牌直用」语义原样透传
            // (厂商可重写 `complete` 自行解析;TRAE 先例 = 驱动内 parse_callback)。
            UpstreamFlowStart::DirectToken { .. } => {
                let raw = code.filter(|c| !c.trim().is_empty()).ok_or_else(|| {
                    DriverError::BuildRequest("pasted callback URL or token is required".into())
                })?;
                Ok(UpstreamFlowOutcome::Tokens(UpstreamTokens {
                    access_token: raw.trim().to_string(),
                    refresh_token: None,
                    expires_in: None,
                    meta: Value::Null,
                }))
            }
        }
    }

    async fn refresh(
        &self,
        http: &reqwest::Client,
        refresh_token: &str,
        _ctx: &UpstreamChannelCtx,
    ) -> Result<Option<UpstreamTokens>, DriverError> {
        let body = post_form(
            http,
            self.spec.token_url,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
                ("client_id", self.spec.client_id),
            ],
        )
        .await?;
        Ok(Some(parse_tokens(&body)))
    }
}

/// 设备码流发起(通用端点;未声明 `DeviceCode` 的提供方结构上不可达)。
pub async fn start_device_code(
    http: &reqwest::Client,
    spec: &OAuthVendorSpec,
) -> Result<UpstreamFlowStart, DriverError> {
    if !spec.flows.contains(&UpstreamFlowKind::DeviceCode) {
        return Err(DriverError::Unsupported(
            "this provider does not implement the device_code flow".into(),
        ));
    }
    let body = post_form(
        http,
        spec.device_authorization_url,
        &[("client_id", spec.client_id), ("scope", spec.scope)],
    )
    .await?;
    Ok(UpstreamFlowStart::DeviceCode {
        verification_url: body
            .get("verification_uri")
            .or_else(|| body.get("verification_url"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        user_code: body
            .get("user_code")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        poll_credential: body,
        expires_in: 300,
        interval: 5,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use axum::{Json, Router};

    fn leak(s: String) -> &'static str {
        Box::leak(s.into_boxed_str())
    }

    async fn mock_oauth_server() -> String {
        let app = Router::new()
            .route(
                "/device",
                post(|| async {
                    Json(json!({
                        "verification_uri": "https://verify.example/device",
                        "user_code": "ABCD-1234",
                        "device_code": "dev-code"
                    }))
                }),
            )
            .route(
                "/qr",
                post(|| async {
                    Json(json!({
                        "qr_content": "https://qr.example/ticket",
                        "poll_credential": {"ticket": "t-1"},
                        "expires_in": 120,
                        "interval": 2
                    }))
                }),
            )
            .route(
                "/sms",
                post(|| async {
                    Json(json!({
                        "phone_hint": "138****0000",
                        "poll_credential": {"ticket": "s-1"},
                        "expires_in": 120,
                        "interval": 2
                    }))
                }),
            )
            .route(
                "/token",
                post(|| async {
                    Json(json!({
                        "access_token": "access-1",
                        "refresh_token": "refresh-1",
                        "expires_in": 3600,
                        "uid": "u-1"
                    }))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    fn spec(base: &str, flows: &'static [UpstreamFlowKind]) -> &'static OAuthVendorSpec {
        Box::leak(Box::new(OAuthVendorSpec {
            id: "test-provider",
            display_name: "Test Provider",
            vendor: "test-driver",
            flows,
            authorization_url: leak(format!("{base}/authorize")),
            token_url: leak(format!("{base}/token")),
            device_authorization_url: leak(format!("{base}/device")),
            qr_start_url: leak(format!("{base}/qr")),
            sms_start_url: leak(format!("{base}/sms")),
            client_id: "client-1",
            scope: "openid",
            redirect_path: "/cb",
        }))
    }

    fn ctx() -> UpstreamChannelCtx {
        UpstreamChannelCtx {
            base_url: String::new(),
            vendor_config: Value::Null,
            oauth_meta: Value::Null,
        }
    }

    #[tokio::test]
    async fn authorization_code_flow_builds_pkce_url_and_exchanges_code() {
        let base = mock_oauth_server().await;
        let provider =
            GenericOAuthProvider::new(spec(&base, &[UpstreamFlowKind::AuthorizationCode]));
        let client = reqwest::Client::new();
        let flow = provider
            .start(&client, Some("https://gw.example/cb"), &ctx())
            .await
            .unwrap();
        let UpstreamFlowStart::AuthorizationCode {
            url,
            state,
            redirect_uri,
            flow_state,
        } = &flow
        else {
            panic!("expected authorization_code");
        };
        assert!(url.contains("code_challenge="), "{url}");
        assert!(url.contains("state="), "{url}");
        assert_eq!(redirect_uri, "https://gw.example/cb");
        assert!(!state.is_empty());
        assert!(flow_state.get("code_verifier").is_some());

        let outcome = provider
            .complete(&client, &flow, Some("auth-code"), None)
            .await
            .unwrap();
        match outcome {
            UpstreamFlowOutcome::Tokens(t) => {
                assert_eq!(t.access_token, "access-1");
                assert_eq!(t.refresh_token.as_deref(), Some("refresh-1"));
                assert_eq!(t.meta["uid"], "u-1");
            }
            UpstreamFlowOutcome::Pending => panic!("must not be pending"),
        }
    }

    #[tokio::test]
    async fn device_code_flow_starts_and_polls_tokens() {
        let base = mock_oauth_server().await;
        let provider = GenericOAuthProvider::new(spec(&base, &[UpstreamFlowKind::DeviceCode]));
        let client = reqwest::Client::new();
        let flow = provider.start(&client, None, &ctx()).await.unwrap();
        let UpstreamFlowStart::DeviceCode {
            verification_url,
            user_code,
            poll_credential,
            ..
        } = &flow
        else {
            panic!("expected device_code");
        };
        assert_eq!(verification_url, "https://verify.example/device");
        assert_eq!(user_code, "ABCD-1234");
        assert_eq!(poll_credential["device_code"], "dev-code");

        let outcome = provider
            .complete(&client, &flow, None, Some(poll_credential))
            .await
            .unwrap();
        assert!(matches!(outcome, UpstreamFlowOutcome::Tokens(_)));
    }

    #[tokio::test]
    async fn qr_and_sms_flows_start_and_exchange() {
        let base = mock_oauth_server().await;
        let client = reqwest::Client::new();
        let qr_provider = GenericOAuthProvider::new(spec(&base, &[UpstreamFlowKind::Qr]));
        let qr = qr_provider.start_qr(&client, &ctx()).await.unwrap();
        let UpstreamFlowStart::Qr {
            qr_content,
            poll_credential,
            ..
        } = &qr
        else {
            panic!("expected qr");
        };
        assert_eq!(qr_content, "https://qr.example/ticket");
        assert_eq!(poll_credential["ticket"], "t-1");
        assert!(matches!(
            qr_provider
                .complete(&client, &qr, None, Some(poll_credential))
                .await
                .unwrap(),
            UpstreamFlowOutcome::Tokens(_)
        ));

        let sms_provider = GenericOAuthProvider::new(spec(&base, &[UpstreamFlowKind::Sms]));
        let sms = sms_provider
            .start_sms(&client, "13800000000", &ctx())
            .await
            .unwrap();
        let UpstreamFlowStart::Sms {
            phone_hint,
            poll_credential,
            ..
        } = &sms
        else {
            panic!("expected sms");
        };
        assert_eq!(phone_hint.as_deref(), Some("138****0000"));
        assert!(matches!(
            sms_provider
                .complete(&client, &sms, None, Some(poll_credential))
                .await
                .unwrap(),
            UpstreamFlowOutcome::Tokens(_)
        ));
    }

    #[tokio::test]
    async fn refresh_returns_rotated_tokens() {
        let base = mock_oauth_server().await;
        let provider =
            GenericOAuthProvider::new(spec(&base, &[UpstreamFlowKind::AuthorizationCode]));
        let tokens = provider
            .refresh(&reqwest::Client::new(), "refresh-1", &ctx())
            .await
            .unwrap()
            .expect("refresh must return tokens");
        assert_eq!(tokens.access_token, "access-1");
        assert_eq!(tokens.refresh_token.as_deref(), Some("refresh-1"));
    }
}
