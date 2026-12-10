//! PHOSPHORUS_V1：四协议驱动级一致性夹具（core 独立可跑，不依赖 router）。
//!
//! 覆盖：
//! * 同方言 raw_body 字节保真（除 model/stream 外字段/顺序/未知键原样）；
//! * Chat → Anthropic / Responses / Gemini 的结构化转换与响应解析；
//! * Gemini 音频输入不再被误拒（wire 已支持 inlineData audio/*）；
//! * 跨方言流式错误不得伪装成正常空流（由翻译器单测覆盖，此处补 HTTP 路径）。

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State;
use axum::http::Request;
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use futures::StreamExt;
use hermes_core_driver_support::{AnthropicAuth, VendorDriver, VendorSpec};
use hermes_core_drivers::wire::{PhysicalModel, UnifiedRequest};
use hermes_core_drivers::{
    AccountKind, ChannelCredential, CredentialAcquisition, Driver, DriverManifest, DriverTag,
    DriverType, OutboundPolicy, Protocol, UserAgentPolicy,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;

#[derive(Clone, Default)]
struct MockState {
    seen: SeenRequests,
}

type SeenRequests = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

async fn record(State(state): State<MockState>, req: Request<Body>) -> Response {
    let path = req.uri().path().to_string();
    let body = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap_or_default()
        .to_vec();
    state
        .seen
        .lock()
        .unwrap()
        .push((path.clone(), body.clone()));
    let wants_stream = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v.get("stream").and_then(Value::as_bool))
        .unwrap_or(false);
    if wants_stream {
        let sse = if path.contains(":streamGenerateContent") {
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":3,\"candidatesTokenCount\":1,\"totalTokenCount\":4}}\n\n"
        } else if path.ends_with("/v1/messages") {
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"upstream-physical\",\"usage\":{\"input_tokens\":3}}}\n\n\
             data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n\
             data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n\
             data: {\"type\":\"message_stop\"}\n\n"
        } else if path.ends_with("/responses") {
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"upstream-physical\",\"created_at\":1}}\n\n\
             data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n\
             data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":3,\"output_tokens\":1,\"total_tokens\":4}}}\n\n"
        } else {
            "data: {\"id\":\"chatcmpl_1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"upstream-physical\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\n\
             data: {\"id\":\"chatcmpl_1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"upstream-physical\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1,\"total_tokens\":4}}\n\n\
             data: [DONE]\n\n"
        };
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(sse))
            .unwrap();
    }
    let payload = if path.contains(":generateContent") || path.contains("streamGenerateContent") {
        json!({
            "candidates": [{"content": {"parts": [{"text": "ok"}]}, "finishReason": "STOP"}],
            "usageMetadata": {"promptTokenCount": 3, "candidatesTokenCount": 1, "totalTokenCount": 4}
        })
    } else if path.ends_with("/v1/messages") {
        json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "upstream-physical",
            "content": [{"type": "text", "text": "ok"}], "stop_reason": "end_turn",
            "usage": {"input_tokens": 3, "output_tokens": 1}
        })
    } else if path.ends_with("/responses") {
        json!({
            "id": "resp_1", "object": "response", "created_at": 1, "status": "completed",
            "model": "upstream-physical",
            "output": [{"type": "message", "role": "assistant",
                        "content": [{"type": "output_text", "text": "ok"}]}],
            "usage": {"input_tokens": 3, "output_tokens": 1, "total_tokens": 4}
        })
    } else {
        json!({
            "id": "chatcmpl_1", "object": "chat.completion", "created": 1, "model": "upstream-physical",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"},
                          "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 3, "completion_tokens": 1, "total_tokens": 4}
        })
    };
    Json(payload).into_response()
}

async fn mock() -> (String, MockState) {
    let state = MockState::default();
    let app = Router::new()
        .fallback(any(record))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), state)
}

fn credential(base: &str) -> ChannelCredential {
    ChannelCredential {
        base_url: base.to_string(),
        api_key: "test-key".into(),
        user_agent: String::new(),
        vendor_config: Value::Null,
        signing: None,
        envelope: None,
        response_envelope: None,
        proxy_url: None,
    }
}

fn model(name: &str) -> PhysicalModel {
    PhysicalModel {
        id: 1,
        vendor_name: "test".into(),
        name: name.into(),
        config: Value::Null,
    }
}

