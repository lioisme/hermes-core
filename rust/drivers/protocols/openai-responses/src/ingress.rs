use hermes_core_drivers::wire::UnifiedRequest;
use hermes_core_drivers::DriverError;
use serde_json::{json, Value};

// ─── ingress(RECTIFY_V3 D13):/v1/responses 入口方言 ⇄ canonical ───

/// Responses 入口请求 → canonical UnifiedRequest(方言解码)。
/// 支持子集:input(string | message 数组)、instructions、max_output_tokens、
/// temperature/top_p/tools/tool_choice/stream;其余字段(含未知参数)进 extra
/// 供下游驱动透传决策。
pub fn decode_responses_request(v: &Value) -> Result<UnifiedRequest, DriverError> {
    use hermes_core_drivers::wire::{Message, Role};
    let model = v
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| DriverError::BuildRequest("responses: model is required".into()))?
        .to_string();
    let mut messages: Vec<Message> = Vec::new();
    if let Some(instr) = v.get("instructions").and_then(Value::as_str) {
        messages.push(Message {
            role: Role::System,
            content: Some(Value::String(instr.to_string())),
            ..Message::default()
        });
    }
    match v.get("input") {
        Some(Value::String(text)) => messages.push(Message {
            role: Role::User,
            content: Some(Value::String(text.clone())),
            ..Message::default()
        }),
        Some(Value::Array(items)) => {
            for it in items {
                let ty = it.get("type").and_then(Value::as_str).unwrap_or("message");
                match ty {
                    // PLATINUM_V2 D5:function call / output 提升为 canonical 工具消息,
                    // 不再静默丢弃(旧形态把整个 item 当空 user 文本)。
                    "function_call" => {
                        let call = json!({
                            "id": it.get("call_id").or_else(|| it.get("id")).cloned().unwrap_or(Value::Null),
                            "type": "function",
                            "function": {
                                "name": it.get("name").cloned().unwrap_or(Value::Null),
                                "arguments": it.get("arguments").cloned().unwrap_or_else(|| json!("{}")),
                            }
                        });
                        messages.push(Message {
                            role: Role::Assistant,
                            content: None,
                            tool_calls: Some(Value::Array(vec![call])),
                            ..Message::default()
                        });
                    }
                    "function_call_output" => {
                        let output = it.get("output").cloned().unwrap_or(Value::Null);
                        let content = Some(output);
                        messages.push(Message {
                            role: Role::Tool,
                            tool_call_id: it
                                .get("call_id")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                            content,
                            ..Message::default()
                        });
                    }
                    "reasoning" => {
                        // 保留为 assistant 扩展事实(跨协议携带由 reasoning envelope 负责;
                        // 此处至少不丢历史)。
                        let mut extra = serde_json::Map::new();
                        extra.insert("responses_reasoning".into(), it.clone());
                        messages.push(Message {
                            role: Role::Assistant,
                            content: None,
                            extra: Value::Object(extra),
                            ..Message::default()
                        });
                    }
                    "message" => {
                        let role = it.get("role").and_then(Value::as_str).unwrap_or("user");
                        let r = match role {
                            "system" | "developer" => Role::System,
                            "assistant" => Role::Assistant,
                            _ => Role::User,
                        };
                        let content = match it.get("content") {
                            Some(Value::String(t)) => Some(Value::String(t.clone())),
                            // 富内容原样保留(图片/文件/文本 parts);出口逐块转换。
                            Some(Value::Array(parts)) => Some(Value::Array(parts.clone())),
                            other => other.cloned(),
                        };
                        messages.push(Message {
                            role: r,
                            content,
                            ..Message::default()
                        });
                    }
                    _ => messages.push(Message {
                        role: Role::Assistant,
                        extra: json!({"responses_item": it}),
                        ..Message::default()
                    }),
                }
            }
        }
        _ => {
            return Err(DriverError::BuildRequest(
                "responses: input is required (string or array)".into(),
            ))
        }
    }
    let max_tokens = v
        .get("max_output_tokens")
        .and_then(Value::as_u64)
        .map(|n| n as u32);
    let stream = v.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let mut extra = v.clone();
    if let Some(o) = extra.as_object_mut() {
        for k in [
            "model",
            "input",
            "instructions",
            "max_output_tokens",
            "stream",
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
        max_tokens,
        temperature: v
            .get("temperature")
            .and_then(Value::as_f64)
            .map(|f| f as f32),
        top_p: v.get("top_p").and_then(Value::as_f64).map(|f| f as f32),
        // UNBITRIUM_V1 D3:Responses 扁平工具形 `{type:function,name,parameters}`
        // 归一为 canonical Chat 形 `{type:function,function:{…}}`;服务器工具
        // (web_search / file_search / code_interpreter / image_generation …)
        // 原样保留,由目标方言 builder 映射或显式拒绝。
        tools: normalize_responses_tools(v.get("tools")),
        tool_choice: normalize_responses_tool_choice(v.get("tool_choice")),
        response_format: normalize_responses_text_format(v),
        parallel_tool_calls: v.get("parallel_tool_calls").and_then(Value::as_bool),
        store: v.get("store").and_then(Value::as_bool),
        metadata: v.get("metadata").cloned().filter(|m| !m.is_null()),
        service_tier: v
            .get("service_tier")
            .and_then(Value::as_str)
            .map(String::from),
        user: v.get("user").and_then(Value::as_str).map(String::from),
        verbosity: v.pointer("/text/verbosity").cloned(),
        // SELENIUM_V1 D5(V177):`reasoning.effort` 归一入结构化字段(落账三伴随;
        // extra 内原样保留 = V10 透传不回退)。
        reasoning_effort: v
            .get("reasoning")
            .and_then(|r| r.get("effort"))
            .and_then(Value::as_str)
            .and_then(hermes_core_drivers::wire::normalize_reasoning_effort),
        extra,
        ..UnifiedRequest::default()
    })
}

