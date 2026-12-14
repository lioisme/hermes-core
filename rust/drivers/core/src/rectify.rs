//! 请求/响应整流器(PLATINUM_V2 D8;ADR-PT-11)。
//!
//! 三条纪律:
//! 1. **纯函数**:无 I/O、无时钟、无全局态 —— 整流只改数据形状,成败由调用方决定;
//! 2. **可逐项回滚**:每项由调用方按 settings 开关选择是否调用(签名/预算/媒体/
//!    私有参数默认开;内联思考剥离/迟到参数修复默认开且幂等);
//! 3. **零模型名分支**:整流按形状判定,不按模型/厂商名。

use serde_json::{Map, Value};

/// 递归剥离客户端私有参数(键以 `_` 开头),保留白名单与 JSON Schema 名字面。
///
/// 为什么不是简单 `retain`:JSON Schema 的 `properties` / `patternProperties` /
/// `definitions` / `$defs` **直接子键是用户定义的名字**,`_foo` 属性必须保留;
/// 这些名字的**值**仍是普通对象,里面以 `_` 开头的键才按私有参数处理。
///
/// 返回移除的键数量(观测/日志用)。
pub fn filter_private_params(value: &mut Value, whitelist: &[&str]) -> usize {
    fn walk(v: &mut Value, whitelist: &[&str], child_keys_are_names: bool, removed: &mut usize) {
        match v {
            Value::Object(map) => walk_object(map, whitelist, child_keys_are_names, removed),
            Value::Array(items) => {
                for item in items {
                    walk(item, whitelist, false, removed);
                }
            }
            _ => {}
        }
    }

    fn walk_object(
        map: &mut Map<String, Value>,
        whitelist: &[&str],
        keys_are_names: bool,
        removed: &mut usize,
    ) {
        let keys: Vec<String> = map.keys().cloned().collect();
        for key in keys {
            let schema_name_map = matches!(
                key.as_str(),
                "properties" | "patternProperties" | "definitions" | "$defs"
            );
            // 本层对象的键是否为用户定义名(仅 schema 名字面对象的直接子键)。
            if key.starts_with('_') && !keys_are_names && !whitelist.iter().any(|w| *w == key) {
                map.remove(&key);
                *removed += 1;
                continue;
            }
            if let Some(child) = map.get_mut(&key) {
                // 进入 schema 名字面对象时,其直接子键受保护;其余递归恢复普通语义。
                walk(child, whitelist, schema_name_map, removed);
            }
        }
    }

    let mut removed = 0;
    walk(value, whitelist, false, &mut removed);
    removed
}

/// 剥离正文开头的内联思考块(`<think>…</think>` / `<thinking>…</thinking>`)。
///
/// 只处理**开头**一个块(cc-switch 同口径):`None` = 无块,原文逐字节返回;
/// 未闭合 = 不吞(宁可不剥离,也不丢用户正文)。返回值 = (思考文本, 剩余正文)。
pub fn split_leading_think_block(text: &str) -> (Option<String>, String) {
    let start = text.len() - text.trim_start().len();
    let rest = &text[start..];
    for (open, close) in [("<think>", "</think>"), ("<thinking>", "</thinking>")] {
        let Some(after_open) = rest.strip_prefix(open) else {
            continue;
        };
        let Some(end) = after_open.find(close) else {
            return (None, text.to_string());
        };
        let reasoning = after_open[..end].trim().to_string();
        let body = after_open[end + close.len()..]
            .trim_start_matches(['\r', '\n'])
            .to_string();
        return (Some(reasoning), body);
    }
    (None, text.to_string())
}

/// 迟到/空工具参数修复:终帧 `arguments` 为空或缺失时,回放已累积的增量。
///
/// 只在**参数分片已到达**时生效(`deltas` 非空);否则原样返回空串,让上游
/// 的非法参数错误如实上抛(不伪造 `{}` = 不改变语义)。
pub fn repair_tool_arguments(deltas: &[String], done: Option<&str>) -> String {
    if let Some(done) = done.filter(|d| !d.trim().is_empty()) {
        return done.to_string();
    }
    deltas.join("")
}

// ─── D8 其余整流器(纯函数;调用侧按 settings 开关选择是否使用)──────────────

/// 思考签名拒绝判定(Anthropic 兼容上游的 400 文本族;大小写不敏感)。
///
/// 只认**签名/思考块结构**类拒绝 —— 不把一般的 "invalid request" 当签名问题
/// (那是参数错误的万能兜底,盲目剥离思考块会掩盖真实故障)。
pub fn is_thinking_signature_rejection(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    [
        "thinking signature",
        "signature is not valid",
        "signature: field required",
        "signature",
        "must start with a thinking block",
        "expected thinking",
        "redacted_thinking",
        "blocks cannot be modified",
    ]
    .iter()
    .any(|needle| m.contains(needle))
        && (m.contains("thinking") || m.contains("signature"))
}

