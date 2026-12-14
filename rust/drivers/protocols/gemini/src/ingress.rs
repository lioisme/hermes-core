//! Gemini ⇄ canonical 双向翻译(SELENIUM_V1 D8)。纯函数 + 一个有状态流翻译器,
//! 与 `openai-responses::ingress` / `anthropic-messages::ingress` 同族同形。

use hermes_core_drivers::wire::{Message, Role, UnifiedRequest, UnifiedResponse};
use hermes_core_drivers::DriverError;
use serde_json::{json, Value};

/// 已被本翻译器消费、不再进 `extra` 顶层键的 Gemini 请求字段。
const CONSUMED_REQUEST_KEYS: [&str; 6] = [
    "model",
    "contents",
    "systemInstruction",
    "generationConfig",
    "tools",
    "toolConfig",
];

/// Gemini parts → 文本拼接(非文本部件忽略文本位,但由调用侧保留原 parts)。
fn parts_text(parts: Option<&Value>) -> String {
    parts
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default()
}

/// parts → Gemini 规范的 OpenAI 形态消息角色(`model` = 助手位)。
fn role_of(gemini_role: &str) -> Role {
    match gemini_role {
        "model" => Role::Assistant,
        "system" | "developer" => Role::System,
        "tool" => Role::Tool,
        _ => Role::User,
    }
}

/// `functionResponse` 部件 → canonical tool 消息(OpenAI 形态 tool_call_id/name)。
fn tool_message_from_response(part: &Value) -> Option<Message> {
    let fr = part.get("functionResponse")?;
    Some(Message {
        role: Role::Tool,
        // canonical 的工具回执位 = 文本(与 chat/messages 腿同源);Gemini 的
        // `response` 是对象,逐字过去会让 openai 系上游收到「对象当字符串」。
        content: fr
            .get("response")
            .map(|r| Value::String(canonical_arguments(Some(r)))),
        name: fr.get("name").and_then(Value::as_str).map(String::from),
        tool_call_id: fr
            .get("id")
            .and_then(Value::as_str)
            .or(fr.get("name").and_then(Value::as_str))
            .map(String::from),
        ..Message::default()
    })
}