/// Responses 工具声明 → canonical(Chat)形。
/// - 扁平函数工具 → `{type:"function",function:{name,description,parameters,strict}}`;
/// - 已是 Chat 形 → 原样;
/// - 服务器工具(非 function)→ 原样保留(目标方言负责映射/拒绝,禁静默丢)。
fn normalize_responses_tools(raw: Option<&Value>) -> Option<Vec<Value>> {
    let arr = raw.and_then(Value::as_array)?;
    let mut out: Vec<Value> = Vec::with_capacity(arr.len());
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for t in arr {
        normalize_one_tool(t, &mut out, &mut seen, 0);
    }
    (!out.is_empty()).then_some(out)
}

/// Codex Responses 的 `namespace` 是**容器**（内含可调用的 function 子工具），
/// 不是上游可执行工具。Chat 方言没有命名空间位；扁平化子工具既保住 Codex 的
/// 工具面（subagent/goals/user-input），又避免 `validate_tools` 把 `namespace`
/// 判成无对应 server tool 而 502。深度上限防自引用载荷。
fn normalize_one_tool(
    t: &Value,
    out: &mut Vec<Value>,
    seen: &mut std::collections::HashSet<String>,
    depth: usize,
) {
    if depth > 4 {
        return;
    }
    if t.get("type").and_then(Value::as_str) == Some("namespace") {
        if let Some(children) = t.get("tools").and_then(Value::as_array) {
            for child in children {
                normalize_one_tool(child, out, seen, depth + 1);
            }
        }
        return;
    }
    let ty = t.get("type").and_then(Value::as_str);
    if ty == Some("web_search") {
        // Codex 的 hosted search 带 `external_web_access` 配置;Chat 方言只有
        // 顶层 `web_search_options` 开关。false = 禁用 ⇒ 不声明该工具;
        // true ⇒ 保留裸 `web_search`(Chat 适配器映射为 web_search_options)。
        if t.get("external_web_access").and_then(Value::as_bool) == Some(false) {
            return;
        }
        out.push(json!({"type": "web_search"}));
        return;
    }
    if ty != Some("function") {
        out.push(t.clone());
        return;
    }
    if let Some(f) = t.get("function") {
        return push_fn(out, seen, f.clone());
    }
    let mut f = json!({"name": t.get("name").cloned().unwrap_or(Value::Null)});
    for k in ["description", "parameters", "strict"] {
        if let Some(v) = t.get(k) {
            f[k] = v.clone();
        }
    }
    push_fn(out, seen, f);
}

