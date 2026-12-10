//! COPPER_V1 D5(不变量 V324):Cloud Code Assist 私有 `v1internal` 出站信封。
//!
//! 参考实现走的是**私有 wire**,不是公开 `generateContent`:路径固定
//! `POST {host}/v1internal:streamGenerateContent?alt=sse`,模型在 **body 里**
//! (非路径),请求体是**双信封**:
//!
//! ```jsonc
//! { "model": "<上游名(含 tier 后缀)>", "project": "<cloudaicompanionProject>",
//!   "request": { "contents": [...], "systemInstruction": {...}, "tools": [...],
//!                "toolConfig": {...}, "generationConfig": {...}, "sessionId": "<int64 串>" },
//!   "requestId": "agent/<ms>/<hex>", "userAgent": "antigravity" }
//! ```
//!
//! 三条硬约束(上游实测):
//! ① **键序字母序强制** —— 上游(Go)按 map 键序观察字节,而 TS/本站
//!    `serde_json` 是 `preserve_order` 插入序 ⇒ 必须递归排序(否则上游指纹判非官方);
//! ② 流帧是 `{"response": {...}}` 或裸 `Response`(两种都要吃);
//! ③ `thoughtSignature` 属 `functionCall` 部件,跨轮回环由**驱动**承担(DB/凭据域,
//!    不用进程内文件 —— C9);本模块只负责信封与帧解包。
//!
//! 本模块**只做 wire 形状**,零厂商名、零业务语义(与 `ingress` 同纪律)。

use hermes_core_drivers::wire::{UnifiedRequest, UnifiedResponse};
use serde_json::{json, Map, Value};

use crate::ingress::{build_gemini_body, parse_gemini_response};

/// D5:信封装配所需的请求级材料(驱动按渠道/凭据/请求现算,协议层零推导)。
#[derive(Debug, Clone)]
pub struct GeminiInternalParams {
    /// 上游模型名(**含 tier 后缀** —— 后缀是准入键,裸名 404)。
    pub model: String,
    /// Cloud Code Assist 项目 id(`loadCodeAssist` 解析;空 = 免费档回落值)。
    pub project: String,
    /// 派生会话 id(int64 十进制串;驱动按 FNV-1a 现算,见 D14)。
    pub session_id: String,
    /// 请求追踪 id(`agent/<epochMs>/<hex8>`)。
    pub request_id: String,
    /// 信封顶层 `userAgent`(常量;与 UA 头不同物)。
    pub user_agent: &'static str,
}

/// D5:递归字母序键排序(数组保序,对象键升序)。
///
/// `serde_json` 开 `preserve_order` ⇒ `Map` 是插入序;上游按 Go map 序列化,
/// 键序属**可观测指纹** ⇒ 出站前一律过本函数(纯函数,可 golden)。
pub fn sort_json_keys(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                out.insert(k.clone(), sort_json_keys(&m[k]));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(sort_json_keys).collect()),
        other => other.clone(),
    }
}

/// D5:canonical 请求 → `v1internal` 双信封(**键序字母序**)。
///
/// 内层 `request` = 公开 `generateContent` 体(复用 [`build_gemini_body`],单一
/// 翻译源)+ `sessionId`;外层四键由 [`GeminiInternalParams`] 供给。
pub fn build_gemini_internal_body(
    req: &UnifiedRequest,
    p: &GeminiInternalParams,
) -> Result<Value, hermes_core_drivers::DriverError> {
    let mut inner = build_gemini_body(req)?;
    if let Some(obj) = inner.as_object_mut() {
        obj.insert("sessionId".into(), json!(p.session_id));
    }
    Ok(sort_json_keys(&json!({
        "model": p.model,
        "project": p.project,
        "request": inner,
        "requestId": p.request_id,
        "userAgent": p.user_agent,
    })))
}

/// D5:流帧解包 —— `{"response": X}` ⇒ `X`;裸 `Response`(自带 `candidates`)
/// ⇒ 自身;其余(纯信封/畸形帧)⇒ `None`(跳过,不发明内容)。
pub fn unwrap_internal_frame(v: &Value) -> Option<&Value> {
    if let Some(inner) = v.get("response") {
        return inner.is_object().then_some(inner);
    }
    v.get("candidates").is_some().then_some(v)
}

/// D5:非流式回程解包(与流侧同判据单源)。
pub fn unwrap_internal_response(
    v: &Value,
) -> Result<UnifiedResponse, hermes_core_drivers::DriverError> {
    parse_gemini_response(unwrap_internal_frame(v).unwrap_or(v))
}

