//! Explicit cross-dialect compatibility. Native raw bodies bypass this projection.
use serde_json::{json, Value};

use super::{Role, UnifiedRequest};
use crate::{DriverError, Protocol};

fn unsupported(target: Protocol, what: &str) -> DriverError {
    DriverError::Unsupported(format!(
        "{what} cannot be represented in {}",
        target.as_str()
    ))
}

/// UNQUADSEPTIUM_V1 B-T3:code-execution 工具族判别(OpenAI `code_interpreter` /
/// Anthropic `code_execution*` / Gemini `codeExecution` —— 三方言语义等价,
/// egress 各自成形;配置位不可跨方言承载)。
pub fn is_code_execution_tool(ty: &str) -> bool {
    ty == "code_interpreter" || ty == "codeExecution" || ty.starts_with("code_execution")
}

/// Check content before builders can flatten it into invented text or omit it.
pub fn validate_content(req: &UnifiedRequest, target: Protocol) -> Result<(), DriverError> {
    if req.raw_body.as_ref().is_some_and(Value::is_object) {
        return Ok(());
    }
    for message in &req.messages {
        if message.extra.get("responses_item").is_some() && target != Protocol::OpenAiResponses {
            return Err(unsupported(target, "Responses history item"));
        }
        if message.role == Role::Tool && message.content.as_ref().is_some_and(Value::is_object) {
            continue;
        }
        validate_parts(message.content.as_ref(), &message.role, target)?;
    }
    Ok(())
}

fn validate_parts(
    content: Option<&Value>,
    role: &Role,
    target: Protocol,
) -> Result<(), DriverError> {
    let parts = match content {
        None | Some(Value::Null | Value::String(_)) => return Ok(()),
        Some(Value::Array(parts)) => parts,
        _ => {
            return Err(DriverError::BuildRequest(
                "message content must be text or an array of parts".into(),
            ))
        }
    };
    for part in parts {
        let ty = part
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let text_only = matches!(role, Role::System | Role::Developer);
        let supported = match ty {
            "gemini_part" => {
                target == Protocol::Gemini && part.get("part").is_some_and(Value::is_object)
            }
            // Responses assistant 历史块 output_text == text(跨方言同义)。
            "text" | "input_text" | "output_text" => part.get("text").is_some_and(Value::is_string),
            "image_url" | "input_image" if !text_only => {
                let url = part
                    .pointer("/image_url/url")
                    .or_else(|| part.get("image_url"))
                    .or_else(|| part.get("url"))
                    .and_then(Value::as_str);
                url.is_some_and(|url| {
                    target != Protocol::Gemini
                        || url.starts_with("data:") && url.contains(";base64,")
                })
            }
            "image" if !text_only => part.get("source").is_some_and(|source| {
                match source.get("type").and_then(Value::as_str) {
                    Some("base64") | None => source.get("data").is_some_and(Value::is_string),
                    Some("url") => {
                        target != Protocol::Gemini
                            && source.get("url").is_some_and(Value::is_string)
                    }
                    _ => false,
                }
            }),
            "tool_use" if !text_only => matches!(role, Role::Assistant),
            "tool_result" if !text_only => {
                if part.get("content").is_some_and(Value::is_array) {
                    validate_parts(part.get("content"), &Role::User, target)?;
                }
                true
            }
            // Existing reasoning-history conversion remains supported; encrypted blocks have no foreign meaning.
            "thinking" if !text_only => matches!(role, Role::Assistant),
            "redacted_thinking" if !text_only => target == Protocol::AnthropicMessages,
            // UNQUADSEPTIUM_V1 B-T3:audio 扩 Gemini(`inlineData` audio/* 可
            // 承载;Anthropic 无音频块,仍走其模态门精确 422)。
            "input_audio" | "audio" if !text_only => {
                matches!(
                    target,
                    Protocol::OpenAiCompletions | Protocol::OpenAiResponses
                ) || (target == Protocol::Gemini
                    && part
                        .pointer("/input_audio/data")
                        .or_else(|| part.get("data"))
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty()))
            }
            "input_video" | "video_url" if !text_only => {
                matches!(
                    target,
                    Protocol::OpenAiCompletions | Protocol::OpenAiResponses
                ) || (target == Protocol::Gemini
                    && part
                        .pointer("/video_url/url")
                        .or_else(|| part.get("url"))
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.starts_with("data:") && s.contains(";base64,")))
            }
            // UNQUADSEPTIUM_V1 B-T3:file/document 部件按方言映射(OpenAI
            // `file`/`input_file`、Anthropic `document`);带数据者全方言可转换,
            // URL source 仅 Anthropic 原生承载,其余精确 422(egress 兑现)。
            "file" | "input_file" | "document" if !text_only => {
                if ty == "document" {
                    match part.pointer("/source/type").and_then(Value::as_str) {
                        Some("url") => target == Protocol::AnthropicMessages,
                        _ => part
                            .pointer("/source/data")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.is_empty()),
                    }
                } else {
                    part.pointer("/file/file_data")
                        .or_else(|| part.get("file_data"))
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                }
            }
            _ => false,
        };
        if !supported {
            return Err(unsupported(target, &format!("content part `{ty}`")));
        }
        if target == Protocol::OpenAiResponses
            && matches!(role, Role::Assistant)
            && !matches!(ty, "text" | "input_text" | "tool_use" | "thinking")
        {
            return Err(unsupported(
                target,
                &format!("assistant content part `{ty}`"),
            ));
        }
    }
    Ok(())
}