fn push_fn(out: &mut Vec<Value>, seen: &mut std::collections::HashSet<String>, f: Value) {
    // 同名函数只保留第一份（命名空间展开可能跨容器重名；Chat 要求全局唯一）。
    let name = f
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if !name.is_empty() && !seen.insert(name) {
        return;
    }
    out.push(json!({"type": "function", "function": f}));
}

/// Responses `tool_choice` → canonical(Chat)形。
fn normalize_responses_tool_choice(raw: Option<&Value>) -> Option<Value> {
    let tc = raw?.clone();
    match &tc {
        Value::String(s) if matches!(s.as_str(), "auto" | "none" | "required") => Some(tc),
        Value::Object(o) => {
            let ty = o.get("type").and_then(Value::as_str).unwrap_or("");
            if ty == "function" {
                if o.get("function").is_some() {
                    return Some(tc);
                }
                return Some(json!({
                    "type": "function",
                    "function": {"name": o.get("name").cloned().unwrap_or(Value::Null)},
                }));
            }
            // 服务器工具选择(如 web_search)原样保留,由目标方言决定。
            Some(tc)
        }
        _ => None,
    }
}

/// Responses `text.format` → canonical `response_format`(Chat 形)。
fn normalize_responses_text_format(v: &Value) -> Option<Value> {
    let fmt = v.get("text")?.get("format")?;
    match fmt.get("type").and_then(Value::as_str) {
        Some("json_schema") => Some(json!({
            "type": "json_schema",
            "json_schema": {
                "name": fmt.get("name").cloned().unwrap_or(json!("response")),
                "schema": fmt.get("schema").cloned().unwrap_or(json!({})),
                "strict": fmt.get("strict").cloned().unwrap_or(json!(false)),
            }
        })),
        Some("json_object") => Some(json!({"type": "json_object"})),
        _ => None,
    }
}

/// canonical chat.completion 信封 → Responses 方言响应(出口渲染)。
pub fn encode_responses_response(envelope: &Value, model: &str) -> Value {
    let choice = envelope
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first());
    let message = choice
        .and_then(|c| c.get("message"))
        .cloned()
        .unwrap_or_default();
    let text = message
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let finish = choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(Value::as_str);
    let response_id = envelope
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("resp-hermes-core");
    let mut output: Vec<Value> = Vec::new();
    if let Some(reasoning) = message
        .get("reasoning_content")
        .or_else(|| message.get("reasoning"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        output.push(json!({
            "type": "reasoning",
            "id": format!("rs_{response_id}"),
            "summary": [{"type": "summary_text", "text": reasoning}],
        }));
    }
    if !text.is_empty() || message.get("tool_calls").is_none() {
        output.push(json!({
            "type": "message",
            "id": format!("msg_{response_id}"),
            "role": "assistant",
            "status": "completed",
            "content": [{"type": "output_text", "text": text, "annotations": []}],
        }));
    }
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let call_id = call
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("call_unknown");
            output.push(json!({
                "type": "function_call",
                "id": format!("fc_{call_id}"),
                "call_id": call_id,
                "name": call.pointer("/function/name").cloned().unwrap_or(Value::Null),
                "arguments": call
                    .pointer("/function/arguments")
                    .cloned()
                    .unwrap_or_else(|| json!("{}")),
                "status": "completed",
            }));
        }
    }
    let usage = envelope.get("usage").cloned().unwrap_or_default();
    let incomplete = finish == Some("length");
    json!({
        "id": response_id,
        "object": "response",
        "created_at": envelope.get("created").cloned().unwrap_or(json!(0)),
        "status": if incomplete { "incomplete" } else { "completed" },
        "incomplete_details": if incomplete {
            json!({"reason": "max_output_tokens"})
        } else {
            Value::Null
        },
        "model": model,
        "output": output,
        "usage": {
            "input_tokens": usage.get("prompt_tokens").cloned().unwrap_or(json!(0)),
            "input_tokens_details": {
                "cached_tokens": usage.pointer("/prompt_tokens_details/cached_tokens").cloned().unwrap_or(json!(0)),
                "cache_write_tokens": usage.pointer("/prompt_tokens_details/cache_write_tokens").cloned().unwrap_or(json!(0)),
            },
            "output_tokens": usage.get("completion_tokens").cloned().unwrap_or(json!(0)),
            "output_tokens_details": {
                "reasoning_tokens": usage.pointer("/completion_tokens_details/reasoning_tokens").cloned().unwrap_or(json!(0)),
            },
            "total_tokens": usage.get("total_tokens").cloned().unwrap_or(json!(0)),
        },
    })
}