/// 入口方言解码:Gemini `generateContent` 请求体 → canonical `UnifiedRequest`。
///
/// `model` 由调用点从**路径**取(Gemini 的模型标识在 URL 里,不在 body),
/// `stream` = 该腿的形态(`:streamGenerateContent` + `?alt=sse`)。
pub fn decode_gemini_request(
    v: &Value,
    model: &str,
    stream: bool,
) -> Result<UnifiedRequest, DriverError> {
    if model.trim().is_empty() {
        return Err(DriverError::BuildRequest(
            "gemini: model is required in the request path".into(),
        ));
    }
    let mut messages: Vec<Message> = Vec::new();
    // systemInstruction: 官方形状是 {role?, parts:[{text}]};亦容忍裸字符串。
    match v.get("systemInstruction") {
        Some(Value::String(text)) if !text.is_empty() => messages.push(Message {
            role: Role::System,
            content: Some(Value::String(text.clone())),
            ..Message::default()
        }),
        Some(si) => {
            let parts = si.get("parts").and_then(Value::as_array).ok_or_else(|| {
                DriverError::BuildRequest("gemini: systemInstruction.parts must be an array".into())
            })?;
            let content: Vec<Value> = parts
                .iter()
                .map(|p| {
                    if p.as_object().is_some_and(|o| o.len() == 1)
                        && p.get("text").is_some_and(Value::is_string)
                    {
                        json!({"type":"text", "text":p["text"]})
                    } else {
                        json!({"type":"gemini_part", "part":p})
                    }
                })
                .collect();
            messages.push(Message {
                role: Role::System,
                content: Some(Value::Array(content)),
                ..Message::default()
            });
        }
        None => {}
    }
    let contents = v
        .get("contents")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| {
            DriverError::BuildRequest("gemini: contents is required (non-empty array)".into())
        })?;
    for c in contents {
        let role = role_of(c.get("role").and_then(Value::as_str).unwrap_or("user"));
        let parts = c
            .get("parts")
            .and_then(Value::as_array)
            .ok_or_else(|| DriverError::BuildRequest("gemini: parts must be an array".into()))?;
        let mut content = Vec::new();
        let mut calls = Vec::new();
        for p in parts {
            if p.get("functionResponse").is_some()
                && p.as_object()
                    .is_some_and(|o| o.keys().any(|k| k != "functionResponse"))
            {
                content.push(json!({"type":"gemini_part", "part":p}));
            } else if let Some(message) = tool_message_from_response(p) {
                messages.push(message);
            } else if let Some(fc) = p.get("functionCall") {
                if p.as_object()
                    .is_some_and(|o| o.keys().any(|k| k != "functionCall"))
                {
                    content.push(json!({"type":"gemini_part", "part":p}));
                    continue;
                }
                calls.push(json!({
                    "id": fc.get("id").and_then(Value::as_str).unwrap_or(&format!("call_{}", calls.len())),
                    "type": "function", "function": {
                        "name": fc.get("name").and_then(Value::as_str).unwrap_or(""),
                        "arguments": canonical_arguments(fc.get("args")),
                    }
                }));
            } else if p
                .get("inlineData")
                .or_else(|| p.get("inline_data"))
                .is_some()
                && p.as_object().is_some_and(|o| {
                    o.keys()
                        .any(|k| !matches!(k.as_str(), "inlineData" | "inline_data"))
                })
            {
                content.push(json!({"type":"gemini_part", "part":p}));
            } else if let Some(data) = p.get("inlineData").or_else(|| p.get("inline_data")) {
                let mime = data
                    .get("mimeType")
                    .or_else(|| data.get("mime_type"))
                    .and_then(Value::as_str)
                    .unwrap_or("application/octet-stream");
                let data = data.get("data").and_then(Value::as_str).unwrap_or("");
                if mime.starts_with("video/") {
                    content.push(json!({"type":"video_url", "video_url":{"url":format!("data:{mime};base64,{data}")}}));
                } else if mime.starts_with("image/") {
                    content.push(json!({"type":"image_url", "image_url":{"url":format!("data:{mime};base64,{data}")}}));
                } else if mime.starts_with("audio/") {
                    // UNQUADSEPTIUM_V1 B-T3:音频 → canonical input_audio(往返可逆)。
                    let format = match mime.strip_prefix("audio/").unwrap_or("wav") {
                        "mpeg" => "mp3",
                        other => other,
                    };
                    content.push(
                        json!({"type":"input_audio", "input_audio":{"data":data, "format":format}}),
                    );
                } else {
                    content.push(json!({"type":"gemini_part", "part":p}));
                }
            } else if let Some(text) = p.get("text").and_then(Value::as_str) {
                if p.as_object().is_some_and(|o| o.keys().any(|k| k != "text")) {
                    content.push(json!({"type":"gemini_part", "part":p}));
                } else {
                    content.push(json!({"type":"text", "text":text}));
                }
            } else {
                // Retain unknown native parts until the target builder can reject honestly.
                content.push(json!({"type":"gemini_part", "part":p}));
            }
        }
        if !content.is_empty() || !calls.is_empty() {
            messages.push(Message {
                role,
                content: if content.len() == 1
                    && content[0].get("type").and_then(Value::as_str) == Some("text")
                {
                    Some(content[0]["text"].clone())
                } else {
                    (!content.is_empty()).then_some(Value::Array(content))
                },
                tool_calls: (!calls.is_empty()).then_some(Value::Array(calls)),
                ..Message::default()
            });
        }
    }

    let gc = v.get("generationConfig");
    let thinking = gc.and_then(|g| g.get("thinkingConfig"));
    let req = UnifiedRequest {
            thinking_param: Default::default(),
        echo_model: None,
        model: model.to_string(),
        messages,
        stream,
        max_tokens: gc
            .and_then(|g| g.get("maxOutputTokens"))
            .or_else(|| gc.and_then(|g| g.get("max_output_tokens")))
            .and_then(Value::as_u64)
            .map(|n| n as u32),
        temperature: gc.and_then(|g| g.get("temperature")).and_then(Value::as_f64).map(|f| f as f32),
        top_p: gc.and_then(|g| g.get("topP")).and_then(Value::as_f64).map(|f| f as f32),
        top_k: gc
            .and_then(|g| g.get("topK"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok()),
        n: gc
            .and_then(|g| g.get("candidateCount"))
            .and_then(Value::as_u64)
            .map(|n| n as u32),
        seed: gc
            .and_then(|g| g.get("seed"))
            .and_then(Value::as_i64),
        presence_penalty: gc
            .and_then(|g| g.get("presencePenalty"))
            .and_then(Value::as_f64)
            .map(|f| f as f32),
        frequency_penalty: gc
            .and_then(|g| g.get("frequencyPenalty"))
            .and_then(Value::as_f64)
            .map(|f| f as f32),
        // Gemini 的结构化输出 = responseMimeType + responseSchema;归一为
        // canonical `response_format`(Chat 形),供异协议 egress 映射。
        response_format: gemini_response_format(gc),
        stop: gc
            .and_then(|g| g.get("stopSequences"))
            .cloned()
            .or_else(|| gc.and_then(|g| g.get("stop_sequences")).cloned()),
        tools: v.get("tools").and_then(|t| {
            // Gemini: tools = [{functionDeclarations: [...]} | {googleSearch:{}}]
            // canonical(OpenAI 形态): function → {type:function,function:{...}};
            // 服务器工具 → {type:"google_search"}(保持可逆,egress 映射回原形)。
            let mut out: Vec<Value> = Vec::new();
            for g in t.as_array()? {
                if let Some(object) = g.as_object() {
                    for (key, value) in object {
                        if !matches!(key.as_str(), "googleSearch" | "google_search" | "functionDeclarations" | "function_declarations") {
                            out.push(json!({"type": key, "configuration": value}));
                        }
                    }
                }
                if g.get("googleSearch").is_some() || g.get("google_search").is_some() {
                    let config = g.get("googleSearch").or_else(|| g.get("google_search")).unwrap();
                    let mut tool = json!({"type": "google_search"});
                    if config.as_object().is_none_or(|o| !o.is_empty()) { tool["configuration"] = config.clone(); }
                    out.push(tool);
                }
                for d in g
                    .get("functionDeclarations")
                    .or_else(|| g.get("function_declarations"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    out.push(json!({"type": "function", "function": {
                        "name": d.get("name").and_then(Value::as_str).unwrap_or(""),
                        "description": d.get("description").cloned().unwrap_or(Value::Null),
                        "parameters": d.get("parameters").cloned().unwrap_or(json!({"type":"object"})),
                    }}));
                }
            }
            (!out.is_empty()).then_some(out)
        }),
        tool_choice: v.get("toolConfig").and_then(|tc| {
            let mode = tc
                .get("functionCallingConfig")
                .or_else(|| tc.get("function_calling_config"))
                .and_then(|f| f.get("mode"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match mode {
                "AUTO" | "" => None,
                "NONE" => Some(json!("none")),
                "ANY" => Some(json!("required")),
                other => Some(json!(other)),
            }
        }),
        // 推理强度:Gemini 用 thinkingBudget 数值(与 Anthropic budget_tokens 同档口径,D5)
        reasoning_effort: thinking
            .and_then(|t| t.get("thinkingBudget"))
            .or_else(|| thinking.and_then(|t| t.get("thinking_budget")))
            .and_then(Value::as_i64)
            .filter(|b| *b > 0)
            .map(|b| b.to_string()),
        reasoning_budget_tokens: thinking
            .and_then(|t| t.get("thinkingBudget"))
            .or_else(|| thinking.and_then(|t| t.get("thinking_budget")))
            .and_then(Value::as_i64)
            .filter(|b| *b > 0)
            .and_then(|b| u32::try_from(b).ok()),
        extra: {
            let mut e = v.clone();
            if let Some(o) = e.as_object_mut() {
                for k in CONSUMED_REQUEST_KEYS {
                    o.remove(k);
                }
            }
            e
        },
        ..UnifiedRequest::default()
    };
    Ok(req)
}

/// Gemini 结构化输出 → canonical `response_format`(Chat 形)。
///
/// `application/json` 无 schema = `json_object`;带 `responseSchema` = `json_schema`
/// (name 由网关固定为 `response`;strict = true,与 Gemini 的 schema 强约束同义)。
fn gemini_response_format(gc: Option<&Value>) -> Option<Value> {
    let gc = gc?;
    match gc.get("responseMimeType").and_then(Value::as_str)? {
        "application/json" => match gc.get("responseSchema").cloned() {
            Some(schema) => Some(json!({
                "type": "json_schema",
                "json_schema": {"name": "response", "schema": schema, "strict": true},
            })),
            None => Some(json!({"type": "json_object"})),
        },
        _ => None,
    }
}

/// canonical finish_reason → Gemini `finishReason`(未知值原样透传,不伪造枚举)。
pub fn gemini_finish_reason(finish: Option<&str>) -> Option<&'static str> {
    Some(match finish {
        Some("stop") => "STOP",
        Some("length") => "MAX_TOKENS",
        Some("tool_calls") => "STOP",
        Some("content_filter") => "SAFETY",
        _ => return None,
    })
}

/// canonical `chat.completion` 信封 → Gemini `GenerateContentResponse`(入口面出口)。
///
/// `model` = **客户端请求名**回显(V117/V180:上游自报名永不出网关,只存归因面),
/// 落进 Gemini 的 `modelVersion` 位。
pub fn encode_gemini_response(envelope: &Value, model: &str) -> Value {
    let choice = envelope
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first());
    let message = choice
        .and_then(|c| c.get("message"))
        .cloned()
        .unwrap_or(Value::Null);
    let mut parts: Vec<Value> = Vec::new();
    let text = message
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if !text.is_empty() {
        parts.push(json!({"text": text}));
    }
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for c in calls {
            let f = c.get("function").cloned().unwrap_or(Value::Null);
            parts.push(json!({"functionCall": {
                "name": f.get("name").and_then(Value::as_str).unwrap_or(""),
                "args": gemini_args(f.get("arguments")),
            }}));
        }
    }
    let usage = envelope.get("usage").cloned().unwrap_or(Value::Null);
    let prompt = usage
        .get("prompt_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let completion = usage
        .get("completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    json!({
        "candidates": [{
            "content": {"role": "model", "parts": parts},
            "index": 0,
            "finishReason": gemini_finish_reason(
                choice.and_then(|c| c.get("finish_reason")).and_then(Value::as_str),
            ),
        }],
        "usageMetadata": {
            "promptTokenCount": prompt,
            "candidatesTokenCount": completion,
            "totalTokenCount": prompt + completion,
            "cachedContentTokenCount": usage
                .get("prompt_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
        },
        "modelVersion": model,
    })
}

/// canonical 图片部件 → Gemini inlineData(PLATINUM_V2 D5;data URL 或裸 base64)。
fn gemini_part_from_media(p: &Value) -> Option<Value> {
    let (mime, data) = if let Some(source) = p.get("source") {
        let mime = source
            .get("media_type")
            .and_then(Value::as_str)
            .unwrap_or("image/png")
            .to_string();
        match source.get("type").and_then(Value::as_str) {
            Some("base64") | None => (
                mime,
                source.get("data").and_then(Value::as_str)?.to_string(),
            ),
            Some("url") => {
                let url = source.get("url").and_then(Value::as_str)?;
                let rest = url.strip_prefix("data:")?;
                let (m, d) = rest.split_once(";base64,")?;
                (m.to_string(), d.to_string())
            }
            _ => return None,
        }
    } else {
        let url = p
            .pointer("/image_url/url")
            // MENDELEVIUM_V1 D8(MD-G3):视频部件同径(data URL 带 video/* MIME)
            .or_else(|| p.pointer("/video_url/url"))
            .or_else(|| p.get("image_url"))
            .or_else(|| p.get("video_url"))
            .or_else(|| p.get("url"))
            .and_then(Value::as_str)?;
        let rest = url.strip_prefix("data:")?;
        let (m, d) = rest.split_once(";base64,")?;
        (m.to_string(), d.to_string())
    };
    Some(json!({"inlineData": {"mimeType": mime, "data": data}}))
}

/// UNQUADSEPTIUM_V1 B-T3:canonical file/document 部件 → Gemini inlineData/fileData。
/// base64 数据 → inlineData;Anthropic url source → fileData(URI 直传)。
fn gemini_part_from_file(p: &Value) -> Option<Value> {
    if let Some(source) = p.get("source") {
        if source.get("type").and_then(Value::as_str) == Some("url") {
            let url = source.get("url").and_then(Value::as_str)?;
            return Some(json!({"fileData": {"mimeType": "application/pdf", "fileUri": url}}));
        }
        let mime = source
            .get("media_type")
            .and_then(Value::as_str)
            .unwrap_or("application/pdf");
        let data = source.get("data").and_then(Value::as_str)?;
        return Some(json!({"inlineData": {"mimeType": mime, "data": data}}));
    }
    let fdata = p
        .pointer("/file/file_data")
        .or_else(|| p.get("file_data"))
        .and_then(Value::as_str)?;
    let (mime, data) = match fdata.split_once(";base64,") {
        Some((m, d)) => (m.trim_start_matches("data:").to_string(), d.to_string()),
        None => ("application/pdf".to_string(), fdata.to_string()),
    };
    Some(json!({"inlineData": {"mimeType": mime, "data": data}}))
}

/// UNQUADSEPTIUM_V1 B-T3:OpenAI `input_audio` → Gemini inlineData(audio/*)。
fn gemini_part_from_audio(p: &Value) -> Option<Value> {
    let a = p.get("input_audio").or_else(|| p.get("audio"))?;
    let data = a.get("data").and_then(Value::as_str)?;
    let format = a.get("format").and_then(Value::as_str).unwrap_or("wav");
    let mime = if format == "mp3" {
        "audio/mpeg".to_string()
    } else {
        format!("audio/{format}")
    };
    Some(json!({"inlineData": {"mimeType": mime, "data": data}}))
}

/// canonical 请求 → Gemini 请求体(出口面:上游原生讲 Gemini 时使用)。
///
/// UNBITRIUM_V1 D2(业主令②③):`raw_body` 在场 = 同方言原生直传 ——
/// `safetySettings` / `cachedContent` / `generationConfig` 私有键 /
/// `serviceTier` 等逐字节保真;模型标识在 URL 路径,body 零改写。
/// 跨协议调用点已由 invoker 清空本字段。
pub fn build_gemini_body(req: &UnifiedRequest) -> Result<Value, DriverError> {
    if let Some(raw @ Value::Object(_)) = req.raw_body.clone() {
        return Ok(raw);
    }
    hermes_core_drivers::wire::compat::validate_content(
        req,
        hermes_core_drivers::Protocol::Gemini,
    )?;
    hermes_core_drivers::wire::compat::validate_tools(req, hermes_core_drivers::Protocol::Gemini)?;
    let mut system_parts: Vec<Value> = Vec::new();
    let mut contents: Vec<Value> = Vec::new();
    for m in &req.messages {
        match m.role {
            Role::System | Role::Developer => match m.content.as_ref() {
                Some(Value::String(t)) => system_parts.push(json!({"text": t})),
                Some(Value::Array(parts)) => {
                    for part in parts {
                        system_parts.push(
                            if part.get("type").and_then(Value::as_str) == Some("gemini_part") {
                                part["part"].clone()
                            } else {
                                json!({"text": part["text"]})
                            },
                        );
                    }
                }
                _ => {}
            },
            Role::Tool => {
                contents.push(json!({"role": "user", "parts": [{
                    "functionResponse": {
                        "name": m.name.clone().unwrap_or_default(),
                        // canonical 回执是文本 ⇒ Gemini 要求对象,能解则解,解不动
                        // 就按纯文本回执呈现(不静默丢内容)。
                        "response": match m.content.as_ref() {
                            Some(Value::Object(_)) => m.content.clone().unwrap(),
                            Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
                                Ok(v @ Value::Object(_)) => v,
                                _ => json!({"result": s}),
                            },
                            Some(value @ Value::Array(_)) => json!({"result": hermes_core_drivers::wire::compat::text_tool_result(value, hermes_core_drivers::Protocol::Gemini)?}),
                            _ => json!({}),
                        },
                    },
                }]}));
            }
            Role::Assistant => {
                let mut parts: Vec<Value> = Vec::new();
                match m.content.as_ref() {
                    Some(Value::String(text)) => {
                        if !text.is_empty() {
                            parts.push(json!({"text": text}));
                        }
                    }
                    Some(Value::Array(items)) => {
                        for p in items {
                            match p.get("type").and_then(Value::as_str) {
                                Some("gemini_part") => parts.push(p["part"].clone()),
                                Some("text" | "input_text") => {
                                    if let Some(t) = p.get("text").and_then(Value::as_str) {
                                        parts.push(json!({"text": t}));
                                    }
                                }
                                // Anthropic 轨:assistant 工具调用住 content block
                                Some("tool_use") => {
                                    parts.push(json!({"functionCall": {
                                        "name": p.get("name").and_then(Value::as_str).unwrap_or(""),
                                        "args": p.get("input").cloned().unwrap_or_else(|| json!({})),
                                    }}));
                                }
                                Some("thinking") => {
                                    if let Some(text) = p.get("thinking") {
                                        parts.push(json!({"text": text, "thought": true}));
                                    }
                                }
                                Some(
                                    "image" | "image_url" | "input_image" | "video_url"
                                    | "input_video",
                                ) => {
                                    if let Some(part) = gemini_part_from_media(p) {
                                        parts.push(part);
                                    }
                                }
                                // UNQUADSEPTIUM_V1 B-T3:file/document/audio 按方言映射。
                                Some("file" | "input_file" | "document") => {
                                    parts.push(gemini_part_from_file(p).ok_or_else(|| {
                                        DriverError::BuildRequest(
                                            "file part carries no data".into(),
                                        )
                                    })?);
                                }
                                Some("input_audio" | "audio") => {
                                    parts.push(gemini_part_from_audio(p).ok_or_else(|| {
                                        DriverError::BuildRequest(
                                            "audio part carries no data".into(),
                                        )
                                    })?);
                                }
                                _ => {
                                    return Err(DriverError::Unsupported(
                                        "assistant content part has no Gemini equivalent".into(),
                                    ))
                                }
                            }
                        }
                    }
                    _ => {}
                }
                if let Some(calls) = m.tool_calls.as_ref().and_then(Value::as_array) {
                    for c in calls {
                        let f = c.get("function").cloned().unwrap_or(Value::Null);
                        parts.push(json!({"functionCall": {
                            "name": f.get("name").and_then(Value::as_str).unwrap_or(""),
                            "args": gemini_args(f.get("arguments")),
                        }}));
                    }
                }
                if !parts.is_empty() {
                    contents.push(json!({"role": "model", "parts": parts}));
                }
            }
            _ => {
                let mut parts: Vec<Value> = Vec::new();
                match m.content.as_ref() {
                    Some(Value::String(text)) => parts.push(json!({"text": text})),
                    Some(Value::Array(items)) => {
                        for p in items {
                            match p.get("type").and_then(Value::as_str) {
                                Some("gemini_part") => parts.push(p["part"].clone()),
                                Some("text" | "input_text") => {
                                    if let Some(t) = p.get("text").and_then(Value::as_str) {
                                        parts.push(json!({"text": t}));
                                    }
                                }
                                Some(
                                    "image" | "input_image" | "image_url" | "input_video"
                                    | "video_url" | "video",
                                ) => {
                                    if let Some(part) = gemini_part_from_media(p) {
                                        parts.push(part);
                                    }
                                }
                                // UNQUADSEPTIUM_V1 B-T3:file/document/audio 按方言映射。
                                Some("file" | "input_file" | "document") => {
                                    parts.push(gemini_part_from_file(p).ok_or_else(|| {
                                        DriverError::BuildRequest(
                                            "file part carries no data".into(),
                                        )
                                    })?);
                                }
                                Some("input_audio" | "audio") => {
                                    parts.push(gemini_part_from_audio(p).ok_or_else(|| {
                                        DriverError::BuildRequest(
                                            "audio part carries no data".into(),
                                        )
                                    })?);
                                }
                                // Anthropic 轨:user 消息里的 tool_result block
                                Some("tool_result") => {
                                    let name = p
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .or(m.name.as_deref())
                                        .unwrap_or("tool");
                                    let response = match p.get("content") {
                                        Some(Value::Object(_)) => p["content"].clone(),
                                        Some(Value::String(s)) => serde_json::from_str::<Value>(s)
                                            .ok()
                                            .filter(Value::is_object)
                                            .unwrap_or_else(|| json!({"result": s})),
                                        Some(other) => {
                                            json!({"result": hermes_core_drivers::wire::compat::text_tool_result(other, hermes_core_drivers::Protocol::Gemini)?})
                                        }
                                        None => json!({}),
                                    };
                                    parts.push(json!({"functionResponse": {
                                        "name": name,
                                        "response": response,
                                    }}));
                                }
                                _ => {
                                    return Err(DriverError::Unsupported(
                                        "content part has no Gemini equivalent".into(),
                                    ))
                                }
                            }
                        }
                    }
                    _ => {}
                }
                if parts.is_empty() {
                    parts.push(json!({"text": ""}));
                }
                contents.push(json!({"role": "user", "parts": parts}));
            }
        }
    }
    let mut body = json!({ "contents": contents });
    if !system_parts.is_empty() {
        body["systemInstruction"] = json!({"parts": system_parts});
    }
    let mut gc = serde_json::Map::new();
    if let Some(t) = req.temperature {
        gc.insert("temperature".into(), json!(t));
    }
    if let Some(p) = req.top_p {
        gc.insert("topP".into(), json!(p));
    }
    if let Some(n) = req.max_tokens {
        gc.insert("maxOutputTokens".into(), json!(n));
    }
    if let Some(s) = req.stop.clone().filter(|s| !s.is_null()) {
        gc.insert("stopSequences".into(), s);
    }
    if let Some(n) = req.n {
        gc.insert("candidateCount".into(), json!(n));
    }
    // UNBITRIUM_V1 D3:Gemini 采样参数补齐(top_k/seed/penalties)。
    if let Some(k) = req.top_k {
        gc.insert("topK".into(), json!(k));
    }
    if let Some(s) = req.seed {
        gc.insert("seed".into(), json!(s));
    }
    if let Some(v) = req.presence_penalty {
        gc.insert("presencePenalty".into(), json!(v));
    }
    if let Some(v) = req.frequency_penalty {
        gc.insert("frequencyPenalty".into(), json!(v));
    }
    // UNBITRIUM_V1 D3:思考预算(Gemini 2.5 口径 `thinkingBudget`;显式预算优先,
    // 档位→预算换算单源)。Gemini 3 系 `thinkingLevel` 差异随驱动位补,不在
    // 协议层按模型名分支(FND-5)。UNHEXHEXIUM_V1 W8:Drop 声明同样不得重建。
    if req.thinking_param != hermes_core_drivers::wire::ThinkingParam::Drop {
        if let Some(b) = hermes_core_drivers::wire::reasoning_budget_of(req) {
            gc.insert("thinkingConfig".into(), json!({"thinkingBudget": b}));
        }
    }
    // UNBITRIUM_V1 D3:结构化输出(response_format → responseMimeType/responseSchema)。
    if let Some(rf) = &req.response_format {
        match rf.get("type").and_then(Value::as_str) {
            Some("json_object") => {
                gc.insert("responseMimeType".into(), json!("application/json"));
            }
            Some("json_schema") => {
                gc.insert("responseMimeType".into(), json!("application/json"));
                if let Some(schema) = rf.pointer("/json_schema/schema") {
                    gc.insert("responseSchema".into(), schema.clone());
                }
            }
            _ => {}
        }
    }
    // PHOSPHORUS_V1:有对应位的映射,无对应位的**语义**字段显式拒绝,
    // 非语义提示登记后诚实丢弃。
    if req.logprobs == Some(true) || req.top_logprobs.is_some() {
        gc.insert("responseLogprobs".into(), json!(true));
        if let Some(n) = req.top_logprobs {
            gc.insert("logprobs".into(), json!(n));
        }
    }
    if req.parallel_tool_calls == Some(false) {
        return Err(DriverError::Unsupported(
            "parallel_tool_calls=false has no gemini equivalent".into(),
        ));
    }
    let wants_audio = req.audio.is_some()
        || req
            .modalities
            .as_deref()
            .is_some_and(|m| m.iter().any(|s| s == "audio"));
    if wants_audio {
        return Err(DriverError::Unsupported(
            "audio output modalities have no gemini generateContent mapping".into(),
        ));
    }
    if req.prediction.is_some() {
        return Err(DriverError::Unsupported(
            "prediction has no gemini equivalent".into(),
        ));
    }
    // T11:metadata 在 generateContent 无任意键位。user_id 是身份提示
    // (D6 登记丢弃,与 store 同纪律);其余键可能携带语义 ⇒ 显式拒绝。
    if let Some(md) = req.metadata.as_ref().and_then(Value::as_object) {
        if md.keys().any(|k| k != "user_id") {
            return Err(DriverError::Unsupported(
                "metadata keys other than user_id have no gemini equivalent".into(),
            ));
        }
        // user_id-only:身份提示,无上游位 ⇒ 登记丢弃(本 crate 无 tracing 依赖,注释留痕)。
        let _ = md;
    } else if req.metadata.is_some() {
        return Err(DriverError::Unsupported(
            "non-object metadata has no gemini equivalent".into(),
        ));
    }
    // T11:store/logit_bias/service_tier 在 generateContent 无位,D6 登记丢弃(非语义提示)。
    let _ = (
        req.store,
        req.logit_bias.as_ref(),
        req.service_tier.as_deref(),
    );
    if !gc.is_empty() {
        body["generationConfig"] = Value::Object(gc);
    }
    // UNBITRIUM_V1 D3:工具 = functionDeclarations(函数)+ googleSearch(服务器)。
    let mut decls: Vec<Value> = Vec::new();
    let mut has_search = false;
    let mut has_code_execution = false;
    for t in req.tools.as_deref().unwrap_or_default() {
        match t.get("type").and_then(Value::as_str) {
            // canonical 服务器工具(web_search 由 Responses/Anthropic 归一;
            // google_search 由 Gemini ingress 往返)→ googleSearch。
            Some("web_search") | Some("google_search") => has_search = true,
            // UNQUADSEPTIUM_V1 B-T3:code-execution 族 → codeExecution。
            Some(ty) if hermes_core_drivers::wire::compat::is_code_execution_tool(ty) => {
                has_code_execution = true
            }
            _ => {
                if let Some(f) = t.get("function") {
                    decls.push(f.clone());
                } else if let Some(name) = t.get("name") {
                    // Anthropic 遗留扁平形兜底
                    decls.push(json!({
                        "name": name,
                        "description": t.get("description").cloned().unwrap_or(Value::Null),
                        "parameters": t
                            .get("input_schema")
                            .or_else(|| t.get("parameters"))
                            .cloned()
                            .unwrap_or_else(|| json!({"type": "object"})),
                    }));
                }
            }
        }
    }
    if !decls.is_empty() || has_search || has_code_execution {
        let mut group = json!({});
        if !decls.is_empty() {
            group["functionDeclarations"] = json!(decls);
        }
        if has_search {
            group["googleSearch"] = json!({});
        }
        if has_code_execution {
            group["codeExecution"] = json!({});
        }
        body["tools"] = json!([group]);
    }
    // UNBITRIUM_V1 D3:tool_choice → toolConfig.functionCallingConfig.mode。
    if let Some(tc) = &req.tool_choice {
        let mode = match tc {
            Value::String(s) => match s.as_str() {
                "auto" => Some("AUTO"),
                "none" => Some("NONE"),
                "required" => Some("ANY"),
                _ => None,
            },
            Value::Object(_) if tc.get("type").and_then(Value::as_str) == Some("function") => {
                // 具名工具强制:ANY + allowedFunctionNames
                let mut cfg = json!({"mode": "ANY"});
                if let Some(name) = tc.pointer("/function/name") {
                    cfg["allowedFunctionNames"] = json!([name]);
                }
                body["toolConfig"] = json!({"functionCallingConfig": cfg});
                None
            }
            _ => None,
        };
        if let Some(mode) = mode {
            body["toolConfig"] = json!({"functionCallingConfig": {"mode": mode}});
        }
    }
    // UNBITRIUM_V1 D2(A4):`extra` = 入口方言未消费键,只在同方言原生直传
    // (raw_body,本函数开头已返回)里存活;走到本结构化路径 = 跨协议转换,
    // 外方言私有键不得 flatten 进 Gemini 上游体(旧形 here 全量并回,会
    // 把 `store`/`thinking`/`top_k` 等塞给 Gemini)。需要保留的语义已在上游
    // ingress 归一进结构化字段(D3 映射矩阵)。
    // PLATINUM_V2 D8:客户端私有参数(`_` 前缀)不进入上游方言。
    hermes_core_drivers::rectify::filter_private_params(&mut body, &[]);
    hermes_core_drivers::wire::compat::preserve_extra(
        req,
        hermes_core_drivers::Protocol::Gemini,
        &mut body,
    );
    Ok(body)
}

