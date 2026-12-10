//! Provider `/models` 目录解析(PLATINUM_V2 D4)。
//!
//! 上游兼容形态很多,本模块只取**显式声明**的元数据:
//! `data[]` / `models[]` / 裸数组 / 对象字典;`id|slug|model|name` 为键;
//! context / max output / modalities / reasoning 各自接受常见字段名。
//! 缺字段 = NULL,**不猜**;不认识的形状跳过而非报错(目录是便捷面)。

use hermes_core_ai_lexicon::modelidentity::ModelIdentity;
use serde_json::Value;

use crate::record::CatalogRecord;

fn str_of<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| {
        v.get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    })
}

fn at_path<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    if key.contains('.') {
        v.pointer(&format!("/{}", key.replace('.', "/")))
    } else {
        v.get(key)
    }
}

fn num_of(v: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| {
        let node = at_path(v, k);
        node.and_then(Value::as_i64).filter(|n| *n > 0).or_else(|| {
            node.and_then(Value::as_str)
                .and_then(|s| s.trim().parse::<i64>().ok())
                .filter(|n| *n > 0)
        })
    })
}

fn list_at(v: &Value, keys: &[&str]) -> Option<Vec<String>> {
    for k in keys {
        let Some(value) = at_path(v, k) else {
            continue;
        };
        let Some(arr) = value.as_array() else {
            continue;
        };
        let out: Vec<String> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        if !out.is_empty() {
            return Some(out);
        }
    }
    None
}

fn bool_of(v: &Value, keys: &[&str]) -> Option<bool> {
    keys.iter()
        .find_map(|k| at_path(v, k).and_then(Value::as_bool))
}

/// 参考价字段(per-token USD 浮点常见形;micro-USD/1M 归一,TG05 PerToken ×1e12)。
fn ref_price(v: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| {
        let node = at_path(v, k)?;
        let f = node
            .as_f64()
            .or_else(|| node.as_str().and_then(|s| s.trim().parse::<f64>().ok()))?;
        if !f.is_finite() || f < 0.0 {
            return None;
        }
        Some((f * 1e12).round() as i64)
    })
}

fn entries(body: &Value) -> Vec<(Option<&str>, &Value)> {
    if let Some(arr) = body.get("data").and_then(Value::as_array) {
        return arr.iter().map(|v| (None, v)).collect();
    }
    if let Some(arr) = body.get("models").and_then(Value::as_array) {
        return arr.iter().map(|v| (None, v)).collect();
    }
    if let Some(arr) = body.as_array() {
        return arr.iter().map(|v| (None, v)).collect();
    }
    if let Some(map) = body.as_object() {
        // 对象字典:键即 id;值必须是对象(避免把 `{"object":"list"}` 误当目录)。
        return map
            .iter()
            .filter_map(|(k, v)| v.is_object().then_some((Some(k.as_str()), v)))
            .collect();
    }
    Vec::new()
}