/// canonical chunk SSE → Responses SSE 有状态翻译器(出口;文本增量子集,
/// 覆盖 SDK 消费面:created / output_text.delta / done / completed)。
/// `feed_line` 逐行喂入 canonical `data: {...}` 行,返回需下发的 SSE 块。
pub struct ResponsesEgressTranslator {
    started: bool,
    model: String,
    sequence: u64,
    /// WO-150 T3(业主令⑤):`response.created/in_progress` 的 `created_at`(unix 秒)。
    created_at: u64,
    /// WO-150 T3:推理 item 的 `output_item.added` 是否已发(首条推理增量前置)。
    reasoning_started: bool,
    text: String,
    reasoning: String,
    usage_prompt: u64,
    usage_output: u64,
    usage_cache_read: u64,
    usage_cache_write: u64,
    usage_reasoning: u64,
    /// Chat tool index → 合并后的 function_call item
    tools: std::collections::BTreeMap<usize, Value>,
    finished: bool,
}

impl ResponsesEgressTranslator {
    /// WO-150 T3:`created_at` 由调用方传入(时间单源 = shared/time;本 crate
    /// 禁自取时钟,DS-01)。
    pub fn new(model: &str, created_at: u64) -> Self {
        Self {
            started: false,
            model: model.to_string(),
            sequence: 0,
            created_at,
            reasoning_started: false,
            text: String::new(),
            reasoning: String::new(),
            usage_prompt: 0,
            usage_output: 0,
            usage_cache_read: 0,
            usage_cache_write: 0,
            usage_reasoning: 0,
            tools: std::collections::BTreeMap::new(),
            finished: false,
        }
    }

    /// WO-150 T3:流是否已给过终止符(completed/failed);网关收尾据此判
    /// 「上游未完成」并如实发 response.failed(禁伪造 completed)。
    pub fn finished(&self) -> bool {
        self.finished
    }