/// canonical 的 `arguments`(OpenAI 轨 = **JSON 串**)→ Gemini 的 `args`(必须是对象)。
///
/// 两形态在 canonical 里是串(与非流式 chat 与 anthropic 腿同源),而 Gemini 方言
/// 要求对象 —— 逐字塞过去会让上游/客户端收到「字符串当对象」的畸形调用体。
/// 解不动即落 `{}`:宁缺毋造,不猜半套参数。
fn gemini_args(v: Option<&Value>) -> Value {
    match v {
        Some(o @ Value::Object(_)) => o.clone(),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(o @ Value::Object(_)) => o,
            _ => json!({}),
        },
        _ => json!({}),
    }
}

/// 同上反向:Gemini `args`(对象)→ canonical `arguments`(串)。
fn canonical_arguments(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "{}".into(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// Gemini 应答 → canonical `UnifiedResponse`(出口面回程)。
pub fn parse_gemini_response(v: &Value) -> Result<UnifiedResponse, DriverError> {
    let candidate = v
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .ok_or_else(|| DriverError::ParseResponse("gemini: candidates is empty".into()))?;
    let parts: Vec<Value> = candidate
        .get("content")
        .and_then(|c| c.get("parts"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let content = parts_text(Some(&Value::Array(parts.clone())));
    let tool_calls: Vec<Value> = parts
        .iter()
        .filter_map(|p| p.get("functionCall"))
        .enumerate()
        .map(|(i, fc)| {
            json!({
                "id": fc.get("id").and_then(Value::as_str).unwrap_or(&format!("call_{i}")),
                "type": "function",
                "function": {
                    "name": fc.get("name").and_then(Value::as_str).unwrap_or(""),
                    "arguments": canonical_arguments(fc.get("args")),
                },
            })
        })
        .collect();
    let usage = v.get("usageMetadata").cloned().unwrap_or(Value::Null);
    Ok(UnifiedResponse {
        upstream_status: None,
        usage_estimated: v.get("usageMetadata").is_none_or(Value::is_null),
        content,
        prompt_tokens: usage
            .get("promptTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        completion_tokens: usage
            .get("candidatesTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        cached_tokens: usage
            .get("cachedContentTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        cache_write_tokens: 0,
        cache_write_1h_tokens: 0,
        // T11:Gemini usageMetadata.thoughtsTokenCount = 思考 tokens(2.5 系官方字段);
        // 缺失 ⇒ 0(该上游不报,不猜)。恒 0 的旧硬编码在此退役。
        reasoning_tokens: usage
            .get("thoughtsTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        finish_reason: Some(
            candidate
                .get("finishReason")
                .and_then(Value::as_str)
                .unwrap_or("STOP")
                .to_ascii_lowercase(),
        ),
        tool_calls: (!tool_calls.is_empty()).then_some(Value::Array(tool_calls)),
        envelope: Some(v.clone()),
        // UNBITRIUM_V1 D2:原生非流式直传体(入口方言 == 出站方言时网关原样回)。
        raw_envelope: Some(v.clone()),
        native_protocol: Some(hermes_core_drivers::Protocol::Gemini),
        upstream_request_id: None,
    })
}

/// canonical chunk 的 `delta.tool_calls` 是**分片**到达的(id/name 只在首片,
/// arguments 逐段拼接)。Gemini 流帧里的 `functionCall` 若被逐片转发,消费侧
/// 无法还原参数对象 ⇒ 本站按 index 归并,**在终帧一次性出完整 functionCall**
/// (零丢失,且不发明 Gemini 没有的“参数增量”形态)。
#[derive(Default)]
struct CallSlot {
    id: String,
    name: String,
    args: String,
}

/// canonical `chat.completion.chunk` SSE → Gemini 流帧(Gemini 的 SSE 无 `event:`
/// 行、无 `[DONE]` 哨兵,每帧都是完整 `GenerateContentResponse`)。
pub struct GeminiEgressTranslator {
    model: String,
    usage_prompt: u64,
    usage_output: u64,
    finish: Option<&'static str>,
    calls: Vec<CallSlot>,
    finished: bool,
}

impl GeminiEgressTranslator {
    pub fn new(model: &str) -> Self {
        Self {
            model: model.to_string(),
            usage_prompt: 0,
            usage_output: 0,
            finish: None,
            calls: Vec::new(),
            finished: false,
        }
    }

    fn frame(&self, parts: Vec<Value>, finish: Option<&str>) -> String {
        let mut candidate = json!({"content": {"role": "model", "parts": parts}, "index": 0});
        if let Some(f) = finish {
            candidate
                .as_object_mut()
                .expect("候选对象")
                .insert("finishReason".into(), json!(f));
        }
        format!(
            "data: {}\n\n",
            json!({
                "candidates": [candidate],
                "usageMetadata": {
                    "promptTokenCount": self.usage_prompt,
                    "candidatesTokenCount": self.usage_output,
                    "totalTokenCount": self.usage_prompt + self.usage_output,
                },
                "modelVersion": self.model,
            })
        )
    }

    /// 喂入一行 canonical SSE(来自上游/协议层的 `data: {chunk}`),返回需下发的帧。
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
        if payload.is_empty() {
            return vec![];
        }
        if payload == "[DONE]" {
            return self.finish();
        }
        let Ok(v) = serde_json::from_str::<Value>(payload) else {
            return vec![];
        };
        if let Some(u) = v.get("usage") {
            self.usage_prompt = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
            self.usage_output = u
                .get("completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
        }
        let Some(choice) = v.get("choices").and_then(|c| c.get(0)) else {
            // WO-149 T1(令①⑥):流内错误帧按方言透传(Gemini SSE 无 event 行),禁吞帧。
            if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
                self.finished = true;
                return vec![format!("data: {}\n\n", json!({ "error": err }))];
            }
            return vec![];
        };
        if let Some(reason) =
            gemini_finish_reason(choice.get("finish_reason").and_then(Value::as_str))
        {
            self.finish = Some(reason);
        }
        if let Some(arr) = choice
            .get("delta")
            .and_then(|d| d.get("tool_calls"))
            .and_then(Value::as_array)
        {
            for c in arr {
                let idx = c.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                while self.calls.len() <= idx {
                    self.calls.push(CallSlot::default());
                }
                let slot = &mut self.calls[idx];
                // id/name 也按拼接取:多数上游只在首片给,分片给的同样成立
                if let Some(s) = c.get("id").and_then(Value::as_str) {
                    slot.id.push_str(s);
                }
                if let Some(s) = c.pointer("/function/name").and_then(Value::as_str) {
                    slot.name.push_str(s);
                }
                if let Some(s) = c.pointer("/function/arguments").and_then(Value::as_str) {
                    slot.args.push_str(s);
                }
            }
        }
        let delta = choice
            .get("delta")
            .and_then(|d| d.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if delta.is_empty() {
            return vec![];
        }
        vec![self.frame(vec![json!({"text": delta})], None)]
    }

    fn finish(&mut self) -> Vec<String> {
        if self.finished {
            return vec![];
        }
        self.finished = true;
        // 零内容也必须出一帧(官方 SDK 以 finishReason 帧收敛);空 parts 而非省略,
        // 免得消费侧把「没内容」读成「没回答」。终止原因取上游自报的 canonical
        // `finish_reason`(长度截断不得伪装成正常收尾),缺省 STOP。
        let reason = self.finish.unwrap_or("STOP");
        let parts: Vec<Value> = self
            .calls
            .iter()
            .map(|c| {
                json!({"functionCall": {
                    "name": c.name.clone(),
                    "args": gemini_args(Some(&Value::String(c.args.clone()))),
                }})
            })
            .collect();
        vec![self.frame(parts, Some(reason))]
    }
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)] // 测试段保留在原函数旁,翻译器定义在其后
mod gemini_ingress_tests {
    use super::*;

    fn req_of(v: &Value) -> UnifiedRequest {
        decode_gemini_request(v, "gemini-test", false).unwrap()
    }

    #[test]
    fn decode_text_turn_and_system_instruction() {
        let r = req_of(&json!({
            "systemInstruction": {"parts": [{"text": "be terse"}]},
            "contents": [
                {"role": "user", "parts": [{"text": "hi"}]},
                {"role": "model", "parts": [{"text": "hello"}]},
                {"role": "user", "parts": [{"text": "again"}]},
            ],
        }));
        assert_eq!(r.model, "gemini-test");
        assert_eq!(r.messages.len(), 4, "system + 3 turns");
        assert_eq!(r.messages[0].role, Role::System);
        assert_eq!(r.messages[2].role, Role::Assistant, "`model` = 助手位");
        assert!(!r.stream);
    }

    #[test]
    fn decode_generation_config_maps_to_canonical_and_reasoning_effort() {
        let r = req_of(&json!({
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
            "generationConfig": {
                "temperature": 0.5, "topP": 0.9, "maxOutputTokens": 64,
                "candidateCount": 2, "stopSequences": ["#"],
                "thinkingConfig": {"thinkingBudget": 1024},
            },
        }));
        assert_eq!(r.max_tokens, Some(64));
        assert_eq!(r.n, Some(2));
        assert_eq!(r.stop, Some(json!(["#"])));
        assert_eq!(r.reasoning_effort.as_deref(), Some("1024"), "数值档如实存");
        assert!((r.temperature.unwrap() - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn decode_function_declarations_become_openai_shape_tools() {
        let r = req_of(&json!({
            "contents": [{"role": "user", "parts": [{"text": "weather"}]}],
            "tools": [{"functionDeclarations": [{
                "name": "get_weather", "description": "d", "parameters": {"type": "object"}
            }]}],
            "toolConfig": {"functionCallingConfig": {"mode": "ANY"}},
        }));
        assert_eq!(r.tool_choice, Some(json!("required")));
        let tools = r.tools.unwrap();
        assert_eq!(tools[0]["type"], "function");
        assert_eq!(tools[0]["function"]["name"], "get_weather");
    }

    #[test]
    fn decode_rejects_empty_inputs() {
        assert!(decode_gemini_request(&json!({"contents": []}), "m", false).is_err());
        assert!(decode_gemini_request(&json!({"contents": [{"role":"user"}]}), "", false).is_err());
    }

    #[test]
    fn unknown_params_pass_through_extra_untouched() {
        // V9:网关不判定 Gemini 专有参数是否被上游接受 —— 原样带着走
        let r = req_of(&json!({
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
            "safetySettings": [{"category": "HARM_CATEGORY_HARASSMENT"}],
        }));
        assert!(r.extra.get("safetySettings").is_some());
        assert!(
            r.extra.get("contents").is_none(),
            "已消费键不重复出现在 extra"
        );
    }

    #[test]
    fn encode_response_echoes_requested_model_and_maps_usage() {
        let env = json!({
            "choices": [{"message": {"role": "assistant", "content": "hello"},
                          "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 10,
                       "prompt_tokens_details": {"cached_tokens": 2}},
        });
        let out = encode_gemini_response(&env, "gemini-test");
        assert_eq!(out["candidates"][0]["content"]["parts"][0]["text"], "hello");
        assert_eq!(out["candidates"][0]["finishReason"], "STOP");
        assert_eq!(out["usageMetadata"]["promptTokenCount"], 7);
        assert_eq!(out["usageMetadata"]["cachedContentTokenCount"], 2);
        // V117/V180:回显请求名,上游自报名永不出网关
        assert_eq!(out["modelVersion"], "gemini-test");
    }

    #[test]
    fn encode_maps_tool_calls_to_function_call_parts() {
        // canonical 轨的 arguments = **JSON 串**(chat/messages 腿同源);
        // Gemini 要求 args 为对象 ⇒ 逐字透传即畸形体(本判据防的就是这个)。
        let env = json!({"choices": [{"message": {"role": "assistant", "content": null,
             "tool_calls": [{"id": "c1", "function": {"name": "get_weather",
                            "arguments": "{\"city\":\"OS\"}"}}]}, "finish_reason": "tool_calls"}]});
        let out = encode_gemini_response(&env, "m");
        let fc = &out["candidates"][0]["content"]["parts"][0]["functionCall"];
        assert_eq!(fc["name"], "get_weather");
        assert_eq!(fc["args"]["city"], "OS", "串必须解成对象");
        assert!(fc["args"].is_object(), "Gemini args 位必须是对象: {fc}");
        // 解不动的串不得伪造成参数(宁缺毋造)
        let broken = json!({"choices": [{"message": {"tool_calls": [
            {"id": "c2", "function": {"name": "f", "arguments": "not-json"}}]}}]});
        assert_eq!(
            encode_gemini_response(&broken, "m")["candidates"][0]["content"]["parts"][0]
                ["functionCall"]["args"],
            json!({})
        );
    }

    #[test]
    fn tool_arguments_are_string_canonical_in_both_directions() {
        // Gemini 上游回 functionCall(args 对象)→ canonical 必须是串
        let upstream = json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [{"functionCall": {"name": "f", "args": {"a": 1}}}]
                }
            }]
        });
        let r = parse_gemini_response(&upstream).unwrap();
        let calls = r.tool_calls.unwrap();
        assert_eq!(calls[0]["function"]["arguments"], "{\"a\":1}");
        // 入口方向同尺:decode 出的 canonical tool_calls.arguments 亦为串
        let d = req_of(&json!({
            "contents": [{
                "role": "model",
                "parts": [{"functionCall": {"name": "f", "args": {"b": 2}}}]
            }]
        }));
        assert_eq!(
            d.messages[0].tool_calls.as_ref().unwrap()[0]["function"]["arguments"],
            "{\"b\":2}"
        );
        // 工具回执:canonical 文本 → Gemini functionResponse.response 对象
        let body = build_gemini_body(&d).unwrap();
        let back = req_of(&json!({
            "contents": [{
                "role": "user",
                "parts": [{"functionResponse": {"name": "f", "response": {"ok": true}}}]
            }]
        }));
        assert_eq!(back.messages[0].role, Role::Tool);
        assert_eq!(
            back.messages[0].text_content(),
            Some("{\"ok\":true}"),
            "回执对象在 canonical 侧以文本承载"
        );
        let out = build_gemini_body(&back).unwrap();
        assert_eq!(
            out["contents"][0]["parts"][0]["functionResponse"]["response"]["ok"], true,
            "回程再出网必须还原成对象: {out}"
        );
        assert_eq!(body["contents"][0]["role"], "model");
    }

    #[test]
    fn build_body_is_inverse_of_decode_for_text_and_system() {
        let r = req_of(&json!({
            "systemInstruction": {"parts": [{"text": "be terse"}]},
            "contents": [{"role": "user", "parts": [{"text": "hi"}]},
                          {"role": "model", "parts": [{"text": "yo"}]}],
            "generationConfig": {"maxOutputTokens": 32, "temperature": 0.25},
        }));
        let body = build_gemini_body(&r).unwrap();
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "be terse");
        assert_eq!(body["contents"][0]["role"], "user");
        assert_eq!(body["contents"][1]["role"], "model");
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 32);
        // round-trip:再解一次,消息序与文本零漂移
        let again = decode_gemini_request(&body, "gemini-test", false).unwrap();
        assert_eq!(again.messages.len(), 3);
        assert_eq!(again.messages[1].text_content(), Some("hi"));
    }

    #[test]
    fn parse_upstream_response_yields_canonical() {
        let r = parse_gemini_response(&json!({
            "candidates": [{"content": {"role": "model", "parts": [
                {"text": "sure"},
                {"functionCall": {"name": "f", "args": {"a": 1}}},
            ]}, "finishReason": "STOP"}],
            "usageMetadata": {"promptTokenCount": 5, "candidatesTokenCount": 2,
                               "totalTokenCount": 7},
        }))
        .unwrap();
        assert_eq!(r.content, "sure");
        assert_eq!((r.prompt_tokens, r.completion_tokens), (5, 2));
        assert_eq!(r.finish_reason.as_deref(), Some("stop"));
        assert_eq!(r.tool_calls.unwrap()[0]["function"]["name"], "f");
    }

    #[test]
    fn logprobs_map_to_gemini_and_semantic_fields_reject() {
        let mut r = UnifiedRequest {
            model: "m".into(),
            messages: vec![Message {
                role: Role::User,
                content: Some(json!("hi")),
                ..Default::default()
            }],
            logprobs: Some(true),
            top_logprobs: Some(5),
            ..Default::default()
        };
        let body = build_gemini_body(&r).unwrap();
        assert_eq!(body["generationConfig"]["responseLogprobs"], true);
        assert_eq!(body["generationConfig"]["logprobs"], 5);

        r.logprobs = None;
        r.top_logprobs = None;
        r.parallel_tool_calls = Some(false);
        assert!(matches!(
            build_gemini_body(&r),
            Err(DriverError::Unsupported(_))
        ));
        r.parallel_tool_calls = None;
        r.modalities = Some(vec!["audio".into()]);
        assert!(matches!(
            build_gemini_body(&r),
            Err(DriverError::Unsupported(_))
        ));
        // 无目标位的非语义提示:登记后放行。
        r.modalities = None;
        r.service_tier = Some("flex".into());
        assert!(build_gemini_body(&r).is_ok());
    }

    #[test]
    fn native_stream_error_is_not_reported_as_success() {
        let mut t = GeminiIngressTranslator::new("gemini-test", "chatcmpl-x", 0);
        let ok =
            t.feed_line(b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hi\"}]}}]}");
        assert!(!ok.is_empty());
        let err = t
            .feed_line(b"data: {\"error\":{\"message\":\"boom\",\"status\":\"INVALID_ARGUMENT\"}}");
        assert!(
            err.is_empty(),
            "error frame must not be re-emitted as content"
        );
        assert!(
            !t.completed(),
            "upstream error must not look like a normal terminal"
        );
        assert!(t.finish_frames().is_empty(), "no fabricated terminal");
    }

    #[test]
    fn stream_translator_emits_delta_frames_then_one_finish_frame() {
        let mut t = GeminiEgressTranslator::new("gemini-test");
        assert!(
            t.feed_line("data: {not json").is_empty(),
            "坏帧不得产帧(也不炸)"
        );
        let out = t.feed_line("data: {\"choices\":[{\"delta\":{\"content\":\"he\"}}]}");
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("\"text\":\"he\""), "{}", out[0]);
        assert!(!out[0].contains("finishReason"), "增量帧不带终态");
        let done = t.feed_line("data: [DONE]");
        assert_eq!(done.len(), 1);
        assert!(
            done[0].contains("STOP"),
            "终帧必带 finishReason: {}",
            done[0]
        );
        assert!(
            done[0].contains("\"modelVersion\":\"gemini-test\"") || done[0].contains("gemini-test")
        );
        assert!(t.feed_line("data: [DONE]").is_empty(), "终帧幂等(只发一次)");
    }

    #[test]
    fn usage_from_stream_tail_lands_in_frames() {
        let mut t = GeminiEgressTranslator::new("m");
        t.feed_line("data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":6}}");
        let done = t.feed_line("data: [DONE]");
        assert!(done[0].contains("\"promptTokenCount\":4"), "{}", done[0]);
        assert!(
            done[0].contains("\"candidatesTokenCount\":6"),
            "{}",
            done[0]
        );
    }

    #[test]
    fn stream_tool_call_fragments_are_merged_into_terminal_frame() {
        let mut t = GeminiEgressTranslator::new("m");
        let mut frag = |payload: &str| {
            let mut out = Vec::new();
            out.extend(t.feed_line(&format!("data: {payload}")));
            out
        };
        assert!(
            frag(r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"get_weather","arguments":"{\"ci"}}]}}]}"#).iter().all(|f| !f.contains("functionCall")),
            "分片不得逐片转发(客户端拼不回对象)"
        );
        frag(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"ty\":\"OS\"}"}}]}}]}"#,
        );
        let fin = t.feed_line("data: [DONE]");
        assert_eq!(fin.len(), 1, "终帧恰一枚: {fin:?}");
        let v: Value = serde_json::from_str(fin[0].trim_start_matches("data: ").trim()).unwrap();
        let parts = v["candidates"][0]["content"]["parts"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(parts.len(), 1, "两分片归并成一枚调用: {parts:?}");
        assert_eq!(parts[0]["functionCall"]["name"], "get_weather");
        assert_eq!(
            parts[0]["functionCall"]["args"],
            json!({"city": "OS"}),
            "args 必须还原为对象(Gemini 侧不接受串)"
        );
        assert_eq!(v["candidates"][0]["finishReason"], "STOP");
    }

    /// 上游自报 `length` 不得折算成正常收尾(截断是可观察事实,不是修辞)。
    #[test]
    fn stream_finish_reason_length_maps_to_max_tokens() {
        let mut t = GeminiEgressTranslator::new("m");
        t.feed_line("data: {\"choices\":[{\"delta\":{\"content\":\"ab\"}}]}");
        t.feed_line("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}");
        let fin = t.feed_line("data: [DONE]");
        assert!(
            fin[0].contains("\"finishReason\":\"MAX_TOKENS\""),
            "{}",
            fin[0]
        );
    }

    /// WO-149 T1:网关心跳注释帧必须透传(吞掉 = 60s 读超时反代切断 → client_disconnected)。
    #[test]
    fn egress_passes_comment_frames_through() {
        let mut t = GeminiEgressTranslator::new("m");
        assert_eq!(t.feed_line(": ping"), vec![": ping\n\n".to_string()]);
        let out = t.feed_line("data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}");
        assert!(out[0].contains("candidates"), "{}", out[0]);
    }

    /// WO-149 T1(令①⑥):流内错误帧按方言透传,禁吞帧。
    #[test]
    fn egress_maps_error_frame_to_error_payload() {
        let mut t = GeminiEgressTranslator::new("m");
        let out = t.feed_line(
            "data: {\"error\":{\"code\":429,\"message\":\"quota\",\"status\":\"RESOURCE_EXHAUSTED\"}}",
        );
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].contains("\"error\""), "{}", out[0]);
        assert!(out[0].contains("RESOURCE_EXHAUSTED"), "{}", out[0]);
        assert!(
            t.feed_line("data: [DONE]").is_empty(),
            "错误终止后不得再发收尾帧"
        );
    }
}