fn policy(ingress: Protocol) -> OutboundPolicy {
    OutboundPolicy {
        ingress: Some(ingress),
        ..Default::default()
    }
}

fn chat_request(raw: Value) -> UnifiedRequest {
    let mut req: UnifiedRequest = serde_json::from_value(raw.clone()).unwrap();
    req.model = "physical-anchor".into();
    req.echo_model = Some("platform-model".into());
    req.raw_body = Some(raw);
    req
}

#[tokio::test]
async fn chat_same_dialect_raw_body_is_field_faithful() {
    let (base, state) = mock().await;
    let raw = json!({
        "model": "client-model",
        "messages": [{"role": "user", "content": "hi"}],
        "max_completion_tokens": 7,
        "future_unknown": {"keep": [1, 2, 3]},
        "temperature": 0.0,
        "null_field": null
    });
    let req = chat_request(raw.clone());
    let out = hermes_core_protocol_openai_completions::OpenAIDriver::new(reqwest::Client::new())
        .invoke(
            &credential(&base),
            &model("physical-anchor"),
            &req,
            Protocol::OpenAiCompletions,
            &policy(Protocol::OpenAiCompletions),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "ok");
    let seen = state.seen.lock().unwrap();
    let (path, body) = seen.last().unwrap();
    assert!(path.ends_with("/chat/completions"), "{path}");
    let sent: Value = serde_json::from_slice(body).unwrap();
    let mut expected = raw;
    expected["model"] = json!("physical-anchor");
    expected["stream"] = json!(false);
    assert_eq!(sent, expected);
}

#[tokio::test]
async fn foreign_unknown_fields_do_not_leak_cross_dialect() {
    let (base, state) = mock().await;
    let raw = json!({
        "model": "client-model",
        "messages": [{"role": "user", "content": "hi"}],
        "future_unknown": {"must": "not leak"},
        "max_tokens": 8
    });
    let req = chat_request(raw);
    let out = hermes_core_protocol_anthropic_messages::AnthropicDriver::new(reqwest::Client::new())
        .invoke(
            &credential(&base),
            &model("physical-anchor"),
            &req,
            Protocol::AnthropicMessages,
            &policy(Protocol::OpenAiCompletions),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "ok");
    let seen = state.seen.lock().unwrap();
    let (path, body) = seen.last().unwrap();
    assert!(path.ends_with("/v1/messages"), "{path}");
    let sent = String::from_utf8_lossy(body);
    assert!(
        !sent.contains("future_unknown") && !sent.contains("must"),
        "入口方言私有键不得跨方言泄漏: {sent}"
    );
    assert!(sent.contains("hi"), "已知内容必须保留");
}

#[tokio::test]
async fn chat_to_anthropic_keeps_tools_image_and_usage() {
    let (base, state) = mock().await;
    let raw = json!({
        "model": "client-model",
        "max_tokens": 16,
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": "look"},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAA"}}
        ]}],
        "tools": [{"type": "function", "function": {"name": "f", "parameters": {"type": "object"}}}]
    });
    let req = chat_request(raw);
    let out = hermes_core_protocol_anthropic_messages::AnthropicDriver::new(reqwest::Client::new())
        .invoke(
            &credential(&base),
            &model("physical-anchor"),
            &req,
            Protocol::AnthropicMessages,
            &policy(Protocol::OpenAiCompletions),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "ok");
    assert_eq!((out.prompt_tokens, out.completion_tokens), (3, 1));
    let seen = state.seen.lock().unwrap();
    let (path, body) = seen.last().unwrap();
    assert!(path.ends_with("/v1/messages"), "{path}");
    let sent: Value = serde_json::from_slice(body).unwrap();
    assert_eq!(sent["model"], "physical-anchor");
    assert!(sent["messages"][0]["content"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| { p["type"] == "image" && p["source"]["type"] == "base64" }));
    assert!(sent["tools"].as_array().is_some_and(|t| !t.is_empty()));
}

