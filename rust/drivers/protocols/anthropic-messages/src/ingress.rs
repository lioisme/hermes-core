use hermes_core_drivers::wire::UnifiedRequest;
use hermes_core_drivers::DriverError;
use serde_json::{json, Value};

// ─── ingress(RECTIFY_V3 D13):/v1/messages 入口方言 ⇄ canonical ───

/// Anthropic Messages 入口请求 → canonical UnifiedRequest(方言解码)。
/// 子集:model、messages(role/content)、system(string 或 block 数组)、max_tokens
/// (必填,Anthropic 契约)、temperature/top_p/stop_sequences/stream;tools/
/// tool_choice 原样透传;其余字段进 extra。
pub fn decode_anthropic_request(v: &Value) -> Result<UnifiedRequest, DriverError> {
    use hermes_core_drivers::wire::{Message, Role};
    let model = v
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| DriverError::BuildRequest("anthropic: model is required".into()))?
        .to_string();
    // max_tokens 必填(Anthropic Messages 契约;缺失即 400)
    let max_tokens = v
        .get("max_tokens")
        .and_then(Value::as_u64)
        .ok_or_else(|| DriverError::BuildRequest("anthropic: max_tokens is required".into()))?
        as u32;
    let mut messages: Vec<Message> = Vec::new();
    match v.get("system") {
        Some(Value::String(t)) => messages.push(Message {
            role: Role::System,
            content: Some(Value::String(t.clone())),
            ..Message::default()
        }),
        Some(Value::Array(blocks)) => messages.push(Message {
            role: Role::System,
            content: Some(Value::Array(blocks.clone())),
            ..Message::default()
        }),
        _ => {}
    }
    let Some(Value::Array(items)) = v.get("messages") else {
        return Err(DriverError::BuildRequest(
            "anthropic: messages array is required".into(),
        ));
    };
    for it in items {
        let role = it.get("role").and_then(Value::as_str).unwrap_or("user");
        let r = match role {
            "assistant" => Role::Assistant,
            _ => Role::User,
        };
        let content = match it.get("content") {
            Some(Value::String(t)) => Some(Value::String(t.clone())),
            Some(Value::Array(blocks)) => {
                // PLATINUM_V2 D5:富内容原样保留(text/image/tool_use/tool_result/
                // thinking);出口 builder 按目标方言逐块转换,禁静默丢块。
                Some(Value::Array(blocks.clone()))
            }
            other => other.cloned(),
        };
        messages.push(Message {
            role: r,
            content,
            ..Message::default()
        });
    }
    let stop: Option<Value> = v.get("stop_sequences").cloned().filter(|s| !s.is_null());
    let stream = v.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let mut extra = v.clone();
    if let Some(o) = extra.as_object_mut() {
        for k in [
            "model",
            "messages",
            "system",
            "max_tokens",
            "temperature",
            "top_p",
            "stop_sequences",
            "stream",
            "tools",
            "tool_choice",
        ] {
            o.remove(k);
        }
    }
    Ok(UnifiedRequest {
        thinking_param: Default::default(),
        echo_model: None,
        model,
        messages,
        stream,
        max_tokens: Some(max_tokens),
        temperature: v
            .get("temperature")
            .and_then(Value::as_f64)
            .map(|f| f as f32),
        top_p: v.get("top_p").and_then(Value::as_f64).map(|f| f as f32),
        top_k: v
            .get("top_k")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok()),
        stop,
        // UNBITRIUM_V1 D3:Anthropic 工具形 `{name,input_schema}` 归一为 canonical
        // (Chat)形;服务器工具(web_search_20250305 等)原样保留。
        tools: normalize_anthropic_tools(v.get("tools")),
        tool_choice: normalize_anthropic_tool_choice(v.get("tool_choice")),
        metadata: v.get("metadata").cloned().filter(|m| !m.is_null()),
        user: hermes_core_drivers::wire::compat::anthropic_user(v.get("metadata")),
        service_tier: v
            .get("service_tier")
            .and_then(Value::as_str)
            .map(String::from),
        // SELENIUM_V1 D5(V177):Anthropic 方言的推理表达 = `thinking.budget_tokens`
        // (无字符串档位)⇒ 如实存数值串;`thinking` 原样留 extra = V10 不回退。
        reasoning_effort: v
            .get("thinking")
            .and_then(|t| t.get("budget_tokens"))
            .and_then(Value::as_u64)
            .map(|b| b.to_string()),
        reasoning_budget_tokens: v
            .get("thinking")
            .and_then(|t| t.get("budget_tokens"))
            .and_then(Value::as_u64)
            .and_then(|b| u32::try_from(b).ok()),
        extra,
        ..UnifiedRequest::default()
    })
}

