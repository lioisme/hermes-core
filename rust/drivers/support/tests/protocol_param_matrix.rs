//! T11 四方言参数无损矩阵：同一 canonical 请求经四个出口 builder，
//! 每项参数要么在目标 wire 可见（有对应字段），要么显式 Unsupported 拒绝，
//! 禁静默丢弃。另含响应 parse/encode 双向锁定（多 choice、reasoning_tokens）。

use hermes_core_drivers::wire::{Message, Role, ThinkingParam, UnifiedRequest};
use hermes_core_drivers::DriverError;
use serde_json::{json, Value};

fn base() -> UnifiedRequest {
    UnifiedRequest {
        thinking_param: ThinkingParam::PassThrough,
        echo_model: None,
        model: "physical-m".into(),
        messages: vec![
            Message {
                role: Role::System,
                content: Some(json!([{
                    "type": "text",
                    "text": "be terse",
                    "cache_control": {"type": "ephemeral"}
                }])),
                ..Message::default()
            },
            Message {
                role: Role::User,
                content: Some(json!([
                    {"type": "text", "text": "look"},
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAA"}}
                ])),
                ..Message::default()
            },
        ],
        max_tokens: Some(4096),
        temperature: Some(0.7),
        top_p: Some(0.9),
        top_k: Some(40),
        tools: Some(vec![json!({
            "type": "function",
            "function": {"name": "f", "description": "d", "parameters": {"type": "object"}}
        })]),
        tool_choice: Some(json!("auto")),
        ..UnifiedRequest::default()
    }
}

fn anthropic_body(r: &UnifiedRequest) -> Result<Value, DriverError> {
    hermes_core_protocol_anthropic_messages::build_anthropic_body(r, false)
}
fn gemini_body(r: &UnifiedRequest) -> Result<Value, DriverError> {
    hermes_core_protocol_gemini::build_gemini_body(r)
}
fn responses_body(r: &UnifiedRequest) -> Result<Value, DriverError> {
    hermes_core_protocol_openai_responses::build_responses_body(r, false)
}
fn chat_body(r: &UnifiedRequest) -> Result<Value, DriverError> {
    hermes_core_protocol_openai_completions::build_chat_body(r, false)
}

fn approx(v: &Value, want: f64) -> bool {
    v.as_f64().is_some_and(|x| (x - want).abs() < 1e-6)
}

fn unsupported(r: Result<Value, DriverError>, what: &str) {
    match r {
        Err(DriverError::Unsupported(m)) => {
            assert!(m.contains(what), "拒绝理由须含 `{what}`：{m}");
        }
        other => panic!("`{what}` 必须显式拒绝，得到: {other:?}"),
    }
}

/// 四出口同请求：共享参数各自可见（temperature/top_p/max/tool/图片），
/// Anthropic 独占 top_k、Gemini 独占 topK，Chat 结构化路径不带 top_k。
#[test]
fn matrix_shared_params_visible_per_dialect() {
    let r = base();
    let a = anthropic_body(&r).unwrap();
    assert_eq!(a["max_tokens"], 4096);
    assert!(approx(&a["temperature"], 0.7), "{a}");
    assert!(approx(&a["top_p"], 0.9));
    assert_eq!(a["top_k"], 40);
    assert_eq!(a["tools"][0]["name"], "f");
    assert!(a["messages"].to_string().contains("image"));

    let g = gemini_body(&r).unwrap();
    assert!(approx(&g["generationConfig"]["temperature"], 0.7));
    assert!(approx(&g["generationConfig"]["topP"], 0.9));
    assert_eq!(g["generationConfig"]["maxOutputTokens"], 4096);
    assert_eq!(g["generationConfig"]["topK"], 40);
    assert!(g["contents"].to_string().contains("inlineData"));

    let resp = responses_body(&r).unwrap();
    assert_eq!(resp["max_output_tokens"], 4096);
    assert!(approx(&resp["temperature"], 0.7));
    assert!(resp["input"].to_string().contains("input_image"));

    let chat = chat_body(&r).unwrap();
    assert!(chat.get("top_k").is_none(), "Chat wire 无 top_k：{chat}");
}

/// Anthropic 目标 seed/presence/frequency 无 wire 字段 ⇒ 显式拒绝（禁 debug 静默丢）。
#[test]
fn anthropic_rejects_seed_and_penalties() {
    let mut r = base();
    r.seed = Some(42);
    unsupported(anthropic_body(&r), "seed");
    r.seed = None;
    r.presence_penalty = Some(0.1);
    unsupported(anthropic_body(&r), "presence_penalty");
    r.presence_penalty = None;
    r.frequency_penalty = Some(0.2);
    unsupported(anthropic_body(&r), "frequency_penalty");
}

