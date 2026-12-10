//! PHOSPHORUS_V1：core 驱动级并发压测（默认 #[ignore]，专项执行）。
//!
//! 用法：
//!   cargo test --release -p hermes-core-driver-support --test protocol_load -- --ignored --nocapture
//! 可用 `PHOSPHORUS_LEVELS` 覆盖并发档（缺省 10,100,1000,10000）。
//!
//! 判据：每档全部请求 2xx/解析成功；0 传输错误；记录墙钟与 RPS。
//! 这是 core 库内直调 Driver 的开销读数，不经 router HTTP 面。

use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::http::Request;
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use hermes_core_drivers::wire::{PhysicalModel, UnifiedRequest};
use hermes_core_drivers::{ChannelCredential, Driver, OutboundPolicy, Protocol};
use serde_json::{json, Value};
use tokio::net::TcpListener;

async fn upstream(_req: Request<Body>) -> Response {
    Json(json!({
        "id": "chatcmpl_load", "object": "chat.completion", "created": 1,
        "model": "upstream-physical",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"},
                     "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 3, "completion_tokens": 1, "total_tokens": 4}
    }))
    .into_response()
}

async fn mock_base() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(any(upstream)))
            .await
            .unwrap()
    });
    format!("http://{addr}")
}

fn credential(base: &str) -> ChannelCredential {
    ChannelCredential {
        base_url: base.into(),
        api_key: "test-key".into(),
        user_agent: String::new(),
        vendor_config: Value::Null,
        signing: None,
        envelope: None,
        response_envelope: None,
        proxy_url: None,
    }
}

fn model() -> PhysicalModel {
    PhysicalModel {
        id: 1,
        vendor_name: "test".into(),
        name: "physical-anchor".into(),
        config: Value::Null,
    }
}

fn request() -> UnifiedRequest {
    let raw = json!({
        "model": "client-model",
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 8
    });
    let mut req: UnifiedRequest = serde_json::from_value(raw.clone()).unwrap();
    req.model = "physical-anchor".into();
    req.raw_body = Some(raw);
    req
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "PHOSPHORUS load: run explicitly in release"]
async fn concurrent_conformance_ladder() {
    let levels: Vec<usize> = std::env::var("PHOSPHORUS_LEVELS")
        .unwrap_or_else(|_| "10,100,1000,10000".into())
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    let base = mock_base().await;
    let cred = Arc::new(credential(&base));
    let mdl = Arc::new(model());
    let req = Arc::new(request());

    for level in levels {
        let client = reqwest::Client::builder()
            .pool_max_idle_per_host(level)
            .build()
            .unwrap();
        let driver = Arc::new(hermes_core_protocol_openai_completions::OpenAIDriver::new(
            client,
        ));
        let start = Instant::now();
        let mut handles = Vec::with_capacity(level);
        for _ in 0..level {
            let driver = driver.clone();
            let cred = cred.clone();
            let mdl = mdl.clone();
            let req = req.clone();
            handles.push(tokio::spawn(async move {
                driver
                    .invoke(
                        &cred,
                        &mdl,
                        &req,
                        Protocol::OpenAiCompletions,
                        &OutboundPolicy::default(),
                    )
                    .await
                    .map(|r| r.content)
            }));
        }
        let mut ok = 0usize;
        let mut errs = Vec::new();
        for h in handles {
            match h.await.unwrap() {
                Ok(_) => ok += 1,
                Err(e) => errs.push(e.to_string()),
            }
        }
        let elapsed = start.elapsed();
        let rps = level as f64 / elapsed.as_secs_f64().max(0.001);
        println!(
            "PHOSPHORUS core load: concurrency={level} ok={ok} errors={} elapsed={:?} rps={:.1}",
            errs.len(),
            elapsed,
            rps
        );
        assert!(errs.is_empty(), "concurrency {level} errors: {errs:?}");
    }
}