/// D5:上游 `v1internal` 流帧 → canonical `chat.completion.chunk`。
///
/// 状态机只累积「用量 + 终止原因 + 工具调用」;文本逐帧直出。工具调用按
/// **index 归并后在终帧一次给出**(与 `GeminiEgressTranslator` 反向同律:
/// 逐片转发客户端拼不回对象)。
#[derive(Debug)]
pub struct GeminiInternalStream {
    model: String,
    id: String,
    created: i64,
    prompt_tokens: u64,
    completion_tokens: u64,
    cached_tokens: u64,
    finish: Option<String>,
    calls: Vec<(String, String, String)>,
    out_chars: usize,
}

impl GeminiInternalStream {
    pub fn new(model: &str) -> Self {
        Self {
            model: model.to_string(),
            id: format!("chatcmpl-{}", uuid_like()),
            created: hermes_core_primitives::time::now_epoch(),
            prompt_tokens: 0,
            completion_tokens: 0,
            cached_tokens: 0,
            finish: None,
            calls: Vec::new(),
            out_chars: 0,
        }
    }

    fn chunk(&self, delta: Value, finish: Option<String>) -> Value {
        json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{"index": 0, "delta": delta, "logprobs": null, "finish_reason": finish}],
        })
    }

    /// 喂入一条上游帧(已解包的内层 `Response`),返回需下发的 canonical 块。
    pub fn feed(&mut self, inner: &Value) -> Vec<Value> {
        let mut out = Vec::new();
        if let Some(u) = inner.get("usageMetadata") {
            self.prompt_tokens = u
                .get("promptTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(self.prompt_tokens);
            self.completion_tokens = u
                .get("candidatesTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(self.completion_tokens);
            self.cached_tokens = u
                .get("cachedContentTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(self.cached_tokens);
        }
        let Some(candidate) = inner
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
        else {
            // 纯 usage 帧 / 空候选帧:消费用量,不产内容(参考实现同律)
            return out;
        };
        if let Some(reason) = candidate.get("finishReason").and_then(Value::as_str) {
            self.finish = Some(reason.to_ascii_lowercase());
        }
        let parts = candidate
            .get("content")
            .and_then(|c| c.get("parts"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for p in &parts {
            if let Some(t) = p.get("text").and_then(Value::as_str) {
                if !t.is_empty() {
                    self.out_chars += t.chars().count();
                    out.push(self.chunk(json!({"content": t}), None));
                }
            }
            if let Some(fc) = p.get("functionCall") {
                let idx = self.calls.len();
                self.calls.push((
                    format!("call_{idx}"),
                    fc.get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    fc.get("args")
                        .map(|a| a.to_string())
                        .unwrap_or_else(|| "{}".into()),
                ));
            }
        }
        out
    }

    /// 收敛帧:工具调用(若有)+ 终止原因 + 用量。
    pub fn finish_frames(&mut self) -> Vec<Value> {
        let mut out = Vec::new();
        if !self.calls.is_empty() {
            let calls: Vec<Value> = self
                .calls
                .iter()
                .map(|(id, name, args)| {
                    json!({"index": 0, "id": id, "type": "function",
                           "function": {"name": name, "arguments": args}})
                })
                .collect();
            out.push(self.chunk(json!({"tool_calls": calls}), None));
        }
        out.push(self.chunk(
            json!({}),
            self.finish.clone().or_else(|| Some("stop".into())),
        ));
        out
    }

    /// 流尾用量块(与另三腿同形;上游未报量时按字符估算,用量零丢失)。
    pub fn usage_frame(&self) -> Value {
        let completion = if self.completion_tokens == 0 && self.out_chars > 0 {
            hermes_core_drivers::wire::estimated_completion_tokens(self.out_chars)
        } else {
            self.completion_tokens as u32
        };
        json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [],
            "usage": {
                "prompt_tokens": self.prompt_tokens,
                "completion_tokens": completion,
                "total_tokens": self.prompt_tokens as u32 + completion,
            },
        })
    }

    /// 逐块用量槽(GALLIUM V150 同律:断连半途不得落 0,估算诚实位随行)。
    pub fn usage(&self) -> hermes_core_drivers::wire::StreamUsage {
        let estimated = self.completion_tokens == 0 && self.out_chars > 0;
        hermes_core_drivers::wire::StreamUsage {
            prompt_tokens: self.prompt_tokens as u32,
            completion_tokens: if estimated {
                hermes_core_drivers::wire::estimated_completion_tokens(self.out_chars)
            } else {
                self.completion_tokens as u32
            },
            cached_tokens: self.cached_tokens as u32,
            cache_write_tokens: 0,
            cache_write_1h_tokens: 0,
            reasoning_tokens: 0,
            estimated,
        }
    }
}

/// 进程内唯一性足够(仅用于 chunk id 外观);非安全语义 ⇒ 不引随机源依赖。
/// TG05/D2:取时钟收编单源(纳秒盐 = `shared::time::now_epoch_nanos`)。
fn uuid_like() -> String {
    let n = hermes_core_primitives::time::now_epoch_nanos();
    format!("{n:x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn params() -> GeminiInternalParams {
        GeminiInternalParams {
            model: "gemini-3.8-flash-high".into(),
            project: "proj-1".into(),
            session_id: "-6686302828062879362".into(),
            request_id: "agent/1700/deadbeef".into(),
            user_agent: "antigravity",
        }
    }

    #[test]
    fn sort_json_keys_is_recursive_and_alphabetical() {
        let v = json!({"b": 1, "a": {"z": 1, "y": [{"n": 1, "m": 2}]}});
        let s = sort_json_keys(&v);
        let top: Vec<&String> = s.as_object().unwrap().keys().collect();
        assert_eq!(top, vec!["a", "b"]);
        let inner: Vec<&String> = s["a"].as_object().unwrap().keys().collect();
        assert_eq!(inner, vec!["y", "z"]);
        let leaf: Vec<&String> = s["a"]["y"][0].as_object().unwrap().keys().collect();
        assert_eq!(leaf, vec!["m", "n"]);
    }

    /// AC-08 golden:双信封五顶层键按字母序(model < project < request < requestId
    /// < userAgent —— 注意 `requestId` 的 `I` 是大写,ASCII 序在 `request` 之后)。
    #[test]
    fn internal_body_is_double_envelope_with_alphabetical_keys() {
        let req = hermes_core_drivers::wire::UnifiedRequest {
            thinking_param: Default::default(),
            model: "gemini-3.8-flash".into(),
            messages: vec![hermes_core_drivers::wire::Message {
                role: hermes_core_drivers::wire::Role::User,
                content: Some(json!("hi")),
                ..Default::default()
            }],
            ..Default::default()
        };
        let body = build_gemini_internal_body(&req, &params()).unwrap();
        let keys: Vec<&String> = body.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            vec!["model", "project", "request", "requestId", "userAgent"]
        );
        assert_eq!(body["request"]["sessionId"], "-6686302828062879362");
        assert_eq!(body["userAgent"], "antigravity");
        assert!(body["request"]["contents"].is_array());
        // 内层同受字母序约束
        let inner: Vec<&String> = body["request"].as_object().unwrap().keys().collect();
        assert_eq!(inner.first().copied(), Some(&"contents".to_string()));
    }

    #[test]
    fn frame_unwrap_accepts_both_shapes() {
        let wrapped =
            json!({"response": {"candidates": [{"content": {"parts": [{"text": "a"}]}}]}});
        assert!(unwrap_internal_frame(&wrapped).is_some());
        let bare = json!({"candidates": [{"content": {"parts": [{"text": "b"}]}}]});
        assert!(unwrap_internal_frame(&bare).is_some());
        assert!(unwrap_internal_frame(&json!({"status": "ok"})).is_none());
    }

    #[test]
    fn stream_translates_text_usage_and_finish() {
        let mut s = GeminiInternalStream::new("gemini-3.8-flash");
        let f1 = json!({"candidates": [{"content": {"parts": [{"text": "he"}]}}]});
        let out = s.feed(&f1);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["choices"][0]["delta"]["content"], "he");
        let f2 = json!({
            "candidates": [{"content": {"parts": [{"text": "llo"}]}, "finishReason": "STOP"}],
            "usageMetadata": {"promptTokenCount": 7, "candidatesTokenCount": 3}
        });
        let _ = s.feed(&f2);
        let fin = s.finish_frames();
        assert_eq!(fin.last().unwrap()["choices"][0]["finish_reason"], "stop");
        let u = s.usage_frame();
        assert_eq!(u["usage"]["prompt_tokens"], 7);
        assert_eq!(u["usage"]["completion_tokens"], 3);
        assert_eq!(s.usage().prompt_tokens, 7);
    }

    #[test]
    fn stream_merges_tool_calls_into_single_frame() {
        let mut s = GeminiInternalStream::new("m");
        let frame = json!({"candidates": [{"content": {"parts": [
            {"functionCall": {"name": "get_x", "args": {"a": 1}}}
        ]}}]});
        let _ = s.feed(&frame);
        let fin = s.finish_frames();
        let calls = fin[0]["choices"][0]["delta"]["tool_calls"]
            .as_array()
            .unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["function"]["name"], "get_x");
        assert_eq!(calls[0]["function"]["arguments"], "{\"a\":1}");
    }

    #[test]
    fn unreported_usage_is_estimated_not_zero() {
        let mut s = GeminiInternalStream::new("m");
        let _ = s.feed(&json!({"candidates": [{"content": {"parts": [{"text": "12345678"}]}}]}));
        assert!(
            s.usage_frame()["usage"]["completion_tokens"]
                .as_u64()
                .unwrap()
                > 0
        );
    }
}