/// Chat/Responses 目标 seed/penalties：Chat wire 有字段保留；Responses 无位 ⇒ 拒绝。
#[test]
fn chat_keeps_seed_responses_rejects() {
    let mut r = base();
    r.seed = Some(42);
    r.presence_penalty = Some(0.1);
    let chat = chat_body(&r).unwrap();
    assert_eq!(chat["seed"], 42);
    unsupported(responses_body(&r), "seed");
}

/// Gemini 目标 seed/penalties/top_k 均有 generationConfig 字段（presencePenalty 等）。
#[test]
fn gemini_carries_seed_penalties_topk() {
    let mut r = base();
    r.seed = Some(42);
    r.presence_penalty = Some(0.1);
    r.frequency_penalty = Some(0.2);
    let g = gemini_body(&r).unwrap();
    let gc = &g["generationConfig"];
    assert_eq!(gc["seed"], 42);
    assert!(approx(&gc["presencePenalty"], 0.1));
    assert!(approx(&gc["frequencyPenalty"], 0.2));
}

/// Anthropic thinking 开时上游强制 temperature=1 ⇒ 省略（行为锁定，协议强制）。
#[test]
fn anthropic_thinking_omits_temperature() {
    let mut r = base();
    r.reasoning_budget_tokens = Some(2048);
    let a = anthropic_body(&r).unwrap();
    assert!(
        a.get("temperature").is_none(),
        "thinking 开须删 temperature：{a}"
    );
    assert_eq!(a["thinking"]["budget_tokens"], 2048);
}

/// thinking 预算 >= max_tokens：Anthropic 上游 必拒 budget>=max ⇒ 显式拒绝（禁丢整段思考）。
#[test]
fn anthropic_thinking_budget_ge_max_rejects() {
    let mut r = base();
    r.max_tokens = Some(1024);
    r.reasoning_budget_tokens = Some(2048);
    unsupported(anthropic_body(&r), "budget_tokens");
}

/// Anthropic max_tokens 缺失：OpenAI 入口可选、Anthropic 必填 ⇒ 转换层按
/// `max_tokens_convergence` 声明补同源默认（经 chat 入口的客户端不感知）。
#[test]
fn anthropic_missing_max_tokens_falls_back_to_declared_default() {
    let mut r = base();
    r.max_tokens = None;
    let a = anthropic_body(&r).unwrap();
    assert_eq!(a["max_tokens"], 4096, "缺省必须收敛到声明默认 4096");
}

/// system 块 cache_control：结构化路径压平为字符串会丢 ⇒ 保留块数组形态。
#[test]
fn anthropic_system_cache_control_preserved_as_blocks() {
    let a = anthropic_body(&base()).unwrap();
    let sys = &a["system"];
    assert!(
        sys.is_array(),
        "带 cache_control 时 system 须为块数组：{sys}"
    );
    assert_eq!(sys[0]["cache_control"]["type"], "ephemeral");
    assert_eq!(sys[0]["text"], "be terse");
}

/// 无 cache_control 的纯文本 system 保持字符串形态（兼容锁定）。
#[test]
fn anthropic_plain_system_stays_string() {
    let mut r = base();
    r.messages[0].content = Some(json!("plain sys"));
    let a = anthropic_body(&r).unwrap();
    assert_eq!(a["system"], "plain sys");
}

/// n>1：Anthropic 无多候选 ⇒ 已有拒绝锁定；canonical 层 Responses 同拒绝。
#[test]
fn n_gt_one_rejected_at_anthropic_and_responses() {
    let mut r = base();
    r.n = Some(2);
    unsupported(anthropic_body(&r), "n>1");
    unsupported(responses_body(&r), "n>1");
    // Chat 有 n 字段：保留。
    assert_eq!(chat_body(&r).unwrap()["n"], 2);
    // Gemini candidateCount 可承载。
    assert_eq!(
        gemini_body(&r).unwrap()["generationConfig"]["candidateCount"],
        2
    );
}

/// encode_anthropic_response：多 choice（n>1 上游信封）不得只取 [0] 静默丢其余。
#[test]
fn encode_anthropic_response_multi_choice_rejects() {
    let env = json!({
        "id": "x", "choices": [
            {"message": {"content": "a"}, "finish_reason": "stop"},
            {"message": {"content": "b"}, "finish_reason": "stop"}
        ],
        "usage": {"prompt_tokens": 1, "completion_tokens": 1}
    });
    match hermes_core_protocol_anthropic_messages::ingress::encode_anthropic_response(&env, "m") {
        Err(DriverError::Unsupported(m)) => assert!(m.contains("choice"), "{m}"),
        Ok(v) => panic!("多 choice 必须拒绝而非只取 [0]，得到: {v}"),
        Err(e) => panic!("多 choice 必须 Unsupported，得到: {e:?}"),
    }
}

