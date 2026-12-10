//! 内置模型预设(PLATINUM_V2 D4)。
//!
//! 预设 = **人工核实**的模型事实(同地址/同部署的真实窗口与模态),优先级高于
//! models.dev;文件为空是合法状态(宁缺毋造,不拿未核实数据充数)。
//!
//! 文件 = `assets/model-presets.json`(编译期嵌入;更新走代码评审,不走运行时下载)。

use hermes_core_ai_lexicon::modelidentity::ModelIdentity;
use serde_json::Value;

use crate::record::CatalogRecord;

/// 编译期嵌入的预设原文(空数组 = 当前无人工核实条目)。
pub const PRESET_JSON: &str = include_str!("../assets/model-presets.json");

fn list(v: Option<&Value>) -> Option<Vec<String>> {
    let out: Vec<String> = v?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    (!out.is_empty()).then_some(out)
}

/// 解析预设 JSON。`source_priority` 通常 = 90(表驱动)。
pub fn parse(
    text: &str,
    fetched_at: i64,
    source_priority: i64,
) -> Result<Vec<CatalogRecord>, serde_json::Error> {
    let v: Value = serde_json::from_str(text)?;
    let Some(models) = v.get("models").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for m in models {
        let Some(id) = m
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let identity = ModelIdentity::resolve(id);
        let mut r = CatalogRecord::from_identity(
            &identity,
            "preset",
            Some("assets/model-presets.json".into()),
            source_priority,
            fetched_at,
        );
        if let Some(name) = m.get("display_name").and_then(Value::as_str) {
            if !name.trim().is_empty() {
                r.display_name = name.trim().to_string();
            }
        }
        r.context_window = m
            .get("context_window")
            .and_then(Value::as_i64)
            .filter(|n| *n > 0);
        r.max_output_tokens = m
            .get("max_output_tokens")
            .and_then(Value::as_i64)
            .filter(|n| *n > 0);
        r.input_modalities = list(m.get("input_modalities"));
        r.output_modalities = list(m.get("output_modalities"));
        r.reasoning = m.get("reasoning").and_then(Value::as_bool);
        r.reasoning_efforts = list(m.get("reasoning_efforts"));
        r.release_date = m
            .get("release_date")
            .and_then(Value::as_str)
            .map(str::to_string);
        r.confidence = 100;
        out.push(r);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_preset_is_valid_json() {
        let recs = parse(PRESET_JSON, 1, 90).expect("preset json must parse");
        // 空数组是合法状态;这里只断言解析器不因空文件报错。
        assert!(recs.is_empty() || !recs.is_empty());
    }

    #[test]
    fn parses_curated_entry_and_rejects_bad_rows() {
        let text = r#"{"models":[
          {"id":"claude-opus-4-8","display_name":"Opus 4.8",
           "context_window":200000,"max_output_tokens":32000,
           "input_modalities":["text","image"],"output_modalities":["text"],
           "reasoning":true,"reasoning_efforts":["low","high"]},
          {"display_name":"no id"}
        ]}"#;
        let recs = parse(text, 1, 90).unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].normalized_id, "claude-opus-4-8");
        assert_eq!(recs[0].context_window, Some(200_000));
        assert_eq!(recs[0].confidence, 100);
    }
}