/// 剥除所有 thinking / redacted_thinking 块与其它块上的 `signature` 字段。
///
/// 递归遍历 messages/content,返回移除的块数。仅用于**签名拒绝后的一次同腿重试**
/// (ADR-PT-11:后验整流,不预先改写)。
pub fn strip_thinking_signatures(value: &mut Value) -> usize {
    fn walk(v: &mut Value, removed: &mut usize) {
        match v {
            Value::Object(map) => {
                map.remove("signature");
                if matches!(
                    map.get("type").and_then(Value::as_str),
                    Some("thinking" | "redacted_thinking")
                ) {
                    *removed += 1;
                    *v = Value::Null;
                    return;
                }
                for child in map.values_mut() {
                    walk(child, removed);
                }
            }
            Value::Array(items) => {
                for item in items.iter_mut() {
                    walk(item, removed);
                }
            }
            _ => {}
        }
    }
    let mut removed = 0;
    walk(value, &mut removed);
    removed
}

/// T11 上限明示（协议固有整流，不改实现）：上游拒绝过小预算/总量后，
/// 本函数把 `budget_tokens` 抬至 32000、`max_tokens` 抬至 64000——即
/// 客户端声明的低上限会被静默抬高到该天花板；`adaptive` 不动。
/// 调用时机在上游报错后的重试链，台账以决策项留痕（网关侧）。
/// 思考预算整流(Anthropic `budget_tokens` 与 `max_tokens` 的最低约束)。
///
/// 上游拒绝 `budget_tokens < 1024` 或 `max_tokens < budget + 1` 时:把
/// `thinking.budget_tokens` 抬到 32000、`max_tokens` 抬到 64000(仅在缺失或过小时)。
/// `adaptive` 模式不动(上游自管预算)。返回是否发生修改。
pub const RECTIFY_THINKING_BUDGET: i64 = 32_000;
pub const RECTIFY_MAX_TOKENS: i64 = 64_000;