/// Anthropic 工具声明 → canonical(Chat)形;服务器工具归一为 `{"type":"web_search"}`。
fn normalize_anthropic_tools(raw: Option<&Value>) -> Option<Vec<Value>> {
    let arr = raw.and_then(Value::as_array)?;
    let out: Vec<Value> = arr
        .iter()
        .filter_map(|t| {
            let ty = t.get("type").and_then(Value::as_str);
            // Anthropic 服务器工具:`web_search_20250305` / `web_search_20250915` 等
            // 日期后缀变体;统一归一为 canonical `web_search`,目标方言各自回写。
            if let Some(ty) = ty {
                if ty == "web_search" || ty.starts_with("web_search_") {
                    let mut tool = t.clone();
                    tool["type"] = json!("web_search");
                    if tool.get("name").and_then(Value::as_str) == Some("web_search") {
                        tool.as_object_mut().unwrap().remove("name");
                    }
                    return Some(tool);
                }
                if ty != "custom" && ty != "function" && t.get("input_schema").is_none() {
                    // 其余服务器工具(web_fetch 等)原样保留,目标方言负责拒绝。
                    return Some(t.clone());
                }
            }
            if t.get("function").is_some() {
                return Some(t.clone());
            }
            let name = t.get("name")?.clone();
            let mut f = json!({
                "name": name,
                "parameters": t.get("input_schema").cloned().unwrap_or(json!({"type":"object"})),
            });
            if let Some(d) = t.get("description") {
                f["description"] = d.clone();
            }
            Some(json!({"type": "function", "function": f}))
        })
        .collect();
    (!out.is_empty()).then_some(out)
}

/// Anthropic `tool_choice` → canonical(Chat)形。
fn normalize_anthropic_tool_choice(raw: Option<&Value>) -> Option<Value> {
    let tc = raw?.clone();
    match &tc {
        Value::String(s) if s == "auto" || s == "none" || s == "required" => Some(tc),
        Value::Object(o) => match o.get("type").and_then(Value::as_str) {
            Some("auto") => Some(json!("auto")),
            Some("any") => Some(json!("required")),
            Some("tool") => Some(json!({
                "type": "function",
                "function": {"name": o.get("name").cloned().unwrap_or(Value::Null)},
            })),
            // 服务器工具选择原样保留。
            _ => Some(tc),
        },
        _ => None,
    }
}

