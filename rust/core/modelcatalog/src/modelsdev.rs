//! models.dev 解析(PLATINUM_V2 D3/D4)。
//!
//! 形状:`{ providerId: { api?, models: { modelId: { id, name, release_date,
//! cost: { input, output, cache_read, cache_write }, limit: { context, output },
//! modalities: { input[], output[] }, reasoning, reasoning_options[{type,values}],
//! canonical_model_id, status } } } }`。
//!
//! 只认形状,不认厂商;厂商/家族由 [`ModelIdentity`] 单源解析。

use hermes_core_ai_lexicon::modelidentity::ModelIdentity;
use serde_json::Value;

use super::{is_text_model, CatalogRecord};

/// 一条 models.dev 价格(每 token USD;调用方换算 micro-USD/1M)。
#[derive(Debug, Clone, PartialEq)]
pub struct ModelsDevPrice {
    pub model_id: String,
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
    pub release_date: Option<String>,
}

fn positive(value: Option<&Value>) -> Option<f64> {
    let f = match value? {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    (f.is_finite() && f >= 0.0).then_some(f)
}

fn string_list(value: Option<&Value>) -> Option<Vec<String>> {
    let arr = value?.as_array()?;
    let out: Vec<String> = arr
        .iter()
        .filter_map(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    (!out.is_empty()).then_some(out)
}

fn reasoning_efforts(model: &Value) -> Option<Vec<String>> {
    let arr = model.get("reasoning_options")?.as_array()?;
    let mut out: Vec<String> = arr
        .iter()
        .filter(|o| o.get("type").and_then(Value::as_str) == Some("effort"))
        .flat_map(|o| {
            o.get("values")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|v| v.as_str().map(|s| s.trim().to_ascii_lowercase()))
        .filter(|s| !s.is_empty())
        .collect();
    out.sort();
    out.dedup();
    (!out.is_empty()).then_some(out)
}

/// per-token USD → micro-USD/1M 整数(TG05 `PriceUnit::PerToken` ×1e12 同律;
/// 半进位;负值/非有限 = None)。models.dev `cost.*` 是每 token USD。
fn ref_price_micros(v: Option<f64>) -> Option<i64> {
    v.map(|f| (f * 1e12).round() as i64).filter(|n| *n >= 0)
}

fn model_display_name(model: &Value, id: &str) -> String {
    model
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(id)
        .to_string()
}

/// 价格条目(仅供 `price_sync`;按 release_date 新→旧、名称升序稳定排序)。
pub fn parse_prices(body: &Value) -> Vec<ModelsDevPrice> {
    let Some(providers) = body.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for provider in providers.values() {
        let Some(models) = provider.get("models").and_then(Value::as_object) else {
            continue;
        };
        for (id, model) in models {
            if model.get("status").and_then(Value::as_str) == Some("deprecated") {
                continue;
            }
            let outputs = string_list(model.pointer("/modalities/output"));
            if !is_text_model(
                id,
                model.get("name").and_then(Value::as_str),
                outputs.as_deref(),
            ) {
                continue;
            }
            let cost = model.get("cost");
            let input = positive(cost.and_then(|c| c.get("input")));
            let output = positive(cost.and_then(|c| c.get("output")));
            if input.is_none() && output.is_none() {
                continue;
            }
            out.push(ModelsDevPrice {
                model_id: id.clone(),
                input,
                output,
                cache_read: positive(cost.and_then(|c| c.get("cache_read"))),
                cache_write: positive(cost.and_then(|c| c.get("cache_write"))),
                release_date: model
                    .get("release_date")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            });
        }
    }
    out.sort_by(|a, b| {
        b.release_date
            .as_deref()
            .unwrap_or("")
            .cmp(a.release_date.as_deref().unwrap_or(""))
            .then_with(|| a.model_id.cmp(&b.model_id))
    });
    out
}

/// 模型事实条目(供 D4;不筛文本模型,仅标记 deprecated)。
pub fn parse_metadata(body: &Value, fetched_at: i64, source_priority: i64) -> Vec<CatalogRecord> {
    let Some(providers) = body.as_object() else {
        return Vec::new();
    };
    let mut out: Vec<CatalogRecord> = Vec::new();
    for (provider_id, provider) in providers {
        let Some(models) = provider.get("models").and_then(Value::as_object) else {
            continue;
        };
        for (id, model) in models {
            let canonical = model
                .get("canonical_model_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let identity = ModelIdentity::resolve_with_canonical(id, canonical);
            let mut rec = CatalogRecord::from_identity(
                &identity,
                "models_dev",
                Some(provider_id.clone()),
                source_priority,
                fetched_at,
            );
            rec.display_name = model_display_name(model, id);
            rec.context_window = model
                .pointer("/limit/context")
                .and_then(Value::as_i64)
                .filter(|n| *n > 0);
            rec.max_output_tokens = model
                .pointer("/limit/output")
                .and_then(Value::as_i64)
                .filter(|n| *n > 0);
            rec.input_modalities = string_list(model.pointer("/modalities/input"));
            rec.output_modalities = string_list(model.pointer("/modalities/output"));
            rec.reasoning = model.get("reasoning").and_then(Value::as_bool);
            rec.reasoning_efforts = reasoning_efforts(model);
            rec.release_date = model
                .get("release_date")
                .and_then(Value::as_str)
                .map(str::to_string);
            rec.deprecated = model.get("status").and_then(Value::as_str) == Some("deprecated");
            // External cost values are reference facts; missing values stay unknown.
            let cost = model.get("cost");
            rec.ref_input_price = ref_price_micros(positive(cost.and_then(|c| c.get("input"))));
            rec.ref_output_price = ref_price_micros(positive(cost.and_then(|c| c.get("output"))));
            rec.ref_cache_read_price =
                ref_price_micros(positive(cost.and_then(|c| c.get("cache_read"))));
            rec.ref_cache_write_price =
                ref_price_micros(positive(cost.and_then(|c| c.get("cache_write"))));
            rec.confidence = if canonical.is_some() { 60 } else { 80 };
            out.push(rec);
        }
    }
    // 同名模型多家供应商声明:保留字段更全者;并列保留先出现(provider 键序稳定)。
    let mut by_id: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut deduped: Vec<CatalogRecord> = Vec::new();
    for rec in out {
        match by_id.get(&rec.normalized_id).copied() {
            Some(idx) => {
                if rec.field_count() > deduped[idx].field_count() {
                    deduped[idx] = rec;
                }
            }
            None => {
                by_id.insert(rec.normalized_id.clone(), deduped.len());
                deduped.push(rec);
            }
        }
    }
    deduped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        serde_json::json!({
            "anthropic": {
                "id": "anthropic",
                "api": "https://api.anthropic.com",
                "models": {
                    "claude-sonnet-4-5": {
                        "id": "claude-sonnet-4-5",
                        "name": "Claude Sonnet 4.5",
                        "release_date": "2026-01-15",
                        "cost": {"input": 0.000003, "output": 0.000015,
                                 "cache_read": 0.0000003, "cache_write": 0.00000375},
                        "limit": {"context": 200000, "output": 64000},
                        "modalities": {"input": ["text", "image"], "output": ["text"]},
                        "reasoning": true,
                        "reasoning_options": [{"type": "effort", "values": ["low", "high"]}]
                    },
                    "claude-old": {"status": "deprecated", "cost": {"input": 1.0, "output": 2.0}},
                    "text-embedding-3": {"cost": {"input": 0.00000002}},
                    "gpt-image-1": {"cost": {"input": 0.00001}, "modalities": {"output": ["image"]}}
                }
            },
            "openai": {
                "models": {
                    "gpt-4o": {
                        "id": "gpt-4o",
                        "name": "GPT-4o",
                        "cost": {"input": 0.0000025, "output": 0.00001},
                        "limit": {"context": 128000, "output": 16384},
                        "modalities": {"input": ["text", "image"], "output": ["text"]}
                    }
                }
            }
        })
    }

    #[test]
    fn parse_prices_filters_deprecated_and_non_text() {
        let prices = parse_prices(&sample());
        let ids: Vec<&str> = prices.iter().map(|p| p.model_id.as_str()).collect();
        assert!(ids.contains(&"claude-sonnet-4-5"));
        assert!(ids.contains(&"gpt-4o"));
        assert!(!ids.contains(&"claude-old"));
        assert!(!ids.contains(&"text-embedding-3"));
        assert!(!ids.contains(&"gpt-image-1"));
        let c = prices
            .iter()
            .find(|p| p.model_id == "claude-sonnet-4-5")
            .unwrap();
        assert_eq!(c.cache_write, Some(0.00000375));
    }

    /// ROENTGENIUM TG08(AC-12):cost 参考价摄入契约 —— per-token USD ×1e12
    /// 精确换算(0.000003 USD/token = 3 USD/1M = 3_000_000 micro-USD/1M);
    /// 缺 cost 子键 = None 不猜;deprecated 行保留参考价(元数据腿不筛)。
    #[test]
    fn parse_metadata_ingests_reference_prices() {
        let recs = parse_metadata(&sample(), 1000, 100);
        let c = recs
            .iter()
            .find(|r| r.normalized_id == "claude-sonnet-4-5")
            .unwrap();
        assert_eq!(
            c.ref_input_price,
            Some(3_000_000),
            "input 0.000003 USD/token"
        );
        assert_eq!(c.ref_output_price, Some(15_000_000), "output 0.000015");
        assert_eq!(
            c.ref_cache_read_price,
            Some(300_000),
            "cache_read 0.0000003"
        );
        assert_eq!(
            c.ref_cache_write_price,
            Some(3_750_000),
            "cache_write 0.00000375"
        );
        // 无 cost 的模型(gpt-image-1 只有 input)—— 未声明 = None 不回落
        let gpt = recs.iter().find(|r| r.normalized_id == "gpt-4o").unwrap();
        assert!(gpt.ref_input_price.is_some() && gpt.ref_output_price.is_some());
    }

    #[test]
    fn parse_metadata_preserves_all_fields() {
        let recs = parse_metadata(&sample(), 1000, 100);
        let c = recs
            .iter()
            .find(|r| r.normalized_id == "claude-sonnet-4-5")
            .unwrap();
        assert_eq!(c.context_window, Some(200_000));
        assert_eq!(c.max_output_tokens, Some(64_000));
        assert_eq!(
            c.input_modalities.as_deref(),
            Some(&["text".to_string(), "image".to_string()][..])
        );
        assert_eq!(c.reasoning, Some(true));
        assert_eq!(
            c.reasoning_efforts.as_deref(),
            Some(&["high".to_string(), "low".to_string()][..])
        );
        assert_eq!(c.source_priority, 100);
        assert!(!c.deprecated);
    }

    #[test]
    fn deprecation_is_recorded_not_dropped_in_metadata() {
        let recs = parse_metadata(&sample(), 1000, 100);
        let old = recs
            .iter()
            .find(|r| r.normalized_id == "claude-old")
            .unwrap();
        assert!(old.deprecated);
    }
}