    /// WO-150 T3(业主令⑤⑧):上游流未给终止符即结束 ⇒ 如实发
    /// `response.failed`,**禁伪造 `response.completed`**(A7 代偿件清除)。
    pub fn fail_incomplete(&mut self) -> Vec<String> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        vec![Self::sse(
            "response.failed",
            json!({"type": "response.failed", "sequence_number": self.seq(),
                   "response": {"id": "resp-hermes-core", "object": "response",
                                "created_at": self.created_at, "status": "failed",
                                "model": self.model,
                                "error": {"message": "upstream stream ended without a completion marker",
                                          "type": "server_error",
                                          "code": "upstream_stream_incomplete"}}}),
        )]
    }

    fn seq(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }

    fn sse(event: &str, payload: Value) -> String {
        format!("event: {event}\ndata: {payload}\n\n")
    }

    pub fn feed_line(&mut self, line: &str) -> Vec<String> {
        let trimmed = line.trim();
        // WO-149 T1(令①⑥):SSE 注释行(网关 `: ping` 心跳)原样透传 —— 静默期保活;
        // 吞掉它,60s 读超时反代会切断连接,流被误记 client_disconnected(根因 A1a)。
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
            return vec![];
        };
        let mut out = Vec::new();
        if !self.started {
            self.started = true;
            out.push(Self::sse(
                "response.created",
                json!({"type": "response.created", "sequence_number": self.seq(),
                       "response": {"id": "resp-hermes-core", "object": "response",
                                    "created_at": self.created_at, "status": "in_progress",
                                    "model": self.model, "output": []}}),
            ));
            // WO-150 T3(业主令⑤):补官方事件序列的 `response.in_progress`
            // (created → in_progress → output_item.added);严格解析的客户端
            // (Codex CLI 等)按序列状态机消费,缺帧即断流。
            out.push(Self::sse(
                "response.in_progress",
                json!({"type": "response.in_progress", "sequence_number": self.seq(),
                       "response": {"id": "resp-hermes-core", "object": "response",
                                    "created_at": self.created_at, "status": "in_progress",
                                    "model": self.model, "output": []}}),
            ));
            out.push(Self::sse(
                "response.output_item.added",
                json!({"type": "response.output_item.added", "sequence_number": self.seq(),
                       "output_index": 0,
                       "item": {"type": "message", "id": "msg-hermes-core", "role": "assistant",
                                "status": "in_progress", "content": []}}),
            ));
            out.push(Self::sse(
                "response.content_part.added",
                json!({"type": "response.content_part.added", "sequence_number": self.seq(),
                       "item_id": "msg-hermes-core", "output_index": 0, "content_index": 0,
                       "part": {"type": "output_text", "text": "", "annotations": []}}),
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
            self.usage_reasoning = u
                .pointer("/completion_tokens_details/reasoning_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(self.usage_reasoning);
        }
        let Some(delta) = v
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("delta"))
        else {
            // WO-149 T1(令⑥):流内错误帧映射为方言终止事件 response.failed;
            // 禁止吞帧后由 finish() 伪造 completed(协议保真,清除 A7 代偿件)。
            if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
                self.finished = true;
                out.push(Self::sse(
                    "response.failed",
                    json!({"type": "response.failed", "sequence_number": self.seq(),
                           "response": {"id": "resp-hermes-core", "object": "response",
                                        "status": "failed", "model": self.model,
                                        "error": err}}),
                ));
            }
            return out;
        };
        if let Some(reasoning) = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.reasoning.push_str(reasoning);
            // WO-150 T3(业主令⑤):推理 item 的 added 事件前置 —— 增量引用
            // `rs-hermes-core`/output_index 1,客户端须先见过 item 才不算未知帧。
            if !self.reasoning_started {
                self.reasoning_started = true;
                out.push(Self::sse(
                    "response.output_item.added",
                    json!({"type": "response.output_item.added", "sequence_number": self.seq(),
                           "output_index": 1,
                           "item": {"type": "reasoning", "id": "rs-hermes-core",
                                    "status": "in_progress", "summary": []}}),
                ));
            }
            out.push(Self::sse(
                "response.reasoning_summary_text.delta",
                json!({"type": "response.reasoning_summary_text.delta",
                       "sequence_number": self.seq(), "item_id": "rs-hermes-core",
                       "output_index": 1, "summary_index": 0, "delta": reasoning}),
            ));
        }
        if let Some(delta_text) = delta
            .get("content")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.text.push_str(delta_text);
            out.push(Self::sse(
                "response.output_text.delta",
                json!({"type": "response.output_text.delta", "sequence_number": self.seq(),
                       "item_id": "msg-hermes-core", "output_index": 0, "content_index": 0,
                       "delta": delta_text}),
            ));
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for (pos, call) in calls.iter().enumerate() {
                let idx = call
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize)
                    .unwrap_or(pos);
                let entry = self.tools.entry(idx).or_insert_with(|| {
                    json!({"type": "function_call", "id": format!("fc_{idx}"),
                           "call_id": format!("call_{idx}"), "name": "",
                           "arguments": "", "status": "completed"})
                });
                if let Some(id) = call
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    entry["call_id"] = json!(id);
                }
                if let Some(name) = call
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    entry["name"] = json!(name);
                }
                if let Some(args) = call.pointer("/function/arguments").and_then(Value::as_str) {
                    let current = entry["arguments"].as_str().unwrap_or("").to_string();
                    entry["arguments"] = json!(format!("{current}{args}"));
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
        // WO-150 T3(业主令⑤):推理 item 收尾事件(有推理才发;与增量同 item_id)。
        if !self.reasoning.is_empty() {
            out.push(Self::sse(
                "response.reasoning_summary_text.done",
                json!({"type": "response.reasoning_summary_text.done",
                       "sequence_number": self.seq(), "item_id": "rs-hermes-core",
                       "output_index": 1, "summary_index": 0, "text": self.reasoning}),
            ));
            out.push(Self::sse(
                "response.output_item.done",
                json!({"type": "response.output_item.done", "sequence_number": self.seq(),
                       "output_index": 1,
                       "item": {"type": "reasoning", "id": "rs-hermes-core",
                                "status": "completed",
                                "summary": [{"type": "summary_text", "text": self.reasoning}]}}),
            ));
        }
        out.push(Self::sse(
            "response.output_text.done",
            json!({"type": "response.output_text.done", "sequence_number": self.seq(),
                   "item_id": "msg-hermes-core", "output_index": 0, "content_index": 0,
                   "text": self.text}),
        ));
        // WO-150 T3(业主令⑤):message item 的 content_part.done + output_item.done
        // (官方序列缺这两帧,严格客户端在 completed 前等不到 item 收尾即断流)。
        out.push(Self::sse(
            "response.content_part.done",
            json!({"type": "response.content_part.done", "sequence_number": self.seq(),
                   "item_id": "msg-hermes-core", "output_index": 0, "content_index": 0,
                   "part": {"type": "output_text", "text": self.text, "annotations": []}}),
        ));
        let mut output: Vec<Value> = Vec::new();
        if !self.reasoning.is_empty() {
            output.push(json!({
                "type": "reasoning", "id": "rs-hermes-core",
                "summary": [{"type": "summary_text", "text": self.reasoning}],
            }));
        }
        if !self.text.is_empty() || self.tools.is_empty() {
            output.push(json!({
                "type": "message", "id": "msg-hermes-core", "role": "assistant",
                "status": "completed",
                "content": [{"type": "output_text", "text": self.text, "annotations": []}],
            }));
        }
        out.push(Self::sse(
            "response.output_item.done",
            json!({"type": "response.output_item.done", "sequence_number": self.seq(),
                   "output_index": 0,
                   "item": {"type": "message", "id": "msg-hermes-core", "role": "assistant",
                            "status": "completed",
                            "content": [{"type": "output_text", "text": self.text,
                                         "annotations": []}]}}),
        ));
        let tool_items: Vec<Value> = self.tools.values().cloned().collect();
        for (offset, item) in tool_items.iter().enumerate() {
            let output_index = output.len() + 1;
            out.push(Self::sse(
                "response.output_item.added",
                json!({"type": "response.output_item.added", "sequence_number": self.seq(),
                       "output_index": output_index, "item": item}),
            ));
            out.push(Self::sse(
                "response.function_call_arguments.done",
                json!({"type": "response.function_call_arguments.done",
                       "sequence_number": self.seq(), "item_id": item.get("id"),
                       "output_index": output_index,
                       "arguments": item.get("arguments")}),
            ));
            out.push(Self::sse(
                "response.output_item.done",
                json!({"type": "response.output_item.done", "sequence_number": self.seq(),
                       "output_index": output_index, "item": item}),
            ));
            let _ = offset;
            output.push(item.clone());
        }
        out.push(Self::sse(
            "response.completed",
            json!({"type": "response.completed", "sequence_number": self.seq(),
            "response": {"id": "resp-hermes-core", "object": "response",
                         "created_at": self.created_at,
                         "status": "completed", "model": self.model,
                         "output": output,
                         "usage": {
                             "input_tokens": self.usage_prompt,
                             "input_tokens_details": {
                                 "cached_tokens": self.usage_cache_read,
                                 "cache_write_tokens": self.usage_cache_write,
                             },
                             "output_tokens": self.usage_output,
                             "output_tokens_details": {
                                 "reasoning_tokens": self.usage_reasoning,
                             },
                             "total_tokens": self.usage_prompt + self.usage_output,
                         }}}),
        ));
        out
    }
}