/// canonical chat.completion 信封 → Anthropic Messages 方言响应(出口渲染)。
///
/// T11:Anthropic 无多候选形态;信封 choices>1(n>1 上游应答)⇒ 显式拒绝,
/// 禁只取 choices[0] 静默丢其余候选(请求侧 n>1 已在 build 层拒绝,此处为
/// 防御上游自报多候选的第二道闸)。单 choice 形态逐字不变。
pub fn encode_anthropic_response(envelope: &Value, model: &str) -> Result<Value, DriverError> {
    let choices = envelope.get("choices").and_then(Value::as_array);
    if let Some(c) = choices {
        if c.len() > 1 {
            return Err(DriverError::Unsupported(format!(
                "anthropic-messages cannot represent {} choices; merge or retry with n=1",
                c.len()
            )));
        }
    }
    let choice = choices.and_then(|c| c.first());
    let message = choice
        .and_then(|c| c.get("message"))
        .cloned()
        .unwrap_or_default();
    let mut blocks: Vec<Value> = Vec::new();
    if let Some(text) = message.get("content").and_then(Value::as_str) {
        if !text.is_empty() {
            blocks.push(json!({"type": "text", "text": text}));
        }
    }
    if let Some(reasoning) = message
        .get("reasoning_content")
        .or_else(|| message.get("reasoning"))
        .and_then(Value::as_str)
    {
        if !reasoning.is_empty() {
            blocks.push(json!({"type": "thinking", "thinking": reasoning, "signature": ""}));
        }
    }
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let args = call
                .pointer("/function/arguments")
                .and_then(Value::as_str)
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or_else(|| json!({}));
            blocks.push(json!({
                "type": "tool_use",
                "id": call.get("id").cloned().unwrap_or(Value::Null),
                "name": call.pointer("/function/name").cloned().unwrap_or(Value::Null),
                "input": args,
            }));
        }
    }
    if blocks.is_empty() {
        blocks.push(json!({"type": "text", "text": ""}));
    }
    let stop_reason = match choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(Value::as_str)
    {
        Some("length") => "max_tokens",
        Some("tool_calls") | Some("function_call") => "tool_use",
        _ => "end_turn",
    };
    let usage = envelope.get("usage").cloned().unwrap_or_default();
    let prompt = usage
        .get("prompt_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cached = usage
        .pointer("/prompt_tokens_details/cached_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_write = usage
        .pointer("/prompt_tokens_details/cache_write_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let fresh = prompt.saturating_sub(cached).saturating_sub(cache_write);
    Ok(json!({
        "id": envelope.get("id").cloned().unwrap_or(json!("msg-hermes-core")),
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": blocks,
        "stop_reason": stop_reason,
        "stop_sequence": Value::Null,
        "usage": {
            "input_tokens": fresh,
            "output_tokens": usage.get("completion_tokens").cloned().unwrap_or(json!(0)),
            "cache_read_input_tokens": cached,
            "cache_creation_input_tokens": cache_write,
        },
    }))
}

/// Anthropic 方言错误信封(入口层错误必须以 Anthropic 形态返回)。
pub fn anthropic_error(status: u16, err_type: &str, message: &str) -> Value {
    anthropic_error_with_code(status, err_type, message, None)
}

/// CALIBER_V1 D5:带稳定 code 的方言错误信封(Anthropic 官方信封无 code 字段;
/// 非标扩展 `error.code` 供客户端机器可读判别,官方字段保持不变)。
pub fn anthropic_error_with_code(
    status: u16,
    err_type: &str,
    message: &str,
    code: Option<&str>,
) -> Value {
    let mut err = json!({"type": err_type, "message": message});
    if let Some(c) = code {
        err["code"] = json!(c);
    }
    json!({
        "type": "error",
        "error": err,
        "status": status,
    })
}

/// canonical chunk SSE → Anthropic SSE 有状态翻译器(PLATINUM_V2 D5)。
///
/// 覆盖:文本 / 思考 / 工具调用(参数分片)/ usage 四桶 / stop_reason。
/// 事件序:`message_start` → (`content_block_start/delta/stop`)* → `message_delta`
/// → `message_stop`。块按首次出现顺序分配索引;文本与思考互斥切换;工具块一旦
/// 开始即独占后续 delta。
#[derive(Debug, Default)]
pub struct AnthropicEgressTranslator {
    started: bool,
    finished: bool,
    model: String,
    text: String,
    usage_prompt: u64,
    usage_output: u64,
    usage_cache_read: u64,
    usage_cache_write: u64,
    next_index: usize,
    text_index: Option<usize>,
    thinking_index: Option<usize>,
    tools: std::collections::BTreeMap<usize, ToolBlock>,
    saw_tool: bool,
}

#[derive(Debug, Default)]
struct ToolBlock {
    index: usize,
    started: bool,
    id: String,
    name: String,
    pending_args: String,
}

impl AnthropicEgressTranslator {
    pub fn new(model: &str) -> Self {
        Self {
            model: model.to_string(),
            ..Self::default()
        }
    }

    fn event(name: &str, payload: Value) -> String {
        format!("event: {name}\ndata: {payload}\n\n")
    }

    fn start_block(&mut self, out: &mut Vec<String>, block: Value) -> usize {
        let index = self.next_index;
        self.next_index += 1;
        out.push(Self::event(
            "content_block_start",
            json!({"type": "content_block_start", "index": index, "content_block": block}),
        ));
        index
    }

    fn close_block(&mut self, out: &mut Vec<String>, index: usize) {
        out.push(Self::event(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": index}),
        ));
    }

    fn close_text(&mut self, out: &mut Vec<String>) {
        if let Some(i) = self.text_index.take() {
            self.close_block(out, i);
        }
    }

    fn close_thinking(&mut self, out: &mut Vec<String>) {
        if let Some(i) = self.thinking_index.take() {
            self.close_block(out, i);
        }
    }

    pub fn feed_line(&mut self, line: &str) -> Vec<String> {
        let trimmed = line.trim();
        // WO-149 T1(令①⑥):SSE 注释行(网关 `: ping` 心跳)原样透传(保活,根因 A1a)。
        if trimmed.starts_with(':') {
            return vec![format!("{trimmed}\n\n")];
        }
        let payload = trimmed
            .strip_prefix("data:")
            .map(str::trim)
            .unwrap_or(trimmed);
        if payload == "[DONE]" {
            return self.finish();
        }
        let Ok(v) = serde_json::from_str::<Value>(payload) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if !self.started {
            self.started = true;
            out.push(Self::event(
                "message_start",
                json!({"type": "message_start",
                       "message": {"type": "message", "role": "assistant", "model": self.model,
                                   "content": [], "stop_reason": Value::Null,
                                   "usage": {"input_tokens": 0, "output_tokens": 0}}}),
            ));
        }
        if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
            self.usage_prompt = u
                .get("prompt_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(self.usage_prompt);
            self.usage_output = u
                .get("completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(self.usage_output);
            self.usage_cache_read = u
                .pointer("/prompt_tokens_details/cached_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(self.usage_cache_read);
            self.usage_cache_write = u
                .pointer("/prompt_tokens_details/cache_write_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(self.usage_cache_write);
        }
        let Some(delta) = v
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("delta"))
        else {
            // WO-149 T1(令①⑥):流内错误帧映射为方言 error 事件(终止),禁吞帧。
            if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
                self.finished = true;
                out.push(Self::event("error", json!({"type": "error", "error": err})));
            }
            return out;
        };
        if let Some(reasoning) = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.close_text(&mut out);
            if self.thinking_index.is_none() {
                let i = self.start_block(
                    &mut out,
                    json!({"type": "thinking", "thinking": "", "signature": ""}),
                );
                self.thinking_index = Some(i);
            }
            out.push(Self::event(
                "content_block_delta",
                json!({"type": "content_block_delta", "index": self.thinking_index,
                       "delta": {"type": "thinking_delta", "thinking": reasoning}}),
            ));
        }
        if let Some(text) = delta
            .get("content")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.close_thinking(&mut out);
            if self.text_index.is_none() {
                let i = self.start_block(&mut out, json!({"type": "text", "text": ""}));
                self.text_index = Some(i);
            }
            self.text.push_str(text);
            out.push(Self::event(
                "content_block_delta",
                json!({"type": "content_block_delta", "index": self.text_index,
                       "delta": {"type": "text_delta", "text": text}}),
            ));
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for (pos, call) in calls.iter().enumerate() {
                let chat_index = call
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize)
                    .unwrap_or(pos);
                let id = call
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let name = call
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let args_text = call
                    .pointer("/function/arguments")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("");
                let started = {
                    let entry = self.tools.entry(chat_index).or_default();
                    if let Some(id) = id {
                        entry.id = id.to_string();
                    }
                    if let Some(name) = name {
                        entry.name = name.to_string();
                    }
                    if !args_text.is_empty() {
                        entry.pending_args.push_str(args_text);
                    }
                    entry.started
                };
                if !started
                    && self
                        .tools
                        .get(&chat_index)
                        .is_some_and(|e| !e.name.is_empty())
                {
                    self.close_text(&mut out);
                    self.close_thinking(&mut out);
                    let (id, name, pending) = {
                        let entry = self.tools.get_mut(&chat_index).expect("entry inserted");
                        (
                            entry.id.clone(),
                            entry.name.clone(),
                            std::mem::take(&mut entry.pending_args),
                        )
                    };
                    let index = self.start_block(
                        &mut out,
                        json!({"type": "tool_use", "id": id, "name": name, "input": {}}),
                    );
                    if let Some(entry) = self.tools.get_mut(&chat_index) {
                        entry.index = index;
                        entry.started = true;
                    }
                    self.saw_tool = true;
                    if !pending.is_empty() {
                        out.push(Self::event(
                            "content_block_delta",
                            json!({"type": "content_block_delta", "index": index,
                                   "delta": {"type": "input_json_delta", "partial_json": pending}}),
                        ));
                    }
                } else if started && !args_text.is_empty() {
                    let index = self.tools.get(&chat_index).map(|e| e.index).unwrap_or(0);
                    out.push(Self::event(
                        "content_block_delta",
                        json!({"type": "content_block_delta", "index": index,
                               "delta": {"type": "input_json_delta", "partial_json": args_text}}),
                    ));
                }
            }
        }

        out
    }

    fn finish(&mut self) -> Vec<String> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let mut out = Vec::new();
        self.close_text(&mut out);
        self.close_thinking(&mut out);
        let indices: Vec<usize> = self.tools.values().map(|t| t.index).collect();
        for i in indices {
            self.close_block(&mut out, i);
        }
        let stop_reason = if self.saw_tool {
            "tool_use"
        } else {
            "end_turn"
        };
        out.push(Self::event(
            "message_delta",
            json!({"type": "message_delta",
            "delta": {"stop_reason": stop_reason, "stop_sequence": Value::Null},
            "usage": {
                "input_tokens": self.usage_prompt,
                "output_tokens": self.usage_output,
                "cache_read_input_tokens": self.usage_cache_read,
                "cache_creation_input_tokens": self.usage_cache_write,
            }}),
        ));
        out.push(Self::event("message_stop", json!({"type": "message_stop"})));
        out
    }
}