// ─── 原生 Gemini SSE → canonical chat chunk(RHENIUM_V1 T1.1) ─────────────────
//
// 用途:egress == Gemini 而入口是别的方言时,驱动必须把原生帧翻成 canonical
// (与 `AnthropicSseTranslator` / `ResponsesSseTranslator` 同向)。入口也是
// Gemini 时走字节直通,不经本器(见 `StreamHandle::passthrough`)。

/// 原生 Gemini 流帧 → canonical `chat.completion.chunk` 的有状态翻译器。
pub struct GeminiIngressTranslator {
    id: String,
    created: i64,
    model: String,
    prompt: u32,
    output: u32,
    cached: u32,
    reasoning: u32,
    finish: Option<&'static str>,
    role_sent: bool,
    completed: bool,
    /// 上游流内错误:不得伪装成正常空流收尾。
    failed: bool,
    content_seen: bool,
}

impl GeminiIngressTranslator {
    pub fn new(model: &str, id: &str, created: i64) -> Self {
        Self {
            id: id.to_string(),
            created,
            model: model.to_string(),
            prompt: 0,
            output: 0,
            cached: 0,
            reasoning: 0,
            finish: None,
            role_sent: false,
            completed: false,
            failed: false,
            content_seen: false,
        }
    }

    fn chunk(&self, delta: Value, finish: Option<&str>) -> String {
        format!(
            "data: {}\n\n",
            json!({
                "id": self.id,
                "object": "chat.completion.chunk",
                "created": self.created,
                "model": self.model,
                "choices": [{
                    "index": 0,
                    "delta": delta,
                    "finish_reason": finish,
                }],
            })
        )
    }