/// 解析 provider 目录体。`source_ref` = 渠道/端点标识(审计用)。
pub fn parse(
    body: &Value,
    fetched_at: i64,
    source_priority: i64,
    source_ref: Option<String>,
) -> Vec<CatalogRecord> {
    let mut out = Vec::new();
    for (map_key, item) in entries(body) {
        let Some(id) = str_of(
            item,
            &["id", "slug", "model", "model_id", "name", "modelId"],
        )
        .or(map_key) else {
            continue;
        };
        let canonical = str_of(item, &["canonical_model_id", "canonicalModelId"]);
        let identity = ModelIdentity::resolve_with_canonical(id, canonical);
        let mut rec = CatalogRecord::from_identity(
            &identity,
            "provider_models",
            source_ref.clone(),
            source_priority,
            fetched_at,
        );
        rec.display_name = str_of(item, &["name", "display_name", "displayName"])
            .unwrap_or(id)
            .to_string();
        rec.context_window = num_of(
            item,
            &[
                "context_length",
                "context_window",
                "max_context_length",
                "max_model_len",
                "limit.context",
            ],
        );
        rec.max_output_tokens = num_of(
            item,
            &[
                "max_output_tokens",
                "max_tokens",
                "max_completion_tokens",
                "limit.output",
            ],
        );
        // Reference prices accept common source shapes; missing values stay unknown.
        rec.ref_input_price = ref_price(
            item,
            &["pricing.prompt", "cost.input", "input_cost_per_token"],
        );
        rec.ref_output_price = ref_price(
            item,
            &["pricing.completion", "cost.output", "output_cost_per_token"],
        );
        rec.input_modalities = list_at(
            item,
            &[
                "architecture.input_modalities",
                "modalities.input",
                "input_modalities",
                "input",
            ],
        );
        rec.output_modalities = list_at(
            item,
            &[
                "architecture.output_modalities",
                "modalities.output",
                "output_modalities",
            ],
        );
        // `supports_vision` 是单向事实:true 补 image,false 不推导 text-only(宁缺毋造)。
        if rec
            .input_modalities
            .as_ref()
            .is_none_or(|m| !m.iter().any(|x| x == "image"))
            && bool_of(item, &["supports_vision", "supportsImage", "vision"]).unwrap_or(false)
        {
            let mut m = rec
                .input_modalities
                .take()
                .unwrap_or_else(|| vec!["text".into()]);
            m.push("image".into());
            m.sort();
            m.dedup();
            rec.input_modalities = Some(m);
        }
        rec.reasoning = bool_of(
            item,
            &[
                "reasoning",
                "supports_reasoning",
                "capabilities.reasoning",
                "supportsReasoning",
            ],
        );
        rec.reasoning_efforts = list_at(
            item,
            &[
                "reasoning_efforts",
                "reasoningEfforts",
                "reasoningLevels",
                "supported_reasoning_levels",
            ],
        );
        rec.release_date =
            str_of(item, &["release_date", "releaseDate", "created_at"]).map(str::to_string);
        rec.deprecated = matches!(
            str_of(item, &["status", "state"]),
            Some("deprecated" | "retired" | "disabled")
        );
        rec.confidence = 50;
        out.push(rec);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_data_and_common_metadata() {
        let body = serde_json::json!({
            "object": "list",
            "data": [{
                "id": "claude-sonnet-4-5",
                "name": "Claude Sonnet 4.5",
                "context_length": 200000,
                "max_output_tokens": 64000,
                "architecture": {"input_modalities": ["text", "image"],
                                 "output_modalities": ["text"]},
                "reasoning": true,
                "reasoning_efforts": ["low", "high"]
            }]
        });
        let recs = parse(&body, 1, 50, Some("ch1".into()));
        assert_eq!(recs.len(), 1);
        let r = &recs[0];
        assert_eq!(r.normalized_id, "claude-sonnet-4-5");
        assert_eq!(r.context_window, Some(200_000));
        assert_eq!(r.max_output_tokens, Some(64_000));
        assert_eq!(r.reasoning, Some(true));
        assert_eq!(
            r.input_modalities.as_deref(),
            Some(&["text".to_string(), "image".to_string()][..])
        );
    }

    #[test]
    fn tolerates_models_slug_and_object_map() {
        let body = serde_json::json!({
            "models": [{"slug": "glm-4.7", "context_window": "200000"}]
        });
        let recs = parse(&body, 1, 50, None);
        assert_eq!(recs[0].normalized_id, "glm-4-7");
        assert_eq!(recs[0].context_window, Some(200_000));
        let body = serde_json::json!({
            "gpt-4o": {"context_window": 128000},
            "bad": 3
        });
        let recs = parse(&body, 1, 50, None);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].normalized_id, "gpt-4o");
    }

    #[test]
    fn missing_fields_stay_null() {
        let body = serde_json::json!({"data": [{"id": "mystery-model"}]});
        let recs = parse(&body, 1, 50, None);
        assert_eq!(recs[0].context_window, None);
        assert_eq!(recs[0].max_output_tokens, None);
        assert_eq!(recs[0].input_modalities, None);
        assert_eq!(recs[0].reasoning, None);
    }
}