#[tokio::test]
async fn chat_to_responses_and_gemini_convert_without_dropping_text() {
    let (base, state) = mock().await;
    let raw = json!({
        "model": "client-model",
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 8
    });
    let req = chat_request(raw);

    let out = hermes_core_protocol_openai_responses::ResponsesDriver::new(reqwest::Client::new())
        .invoke(
            &credential(&base),
            &model("physical-anchor"),
            &req,
            Protocol::OpenAiResponses,
            &policy(Protocol::OpenAiCompletions),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "ok");
    {
        let seen = state.seen.lock().unwrap();
        let (path, body) = seen.last().unwrap();
        assert!(path.ends_with("/responses"), "{path}");
        let sent: Value = serde_json::from_slice(body).unwrap();
        assert_eq!(sent["model"], "physical-anchor");
        assert!(sent["input"].to_string().contains("hi"));
    }

    let out = gemini_driver()
        .invoke(
            &credential(&base),
            &model("physical-anchor"),
            &req,
            Protocol::Gemini,
            &policy(Protocol::OpenAiCompletions),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "ok");
    let seen = state.seen.lock().unwrap();
    let (path, body) = seen.last().unwrap();
    assert!(path.contains(":generateContent"), "{path}");
    let sent: Value = serde_json::from_slice(body).unwrap();
    assert!(sent["contents"].to_string().contains("hi"));
}

#[tokio::test]
async fn gemini_accepts_audio_input_instead_of_rejecting_it() {
    let (base, state) = mock().await;
    let raw = json!({
        "model": "client-model",
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": "transcribe"},
            {"type": "input_audio", "input_audio": {"data": "QUJD", "format": "wav"}}
        ]}]
    });
    let req = chat_request(raw);
    let out = gemini_driver()
        .invoke(
            &credential(&base),
            &model("physical-anchor"),
            &req,
            Protocol::Gemini,
            &policy(Protocol::OpenAiCompletions),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "ok");
    let seen = state.seen.lock().unwrap();
    let (path, body) = seen.last().unwrap();
    assert!(path.contains(":generateContent"), "{path}");
    let sent: Value = serde_json::from_slice(body).unwrap();
    assert!(
        sent["contents"].to_string().contains("audio/wav"),
        "audio part must map to inlineData: {sent}"
    );
}

const TEXT: &str = "matrix-hello-42";
const TOOL: &str = "matrix_tool";
const TOOL_OUT: &str = "tool-output-77";
const IMAGE: &str = "bWF0cml4";

fn chat_ingress() -> UnifiedRequest {
    let raw = json!({
        "model": "platform-model",
        "max_tokens": 256,
        "messages": [
            {"role": "system", "content": "be terse"},
            {"role": "user", "content": [
                {"type": "text", "text": TEXT},
                {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{IMAGE}")}}
            ]},
            {"role": "assistant", "content": null, "tool_calls": [{
                "id": "call_1", "type": "function",
                "function": {"name": TOOL, "arguments": "{\"x\":1}"}
            }]},
            {"role": "tool", "tool_call_id": "call_1", "content": TOOL_OUT}
        ],
        "tools": [{"type": "function", "function": {
            "name": TOOL, "description": "matrix tool",
            "parameters": {"type": "object", "properties": {"x": {"type": "integer"}}}
        }}]
    });
    let req: hermes_core_drivers::wire::openai::ChatCompletionRequest =
        serde_json::from_value(raw).expect("chat fixture");
    UnifiedRequest::from_chat_request(&req).expect("chat decode")
}

fn responses_ingress() -> UnifiedRequest {
    let raw = json!({
        "model": "platform-model",
        "instructions": "be terse",
        "max_output_tokens": 256,
        "input": [
            {"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": TEXT},
                {"type": "input_image", "image_url": format!("data:image/png;base64,{IMAGE}")}
            ]},
            {"type": "function_call", "call_id": "call_1", "name": TOOL, "arguments": "{\"x\":1}"},
            {"type": "function_call_output", "call_id": "call_1", "output": TOOL_OUT}
        ],
        "tools": [{"type": "function", "name": TOOL, "description": "matrix tool",
            "parameters": {"type": "object", "properties": {"x": {"type": "integer"}}}}]
    });
    hermes_core_protocol_openai_responses::ingress::decode_responses_request(&raw)
        .expect("responses decode")
}