/// Gemini reasoning_tokens：上游 usageMetadata.thoughtsTokenCount 有值则解析，无则 0。
#[test]
fn gemini_reasoning_tokens_parsed_when_present() {
    let v = json!({
        "candidates": [{"content": {"parts": [{"text": "ok"}]}, "finishReason": "STOP"}],
        "usageMetadata": {"promptTokenCount": 3, "candidatesTokenCount": 5,
            "thoughtsTokenCount": 7, "totalTokenCount": 15}
    });
    let out = hermes_core_protocol_gemini::parse_gemini_response(&v).unwrap();
    assert_eq!(out.reasoning_tokens, 7, "thoughtsTokenCount 须解析");
    assert_eq!(out.completion_tokens, 5);
}

/// preserve_extra 白名单审计：逐键核对（本矩阵扩至 store/user/metadata/service_tier
/// 与 Gemini safetySettings/cachedContent、Anthropic metadata）。
/// Chat store/user/metadata/service_tier 有 wire 字段；Gemini 无 store ⇒ extra 不上行，
/// 且结构化字段 store 在 Gemini 目标须显式拒绝（当前登记说明见 build_gemini_body）。
#[test]
fn preserve_extra_whitelist_per_dialect() {
    let mut r = base();
    r.extra = json!({
        "store": true, "prompt_cache_key": "ck", "service_tier": "flex",
        "metadata": {"k": "v"}, "safetySettings": [{"category": "X"}],
        "cachedContent": "cached-1", "top_k": 99, "unknown_foreign": 1
    });
    let chat = chat_body(&r).unwrap();
    assert_eq!(chat["prompt_cache_key"], "ck");
    assert_eq!(chat["service_tier"], "flex");
    assert!(
        chat.get("safetySettings").is_none(),
        "Gemini 私有键不得泄漏 Chat"
    );

    let g = gemini_body(&r).unwrap();
    assert_eq!(g["cachedContent"], "cached-1");
    assert_eq!(g["safetySettings"][0]["category"], "X");
    assert!(
        g.get("prompt_cache_key").is_none(),
        "Chat 私有键不得泄漏 Gemini"
    );

    let a = anthropic_body(&r).unwrap();
    // Anthropic 白名单仅 top_k（extra 99 不得覆盖结构化 top_k=40）。
    assert_eq!(a["top_k"], 40);
    assert!(a.get("prompt_cache_key").is_none());
}

/// Responses 目标 store：extra/结构化 store 的处置锁定（Responses 有 store 字段但
/// 构建器默认显式 false；客户端显式值须保留）。
#[test]
fn responses_store_explicit_value_honored() {
    let mut r = base();
    r.store = Some(true);
    assert_eq!(responses_body(&r).unwrap()["store"], true);
}

/// Gemini metadata：客户端追踪标签，无官方位 ⇒ 任意键按 D6 登记丢弃，不拒绝
/// 整请求（拒绝会让带 trace 标签的 OpenAI 客户端整体不可用）。store 同理。
#[test]
fn gemini_metadata_any_keys_dropped_not_rejected() {
    let mut r = base();
    r.store = Some(true);
    let g = gemini_body(&r).unwrap();
    assert!(g.get("store").is_none());
    r.metadata = Some(json!({"user_id": "u-1", "trace": "abc"}));
    let g = gemini_body(&r).unwrap();
    assert!(g.get("metadata").is_none(), "gemini 无 metadata 位，须丢弃");
    assert!(g.get("trace").is_none(), "禁止把外来键摊平进请求体");
}

/// 思考档位量化（协议固有，不改实现，仅锁定）：xhigh/max→high（整型 32768 预算阈值）。
#[test]
fn thinking_quantization_locked() {
    use hermes_core_drivers::wire::{
        normalize_reasoning_effort, reasoning_budget_from_effort, reasoning_effort_from_budget,
    };
    // OpenAI 档位归一：xhigh/max 钳为 high（上限明示）。
    assert_eq!(normalize_reasoning_effort("xhigh").as_deref(), Some("high"));
    assert_eq!(normalize_reasoning_effort("max").as_deref(), Some("high"));
    // 数值预算域的对应：32768 仍在预算域存活，仅转档位名时落到 xhigh。
    assert_eq!(reasoning_budget_from_effort("xhigh"), Some(32768));
    assert_eq!(reasoning_effort_from_budget(32768), "xhigh");
}