    /// 喂入一行原生 Gemini SSE;返回需下发的 canonical 帧。
    pub fn feed_line(&mut self, line: &[u8]) -> Vec<String> {
        let text = String::from_utf8_lossy(line);
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') {
            return Vec::new();
        }
        let payload = trimmed
            .strip_prefix("data:")
            .map(str::trim)
            .unwrap_or(trimmed);
        if payload.is_empty() || payload == "[DONE]" {
            return Vec::new();
        }
        let Ok(v) = serde_json::from_str::<Value>(payload) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if v.get("error").is_some() {
            self.failed = true;
            return out;
        }
        if let Some(u) = v.get("usageMetadata") {
            self.prompt = u
                .get("promptTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            self.output = u
                .get("candidatesTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            self.cached = u
                .get("cachedContentTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            self.reasoning = u
                .get("thoughtsTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
        }
        if let Some(reason) = v
            .pointer("/promptFeedback/blockReason")
            .and_then(Value::as_str)
        {
            self.finish = Some("content_filter");
            let _ = reason;
        }
        let Some(candidate) = v.get("candidates").and_then(|c| c.get(0)) else {
            return out;
        };
        if let Some(r) = candidate.get("finishReason").and_then(Value::as_str) {
            self.finish = Some(match r {
                "STOP" => "stop",
                "MAX_TOKENS" => "length",
                "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" => "content_filter",
                _ => "stop",
            });
        }
        if !self.role_sent {
            self.role_sent = true;
            out.push(self.chunk(json!({"role": "assistant", "content": ""}), None));
        }
        let mut tool_index = 0usize;
        if let Some(parts) = candidate
            .pointer("/content/parts")
            .and_then(Value::as_array)
        {
            for part in parts {
                if let Some(call) = part.get("functionCall") {
                    let name = call.get("name").and_then(Value::as_str).unwrap_or("");
                    let args = call.get("args").cloned().unwrap_or_else(|| json!({}));
                    out.push(self.chunk(
                        json!({"tool_calls": [{
                            "index": tool_index,
                            "id": format!("call_{}_{}", self.created, tool_index),
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": serde_json::to_string(&args).unwrap_or_else(|_| "{}".into()),
                            },
                        }]}),
                        None,
                    ));
                    tool_index += 1;
                    self.content_seen = true;
                    continue;
                }
                let Some(text) = part.get("text").and_then(Value::as_str) else {
                    continue;
                };
                if text.is_empty() {
                    continue;
                }
                let delta = if part.get("thought").and_then(Value::as_bool) == Some(true) {
                    json!({"reasoning_content": text})
                } else {
                    json!({"content": text})
                };
                self.content_seen = true;
                out.push(self.chunk(delta, None));
            }
        }
        out
    }

    /// 收尾帧:仅在**上游给出了 finishReason** 时出终帧 + `[DONE]`;
    /// 否则返回空,由调用方判 `completed()` 失败(禁伪造成功收尾)。
    pub fn finish_frames(&mut self) -> Vec<String> {
        if self.completed || self.failed {
            return Vec::new();
        }
        let Some(finish) = self.finish else {
            return Vec::new();
        };
        self.completed = true;
        let usage = json!({
            "prompt_tokens": self.prompt,
            "completion_tokens": self.output,
            "total_tokens": self.prompt + self.output,
            "prompt_tokens_details": {"cached_tokens": self.cached},
            "completion_tokens_details": {"reasoning_tokens": self.reasoning},
        });
        vec![
            self.chunk(json!({}), Some(finish)),
            format!(
                "data: {}\n\n",
                json!({"id": self.id, "object": "chat.completion.chunk", "created": self.created,
                       "model": self.model, "choices": [], "usage": usage})
            ),
            "data: [DONE]\n\n".to_string(),
        ]
    }

    pub fn completed(&self) -> bool {
        !self.failed && (self.finish.is_some() || self.completed)
    }

    pub fn has_content(&self) -> bool {
        self.content_seen
    }

    pub fn usage(&self) -> hermes_core_drivers::wire::StreamUsage {
        hermes_core_drivers::wire::StreamUsage {
            prompt_tokens: self.prompt,
            completion_tokens: self.output,
            cached_tokens: self.cached,
            cache_write_tokens: 0,
            cache_write_1h_tokens: 0,
            reasoning_tokens: self.reasoning,
            estimated: false,
        }
    }
}