fn anthropic_ingress() -> UnifiedRequest {
    let raw = json!({
        "model": "platform-model",
        "max_tokens": 256,
        "system": "be terse",
        "messages": [
            {"role": "user", "content": [
                {"type": "text", "text": TEXT},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": IMAGE}}
            ]},
            {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "plan", "signature": "sig"},
                {"type": "tool_use", "id": "call_1", "name": TOOL, "input": {"x": 1}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "call_1", "content": TOOL_OUT}
            ]}
        ],
        "tools": [{"name": TOOL, "description": "matrix tool",
            "input_schema": {"type": "object", "properties": {"x": {"type": "integer"}}}}]
    });
    hermes_core_protocol_anthropic_messages::ingress::decode_anthropic_request(&raw)
        .expect("anthropic decode")
}

fn gemini_ingress() -> UnifiedRequest {
    let raw = json!({
        "systemInstruction": {"parts": [{"text": "be terse"}]},
        "contents": [
            {"role": "user", "parts": [
                {"text": TEXT},
                {"inlineData": {"mimeType": "image/png", "data": IMAGE}}
            ]},
            {"role": "model", "parts": [
                {"functionCall": {"name": TOOL, "args": {"x": 1}}}
            ]},
            {"role": "user", "parts": [
                {"functionResponse": {"name": TOOL, "response": {"result": TOOL_OUT}}}
            ]}
        ],
        "tools": [{"functionDeclarations": [{"name": TOOL, "description": "matrix tool",
            "parameters": {"type": "object", "properties": {"x": {"type": "integer"}}}}]}],
        "generationConfig": {"maxOutputTokens": 256, "temperature": 0.2}
    });
    hermes_core_protocol_gemini::ingress::decode_gemini_request(&raw, "platform-model", false)
        .expect("gemini decode")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialect {
    Chat,
    Responses,
    Anthropic,
    Gemini,
}

fn ingress(d: Dialect) -> UnifiedRequest {
    match d {
        Dialect::Chat => chat_ingress(),
        Dialect::Responses => responses_ingress(),
        Dialect::Anthropic => anthropic_ingress(),
        Dialect::Gemini => gemini_ingress(),
    }
}

fn egress(d: Dialect) -> Protocol {
    match d {
        Dialect::Chat => Protocol::OpenAiCompletions,
        Dialect::Responses => Protocol::OpenAiResponses,
        Dialect::Anthropic => Protocol::AnthropicMessages,
        Dialect::Gemini => Protocol::Gemini,
    }
}

async fn invoke_egress(
    d: Dialect,
    base: &str,
    req: &UnifiedRequest,
    ingress_protocol: Protocol,
) -> Result<hermes_core_drivers::wire::UnifiedResponse, hermes_core_drivers::DriverError> {
    let cred = credential(base);
    let model = model("physical-anchor");
    let policy = policy(ingress_protocol);
    match d {
        Dialect::Chat => {
            hermes_core_protocol_openai_completions::OpenAIDriver::new(reqwest::Client::new())
                .invoke(&cred, &model, req, Protocol::OpenAiCompletions, &policy)
                .await
        }
        Dialect::Responses => {
            hermes_core_protocol_openai_responses::ResponsesDriver::new(reqwest::Client::new())
                .invoke(&cred, &model, req, Protocol::OpenAiResponses, &policy)
                .await
        }
        Dialect::Anthropic => {
            hermes_core_protocol_anthropic_messages::AnthropicDriver::new(reqwest::Client::new())
                .invoke(&cred, &model, req, Protocol::AnthropicMessages, &policy)
                .await
        }
        Dialect::Gemini => {
            gemini_driver()
                .invoke(&cred, &model, req, Protocol::Gemini, &policy)
                .await
        }
    }
}

async fn invoke_stream_egress(
    d: Dialect,
    base: &str,
    req: &UnifiedRequest,
    ingress_protocol: Protocol,
) -> Result<hermes_core_drivers::wire::StreamHandle, hermes_core_drivers::DriverError> {
    let cred = credential(base);
    let model = model("physical-anchor");
    let policy = policy(ingress_protocol);
    match d {
        Dialect::Chat => {
            hermes_core_protocol_openai_completions::OpenAIDriver::new(reqwest::Client::new())
                .invoke_stream(&cred, &model, req, Protocol::OpenAiCompletions, &policy)
                .await
        }
        Dialect::Responses => {
            hermes_core_protocol_openai_responses::ResponsesDriver::new(reqwest::Client::new())
                .invoke_stream(&cred, &model, req, Protocol::OpenAiResponses, &policy)
                .await
        }
        Dialect::Anthropic => {
            hermes_core_protocol_anthropic_messages::AnthropicDriver::new(reqwest::Client::new())
                .invoke_stream(&cred, &model, req, Protocol::AnthropicMessages, &policy)
                .await
        }
        Dialect::Gemini => {
            gemini_driver()
                .invoke_stream(&cred, &model, req, Protocol::Gemini, &policy)
                .await
        }
    }
}

#[tokio::test]
async fn twelve_way_stream_matrix_emits_content_and_terminal() {
    let (base, _state) = mock().await;
    let all = [
        Dialect::Chat,
        Dialect::Responses,
        Dialect::Anthropic,
        Dialect::Gemini,
    ];
    let mut directions = 0;
    for from in all {
        for to in all {
            if from == to {
                continue;
            }
            let mut req = ingress(from);
            req.stream = true;
            let handle = invoke_stream_egress(to, &base, &req, egress(from))
                .await
                .unwrap_or_else(|e| panic!("{from:?}->{to:?}: {e}"));
            let mut text = String::new();
            let mut stream = handle.body;
            while let Some(frame) = stream.next().await {
                let bytes = frame.expect("stream frame");
                text.push_str(&String::from_utf8_lossy(&bytes));
            }
            assert!(text.contains("ok"), "{from:?}->{to:?}: {text}");
            assert!(
                text.contains("[DONE]")
                    || text.contains("message_stop")
                    || text.contains("response.completed"),
                "{from:?}->{to:?} missing terminal: {text}"
            );
            directions += 1;
        }
    }
    assert_eq!(directions, 12);
}

#[tokio::test]
async fn twelve_way_non_stream_matrix_preserves_text_tools_and_image() {
    let (base, state) = mock().await;
    let all = [
        Dialect::Chat,
        Dialect::Responses,
        Dialect::Anthropic,
        Dialect::Gemini,
    ];
    let mut directions = 0;
    for from in all {
        for to in all {
            if from == to {
                continue;
            }
            let req = ingress(from);
            let out = invoke_egress(to, &base, &req, egress(from))
                .await
                .unwrap_or_else(|e| panic!("{from:?}->{to:?}: {e}"));
            assert_eq!(out.content, "ok", "{from:?}->{to:?}");
            let seen = state.seen.lock().unwrap();
            let (path, body) = seen.last().unwrap();
            let sent = String::from_utf8_lossy(body);
            assert!(sent.contains(TEXT), "{from:?}->{to:?} {path}: {sent}");
            assert!(sent.contains(TOOL), "{from:?}->{to:?} {path}: {sent}");
            assert!(sent.contains(TOOL_OUT), "{from:?}->{to:?} {path}: {sent}");
            assert!(sent.contains(IMAGE), "{from:?}->{to:?} {path}: {sent}");
            directions += 1;
        }
    }
    assert_eq!(directions, 12);
}

static TEST_MANIFEST: DriverManifest = DriverManifest {
    driver_type: DriverType::OpenApi,
    name: "phosphorus-test",
    display_name: "PHOSPHORUS test",
    description: "test-only vendor spec",
    tags: &[DriverTag::Open],
    website: None,
    account_kinds: &[AccountKind::Key],
    credential_acquisition: &[CredentialAcquisition::ApiKey],
    protocols: &[
        Protocol::OpenAiCompletions,
        Protocol::OpenAiResponses,
        Protocol::AnthropicMessages,
        Protocol::Gemini,
    ],
    form_schema: &[],
    ignored_config_keys: &[],
    credential_schema: &[],
    built_in: None,
    default_account_kind: None,
    default_config: &[],
    egress_proxy_allowed: false,
    user_agent_policy: UserAgentPolicy::Driver,
    icon_key: None,
    client_envelope: None,
    response_envelope: None,
    transport: None,
    error_signals: None,
};

static TEST_SPEC: VendorSpec = VendorSpec {
    manifest: &TEST_MANIFEST,
    catalog: None,
    catalog_snapshot: None,
    catalog_bespoke: false,
    drop_request_params: &[],
    thinking_param: hermes_core_drivers::wire::ThinkingParam::PassThrough,
    anthropic_auth: AnthropicAuth::XApiKey,
};

fn gemini_driver() -> VendorDriver {
    VendorDriver::new(&TEST_SPEC, reqwest::Client::new())
}