/// Preserve only named wire-compatible fields; never flatten foreign extensions.
/// Canonical fields already emitted by the target builder take precedence.
pub fn preserve_extra(req: &UnifiedRequest, target: Protocol, body: &mut Value) {
    let keys: &[&str] = match target {
        Protocol::OpenAiCompletions => &[
            "prompt_cache_key",
            "prompt_cache_retention",
            "safety_identifier",
            "store",
            "metadata",
            "service_tier",
            "user",
        ],
        Protocol::OpenAiResponses => &[
            "prompt_cache_key",
            "prompt_cache_retention",
            "safety_identifier",
            "metadata",
            "service_tier",
            "user",
        ],
        Protocol::AnthropicMessages => &["top_k"],
        Protocol::Gemini => &["safetySettings", "cachedContent"],
    };
    let Some(out) = body.as_object_mut() else {
        return;
    };
    for key in keys {
        if let Some(value) = req.extra.get(*key) {
            out.entry((*key).to_string())
                .or_insert_with(|| value.clone());
        }
    }
}

/// Hosted tools with unknown semantics must not be silently discarded or sent as functions.
pub fn validate_tools(req: &UnifiedRequest, target: Protocol) -> Result<(), DriverError> {
    for tool in req.tools.as_deref().unwrap_or_default() {
        let ty = tool
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        if ty == "function" && tool.get("function").is_some() {
            continue;
        }
        if matches!(ty, "web_search" | "google_search") {
            // Search restrictions cannot be discarded while pretending the search was equivalent.
            if tool
                .as_object()
                .is_some_and(|o| o.keys().any(|k| !matches!(k.as_str(), "type")))
            {
                return Err(unsupported(target, "configured hosted search tool"));
            }
            continue;
        }
        // UNQUADSEPTIUM_V1 B-T3:code-execution 族按方言映射(不再一律拒);
        // 配置位不可跨方言承载(与 search 同纪律),其余 server tool 维持精确拒绝。
        if is_code_execution_tool(ty) {
            let configured = tool.as_object().is_some_and(|o| {
                o.iter().any(|(k, v)| match k.as_str() {
                    "type" | "name" => false,
                    "configuration" => v.as_object().is_some_and(|c| !c.is_empty()),
                    _ => true,
                })
            });
            if configured {
                return Err(unsupported(target, "configured hosted code-execution tool"));
            }
            continue;
        }
        return Err(unsupported(target, &format!("server tool `{ty}`")));
    }
    if let Some(choice) = &req.tool_choice {
        if choice.is_object()
            && !matches!(choice.get("type").and_then(Value::as_str), Some("function"))
        {
            // Responses can force the generic hosted search, other targets cannot.
            if target != Protocol::OpenAiResponses
                || !matches!(
                    choice.get("type").and_then(Value::as_str),
                    Some("web_search" | "google_search")
                )
            {
                return Err(unsupported(target, "server tool choice"));
            }
        }
    }
    Ok(())
}

/// A JSON tool result remains data; rich content is converted as parts, never JSON prose.
pub fn text_tool_result(value: &Value, target: Protocol) -> Result<String, DriverError> {
    match value {
        Value::String(s) => Ok(s.clone()),
        Value::Null => Ok(String::new()),
        Value::Array(parts) => {
            let mut text = String::new();
            for part in parts {
                if !matches!(
                    part.get("type").and_then(Value::as_str),
                    Some("text" | "input_text")
                ) {
                    return Err(unsupported(target, "non-text tool result"));
                }
                let s = part.get("text").and_then(Value::as_str).ok_or_else(|| {
                    DriverError::BuildRequest("tool result text must be a string".into())
                })?;
                text.push_str(s);
            }
            Ok(text)
        }
        other => Ok(other.to_string()),
    }
}

/// Native count endpoints require a non-negative exact u32, including a legitimate zero.
pub fn parse_token_count(value: &Value, field: &str) -> Result<u32, DriverError> {
    value
        .get(field)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| {
            DriverError::ParseResponse(format!(
                "invalid or missing {field} in token count response"
            ))
        })
}

/// Only Anthropic's user_id metadata has a compatible identity mapping to other wires.
pub fn anthropic_user(metadata: Option<&Value>) -> Option<String> {
    metadata?.get("user_id")?.as_str().map(str::to_string)
}

/// Anthropic accepts user_id, not OpenAI's arbitrary metadata map.
pub fn anthropic_metadata(req: &UnifiedRequest) -> Option<Value> {
    req.metadata
        .as_ref()
        .and_then(|md| md.get("user_id"))
        .filter(|id| id.is_string())
        .map(|id| json!({"user_id": id}))
}