#[cfg(test)]
mod ingress_tests {
    use super::*;

    #[test]
    fn decode_responses_request_minimal() {
        let v = json!({"model": "my-gpt", "input": "hi", "stream": true});
        let req = decode_responses_request(&v).unwrap();
        assert_eq!(req.model, "my-gpt");
        assert!(req.stream);
        assert_eq!(req.messages.len(), 1);
    }

    #[test]
    fn decode_responses_flattens_namespace_tools() {
        let v = json!({
            "model": "m",
            "input": "hi",
            "tools": [
                {"type": "function", "name": "exec_command", "parameters": {"type": "object"}},
                {"type": "namespace", "name": "goals", "tools": [
                    {"type": "function", "name": "create_goal", "description": "g",
                     "parameters": {"type": "object"}},
                    {"type": "namespace", "name": "nested", "tools": [
                        {"type": "function", "name": "nested_fn", "parameters": {"type": "object"}}
                    ]}
                ]},
                {"type": "web_search"},
                {"type": "web_search", "external_web_access": false}
            ]
        });
        let req = decode_responses_request(&v).unwrap();
        let tools = req.tools.as_ref().expect("tools");
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str))
            .collect();
        assert_eq!(names, vec!["exec_command", "create_goal", "nested_fn"]);
        assert_eq!(
            tools.iter().filter(|t| t["type"] == "web_search").count(),
            1,
            "disabled hosted search must be dropped, enabled one kept"
        );
        hermes_core_drivers::wire::compat::validate_tools(
            &req,
            hermes_core_drivers::Protocol::OpenAiCompletions,
        )
        .expect("namespace flatten must pass chat validation");
    }

    #[test]
    fn decode_responses_request_instructions_and_items() {
        let v = json!({"model": "m", "instructions": "be brief",
            "input": [{"role": "user", "content": [{"type": "input_text", "text": "hi"}]}],
            "max_output_tokens": 64});
        let req = decode_responses_request(&v).unwrap();
        assert_eq!(req.messages.len(), 2);
        assert_eq!(req.max_tokens, Some(64));
        let blocks = req.messages[1]
            .content
            .as_ref()
            .and_then(Value::as_array)
            .unwrap();
        assert_eq!(blocks[0]["type"], "input_text");
        assert_eq!(blocks[0]["text"], "hi");
    }

    #[test]
    fn encode_responses_response_shape() {
        let env = json!({"id": "cmpl-1", "created": 1,
                          "choices": [{"message": {"role": "assistant", "content": "hello"}}],
                          "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}});
        let out = encode_responses_response(&env, "my-gpt");
        assert_eq!(out["object"], "response");
        assert_eq!(out["output"][0]["content"][0]["text"], "hello");
        assert_eq!(out["usage"]["input_tokens"], 3);
    }

    #[test]
    fn egress_translator_produces_created_delta_completed() {
        let mut t = ResponsesEgressTranslator::new("my-gpt", 1_700_000_000);
        assert!(t.feed_line("data: {broken").is_empty());
        let out = t.feed_line("data: {\"choices\":[{\"delta\":{\"content\":\"he\"}}]}");
        assert!(out.iter().any(|l| l.contains("response.created")));
        assert!(out.iter().any(|l| l.contains("output_text.delta")));
        let done = t.feed_line("data: [DONE]");
        assert!(done.iter().any(|l| l.contains("response.completed")));
    }

    /// WO-149 T1:网关心跳注释帧必须透传(吞掉 = 60s 读超时反代切断 → client_disconnected)。
    #[test]
    fn egress_translator_passes_comment_frames_through() {
        let mut t = ResponsesEgressTranslator::new("my-gpt", 1_700_000_000);
        assert_eq!(t.feed_line(": ping"), vec![": ping\n\n".to_string()]);
        let out = t.feed_line("data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}");
        assert!(out.iter().any(|l| l.contains("response.created")));
    }

    /// WO-149 T1(令⑥):流内错误帧映射 response.failed,禁吞后伪造 completed。
    #[test]
    fn egress_translator_maps_error_frame_to_response_failed() {
        let mut t = ResponsesEgressTranslator::new("my-gpt", 1_700_000_000);
        let out = t.feed_line(
            "data: {\"error\":{\"message\":\"The upstream service returned an error.\",\"code\":\"upstream_error\"}}",
        );
        assert!(out.iter().any(|l| l.contains("response.failed")), "{out:?}");
        assert!(
            !out.iter().any(|l| l.contains("response.completed")),
            "{out:?}"
        );
        assert!(
            t.feed_line("data: [DONE]").is_empty(),
            "错误终止后不得再发 completed"
        );
    }

    #[test]
    fn encoder_renders_function_call_and_reasoning() {
        let env = json!({
            "id": "cmpl-1",
            "choices": [{
                "message": {
                    "role": "assistant", "content": "calling",
                    "reasoning_content": "think",
                    "tool_calls": [{"id": "call_1", "type": "function",
                                    "function": {"name": "f", "arguments": "{\"a\":1}"}}]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
        });
        let out = encode_responses_response(&env, "m");
        let output = out["output"].as_array().unwrap();
        assert!(output.iter().any(|i| i["type"] == "reasoning"));
        assert!(output.iter().any(|i| i["type"] == "message"));
        let call = output
            .iter()
            .find(|i| i["type"] == "function_call")
            .unwrap();
        assert_eq!(call["call_id"], "call_1");
        assert_eq!(call["name"], "f");
    }

    #[test]
    fn translator_emits_function_call_item_at_finish() {
        let mut t = ResponsesEgressTranslator::new("m", 1_700_000_000);
        let _ = t.feed_line(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"f\",\"arguments\":\"{\\\"a\\\":1}\"}}]}}]}",
        );
        let done = t.feed_line("data: [DONE]");
        let all = done.join("");
        assert!(all.contains("function_call"), "{all}");
        assert!(all.contains("response.completed"), "{all}");
    }

    /// WO-150 T3(业主令⑤):OpenAI Responses 官方事件序列一致性夹具 ——
    /// created → in_progress → item.added(带 id)→ content_part.added →
    /// (reasoning item.added)→ delta 族 → 收尾 done 族 → completed;
    /// 全程**无 `[DONE]` 哨兵**,sequence_number 单调递增。
    #[test]
    fn translator_event_sequence_matches_openai_responses_spec() {
        let mut t = ResponsesEgressTranslator::new("my-gpt", 1_700_000_000);
        let mut frames: Vec<String> = Vec::new();
        for line in [
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think\"}}]}",
            "data: {\"choices\":[{\"delta\":{\"content\":\"hel\"}}]}",
            "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}",
            "data: {\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}",
            "data: [DONE]",
        ] {
            frames.extend(t.feed_line(line));
        }
        assert!(t.finished(), "终止符后 finished 位必须置位");
        let all = frames.join("");
        assert!(!all.contains("[DONE]"), "Responses 方言禁 [DONE]: {all}");
        let events: Vec<&str> = frames
            .iter()
            .filter_map(|f| f.strip_prefix("event: ")?.lines().next())
            .collect();
        let expect = [
            "response.created",
            "response.in_progress",
            "response.output_item.added",
            "response.content_part.added",
            "response.output_item.added",
            "response.reasoning_summary_text.delta",
            "response.output_text.delta",
            "response.output_text.delta",
            "response.reasoning_summary_text.done",
            "response.output_item.done",
            "response.output_text.done",
            "response.content_part.done",
            "response.output_item.done",
            "response.completed",
        ];
        assert_eq!(
            events, expect,
            "事件序列须逐帧等于官方规范;\n实得 = {frames:?}"
        );
        // 首 item.added 的 message item 必须带 id(delta 引用的 item_id 与之同源)
        assert!(
            frames[2].contains("\"id\":\"msg-hermes-core\""),
            "{}",
            frames[2]
        );
        // sequence_number 全程单调递增
        let mut last = 0u64;
        for f in &frames {
            let seq: u64 = f
                .lines()
                .find_map(|l| l.strip_prefix("data: "))
                .and_then(|d| serde_json::from_str::<Value>(d).ok())
                .and_then(|v| v.get("sequence_number").and_then(Value::as_u64))
                .unwrap_or(0);
            assert!(seq > last, "sequence_number 须递增: {f}");
            last = seq;
        }
        // completed 帧带 created_at + output(reasoning + message)+ usage
        let completed = frames.last().unwrap();
        assert!(completed.contains("\"created_at\""), "{completed}");
        assert!(completed.contains("\"reasoning\""), "{completed}");
        assert!(completed.contains("\"total_tokens\":5"), "{completed}");
    }

    /// WO-150 T3(业主令⑤⑧):上游未给终止符即断流 ⇒ `fail_incomplete` 如实发
    /// `response.failed`,禁伪造 completed。
    #[test]
    fn translator_fail_incomplete_emits_failed_not_completed() {
        let mut t = ResponsesEgressTranslator::new("m", 1_700_000_000);
        assert!(!t.finished());
        let _ = t.feed_line("data: {\"choices\":[{\"delta\":{\"content\":\"par\"}}]}");
        let out = t.fail_incomplete();
        assert!(t.finished());
        let all = out.join("");
        assert!(all.contains("event: response.failed"), "{all}");
        assert!(all.contains("upstream_stream_incomplete"), "{all}");
        assert!(!all.contains("response.completed"), "{all}");
        // 幂等:已收尾再取 = 空
        assert!(t.fail_incomplete().is_empty());
    }
}