pub fn rectify_thinking_budget(body: &mut Value) -> bool {
    let Some(obj) = body.as_object_mut() else {
        return false;
    };
    if obj
        .get("thinking")
        .and_then(|t| t.get("type"))
        .and_then(Value::as_str)
        == Some("adaptive")
    {
        return false;
    }
    let thinking = obj
        .entry("thinking")
        .or_insert_with(|| serde_json::json!({"type": "enabled"}));
    if !thinking.is_object() {
        return false;
    }
    let budget = thinking
        .get("budget_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let mut changed = false;
    if budget < 1024 {
        thinking["type"] = Value::String("enabled".into());
        thinking["budget_tokens"] = Value::from(RECTIFY_THINKING_BUDGET);
        changed = true;
    }
    let max_tokens = obj.get("max_tokens").and_then(Value::as_i64).unwrap_or(0);
    if max_tokens < RECTIFY_THINKING_BUDGET + 1 {
        obj.insert("max_tokens".into(), Value::from(RECTIFY_MAX_TOKENS));
        changed = true;
    }
    changed
}

/// 媒体降级(声明 text-only 的腿):把图片 part 替换为文本标记,保留其余结构。
///
/// 只改 `image`/`input_image`/`image_url` 三形态;`cache_control` 等旁挂字段随
/// 替换后的文本 part 保留(与 cc-switch 同语义)。返回替换数。
pub fn degrade_media_to_text(value: &mut Value, marker: &str) -> usize {
    fn walk(v: &mut Value, marker: &str, n: &mut usize) {
        match v {
            Value::Array(items) => {
                for item in items.iter_mut() {
                    walk(item, marker, n);
                }
            }
            Value::Object(map) => {
                let is_media = matches!(
                    map.get("type").and_then(Value::as_str),
                    Some("image" | "input_image" | "image_url")
                ) || map.contains_key("image_url");
                if is_media {
                    let cache_control = map.get("cache_control").cloned();
                    map.clear();
                    map.insert("type".into(), Value::String("text".into()));
                    map.insert("text".into(), Value::String(marker.into()));
                    if let Some(cc) = cache_control {
                        map.insert("cache_control".into(), cc);
                    }
                    *n += 1;
                    return;
                }
                for child in map.values_mut() {
                    walk(child, marker, n);
                }
            }
            _ => {}
        }
    }
    let mut n = 0;
    walk(value, marker, &mut n);
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_params_are_removed_but_schema_names_survive() {
        let mut v = serde_json::json!({
            "_trace": 1,
            "model": "m",
            "_meta": {"_inner": true, "ok": 1},
            "tools": [{
                "type": "function",
                "function": {
                    "name": "f",
                    "_private": 2,
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "_user_field": {"type": "string"},
                            "normal": {"_nested_private": 3, "type": "string"}
                        },
                        "$defs": {"_Def": {"type": "object"}}
                    }
                }
            }]
        });
        let removed = filter_private_params(&mut v, &["_allow"]);
        assert_eq!(
            removed, 4,
            "顶层/嵌套/函数对象的私有键全部剥离(整对象删除不再计子键)"
        );
        assert!(v.get("_trace").is_none());
        assert!(v.pointer("/tools/0/function/_private").is_none());
        assert!(
            v.pointer("/tools/0/function/parameters/properties/_user_field")
                .is_some(),
            "schema 名字面必须保留"
        );
        assert!(
            v.pointer("/tools/0/function/parameters/$defs/_Def")
                .is_some(),
            "$defs 名字面必须保留"
        );
        assert!(
            v.pointer("/tools/0/function/parameters/properties/normal/_nested_private")
                .is_none(),
            "schema 值内部的私有参数仍剥离"
        );
    }

    #[test]
    fn whitelisted_private_param_survives() {
        let mut v = serde_json::json!({"_allow": 1, "_drop": 2});
        assert_eq!(filter_private_params(&mut v, &["_allow"]), 1);
        assert_eq!(v["_allow"], 1);
        assert!(v.get("_drop").is_none());
    }

    #[test]
    fn leading_think_block_is_split() {
        let (r, body) = split_leading_think_block("<think>plan</think>\n\n答案");
        assert_eq!(r.as_deref(), Some("plan"));
        assert_eq!(body, "答案");

        let (r, body) = split_leading_think_block("  <thinking>a\nb</thinking>正文");
        assert_eq!(r.as_deref(), Some("a\nb"));
        assert_eq!(body, "正文");

        let (r, body) = split_leading_think_block("普通正文 <think>x</think>");
        assert!(r.is_none(), "非开头块不剥离");
        assert_eq!(body, "普通正文 <think>x</think>");

        let (r, body) = split_leading_think_block("<think>未闭合");
        assert!(r.is_none());
        assert_eq!(body, "<think>未闭合");
    }

    #[test]
    fn thinking_rectifiers_are_shape_based() {
        assert!(is_thinking_signature_rejection(
            "messages.1.content.0: Thinking signature is not valid"
        ));
        assert!(!is_thinking_signature_rejection("temperature must be <= 2"));

        let mut v = serde_json::json!({"messages": [{"role": "assistant", "content": [
            {"type": "thinking", "thinking": "x", "signature": "bad"},
            {"type": "text", "text": "ok", "signature": "stray"}
        ]}]});
        assert_eq!(strip_thinking_signatures(&mut v), 1);
        assert!(v.pointer("/messages/0/content/0").unwrap().is_null());
        assert!(v.pointer("/messages/0/content/1/signature").is_none());

        let mut body = serde_json::json!({"max_tokens": 512, "thinking": {"type": "enabled"}});
        assert!(rectify_thinking_budget(&mut body));
        assert_eq!(body["thinking"]["budget_tokens"], RECTIFY_THINKING_BUDGET);
        assert_eq!(body["max_tokens"], RECTIFY_MAX_TOKENS);
        let mut adaptive = serde_json::json!({"thinking": {"type": "adaptive"}});
        assert!(!rectify_thinking_budget(&mut adaptive));
    }

    #[test]
    fn media_degrade_replaces_image_parts_and_keeps_cache_control() {
        let mut v = serde_json::json!({"content": [
            {"type": "image_url", "image_url": {"url": "x"}, "cache_control": {"type": "ephemeral"}},
            {"type": "text", "text": "keep"}
        ]});
        assert_eq!(degrade_media_to_text(&mut v, "[Unsupported Image]"), 1);
        assert_eq!(v["content"][0]["type"], "text");
        assert_eq!(v["content"][0]["text"], "[Unsupported Image]");
        assert_eq!(v["content"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(v["content"][1]["text"], "keep");
    }

    #[test]
    fn late_tool_arguments_use_deltas_only_when_done_empty() {
        let deltas = vec!["{\"a\":".to_string(), "1}".to_string()];
        assert_eq!(repair_tool_arguments(&deltas, Some("")), "{\"a\":1}");
        assert_eq!(repair_tool_arguments(&deltas, None), "{\"a\":1}");
        assert_eq!(
            repair_tool_arguments(&deltas, Some("{\"a\":2}")),
            "{\"a\":2}"
        );
        assert_eq!(repair_tool_arguments(&[], None), "");
    }
}