#[cfg(test)]
mod ingress_tests {
    use super::*;

    #[test]
    fn decode_requires_model_and_max_tokens() {
        assert!(decode_anthropic_request(&json!({"messages": []})).is_err());
        assert!(decode_anthropic_request(&json!({"model": "m", "messages": []})).is_err());
        let req = decode_anthropic_request(
            &json!({"model": "m", "max_tokens": 32, "messages": [{"role": "user", "content": "hi"}]}),
        )
        .unwrap();
        assert_eq!(req.max_tokens, Some(32));
        assert_eq!(req.messages.len(), 1);
    }

    #[test]
    fn decode_system_string_and_blocks() {
        let req = decode_anthropic_request(&json!({
            "model": "m", "max_tokens": 32, "system": "be brief",
            "messages": [{"role": "user", "content": [{"type": "text", "text": "hi"}]}],
            "stop_sequences": ["END"]}))
        .unwrap();
        assert_eq!(
            req.messages[0].role,
            hermes_core_drivers::wire::Role::System
        );
        let blocks = req.messages[1]
            .content
            .as_ref()
            .and_then(Value::as_array)
            .expect("rich content array");
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[0]["text"], "hi");
        assert_eq!(req.stop.unwrap().as_array().map(|a| a.len()), Some(1));
    }

    #[test]
    fn anthropic_ingress_preserves_tools_and_images() {
        let req = decode_anthropic_request(&json!({
            "model": "m", "max_tokens": 32,
            "messages": [
                {"role": "assistant", "content": [
                    {"type": "text", "text": "calling"},
                    {"type": "tool_use", "id": "tu_1", "name": "f", "input": {"a": 1}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "tu_1", "content": "ok"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAA"}}
                ]}
            ]})).unwrap();
        let first = req.messages[0]
            .content
            .as_ref()
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(first[1]["type"], "tool_use");
        let second = req.messages[1]
            .content
            .as_ref()
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(second[0]["type"], "tool_result");
        assert_eq!(second[1]["type"], "image");
    }

    #[test]
    fn encode_anthropic_response_shape() {
        let env = json!({"id": "cmpl-1", "choices": [{"message": {"role": "assistant", "content": "hi"},
                                                       "finish_reason": "stop"}],
                          "usage": {"prompt_tokens": 3, "completion_tokens": 2}});
        let out = encode_anthropic_response(&env, "my-gpt").unwrap();
        assert_eq!(out["type"], "message");
        assert_eq!(out["content"][0]["text"], "hi");
        assert_eq!(out["stop_reason"], "end_turn");
        assert_eq!(out["usage"]["input_tokens"], 3);
    }

    #[test]
    fn egress_translator_full_sequence() {
        let mut t = AnthropicEgressTranslator::new("my-gpt");
        let out = t.feed_line("data: {\"choices\":[{\"delta\":{\"content\":\"he\"}}]}");
        assert!(out.iter().any(|l| l.contains("message_start")));
        assert!(out.iter().any(|l| l.contains("content_block_delta")));
        let done = t.feed_line("data: [DONE]");
        assert!(done.iter().any(|l| l.contains("message_delta")));
        assert!(done.iter().any(|l| l.contains("message_stop")));
    }

    #[test]
    fn encoder_renders_tool_and_thinking_blocks() {
        let env = json!({
            "id": "cmpl-1",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "calling",
                    "reasoning_content": "think",
                    "tool_calls": [{"id": "call_1", "type": "function",
                                    "function": {"name": "f", "arguments": "{\"a\":1}"}}]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 100, "completion_tokens": 20,
                      "prompt_tokens_details": {"cached_tokens": 30, "cache_write_tokens": 10}}
        });
        let out = encode_anthropic_response(&env, "m").unwrap();
        let blocks = out["content"].as_array().unwrap();
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[1]["type"], "thinking");
        assert_eq!(blocks[2]["type"], "tool_use");
        assert_eq!(out["stop_reason"], "tool_use");
        assert_eq!(out["usage"]["input_tokens"], 60);
        assert_eq!(out["usage"]["cache_read_input_tokens"], 30);
        assert_eq!(out["usage"]["cache_creation_input_tokens"], 10);
    }

    #[test]
    fn translator_emits_tool_use_block_and_stop_reason() {
        let mut t = AnthropicEgressTranslator::new("m");
        let mut out = t.feed_line(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"f\",\"arguments\":\"{\\\"a\\\":\"}}]}}]}",
        );
        out.extend(t.feed_line(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"1}\"}}]}}]}",
        ));
        let done = t.feed_line("data: [DONE]");
        let all = format!("{out:?}{done:?}");
        assert!(all.contains("tool_use"), "{all}");
        assert!(all.contains("input_json_delta"), "{all}");
        assert!(done.iter().any(|l| l.contains("tool_use")), "{done:?}");
    }

    /// WO-149 T1:网关心跳注释帧必须透传(吞掉 = 60s 读超时反代切断 → client_disconnected)。
    #[test]
    fn egress_passes_comment_frames_through() {
        let mut t = AnthropicEgressTranslator::new("m");
        assert_eq!(t.feed_line(": ping"), vec![": ping\n\n".to_string()]);
        let out = t.feed_line("data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}");
        assert!(out.iter().any(|l| l.contains("message_start")), "{out:?}");
    }

    /// WO-149 T1(令①⑥):流内错误帧映射方言 error 事件,禁吞帧。
    #[test]
    fn egress_maps_error_frame_to_error_event() {
        let mut t = AnthropicEgressTranslator::new("m");
        let out =
            t.feed_line("data: {\"error\":{\"message\":\"upstream\",\"code\":\"upstream_error\"}}");
        assert!(out.iter().any(|l| l.contains("event: error")), "{out:?}");
        assert!(
            out.iter().any(|l| l.contains("\"type\":\"error\"")),
            "{out:?}"
        );
        assert!(
            t.feed_line("data: [DONE]").is_empty(),
            "错误终止后不得再发收尾帧"
        );
    }
}
