//! Normalized model facts and identity helpers for external sources.

use hermes_core_ai_lexicon::modelidentity::{ModelFamily, ModelIdentity};
pub struct CatalogRecord {
    pub normalized_id: String,
    /// 权威原厂 id 的归一形
    pub canonical_id: Option<String>,
    pub display_name: String,
    pub vendor_key: String,
    pub family_key: Option<String>,
    pub context_window: Option<i64>,
    pub max_output_tokens: Option<i64>,
    pub input_modalities: Option<Vec<String>>,
    pub output_modalities: Option<Vec<String>>,
    pub reasoning: Option<bool>,
    pub reasoning_efforts: Option<Vec<String>>,
    pub release_date: Option<String>,
    pub deprecated: bool,
    pub source: String,
    pub source_ref: Option<String>,
    pub source_priority: i64,
    pub confidence: i64,
    pub fetched_at: i64,
    /// External reference rates in micro-USD per million tokens; None = not declared.
    pub ref_input_price: Option<i64>,
    pub ref_output_price: Option<i64>,
    pub ref_cache_read_price: Option<i64>,
    pub ref_cache_write_price: Option<i64>,
}

impl CatalogRecord {
    /// 从 (raw id, 源元数据) 构造;身份单源解析。
    pub fn from_identity(
        identity: &ModelIdentity,
        source: impl Into<String>,
        source_ref: Option<String>,
        source_priority: i64,
        fetched_at: i64,
    ) -> Self {
        Self {
            normalized_id: identity.normalized.clone(),
            canonical_id: identity.canonical.clone(),
            display_name: identity.raw.clone(),
            vendor_key: identity.vendor.as_str().to_string(),
            family_key: Some(identity.family.as_str().to_string()),
            context_window: None,
            max_output_tokens: None,
            input_modalities: None,
            output_modalities: None,
            reasoning: None,
            reasoning_efforts: None,
            release_date: None,
            deprecated: false,
            source: source.into(),
            source_ref,
            source_priority,
            confidence: 50,
            fetched_at,
            ref_input_price: None,
            ref_output_price: None,
            ref_cache_read_price: None,
            ref_cache_write_price: None,
        }
    }

    /// 字段数(合并时用于「信息量更大者优先」的确定性裁决)。
    pub fn field_count(&self) -> usize {
        [
            self.context_window.is_some(),
            self.max_output_tokens.is_some(),
            self.input_modalities.is_some(),
            self.output_modalities.is_some(),
            self.reasoning.is_some(),
            self.reasoning_efforts.is_some(),
            self.release_date.is_some(),
            self.canonical_id.is_some(),
            self.ref_input_price.is_some(),
            self.ref_output_price.is_some(),
            self.ref_cache_read_price.is_some(),
            self.ref_cache_write_price.is_some(),
        ]
        .iter()
        .filter(|x| **x)
        .count()
    }
}

/// 端点身份(host + 去版本/请求段的 path;其余严格等值)。
///
/// 与 cc-switch `endpointKey` 同语义:去 `chat/completions`、`responses`、`messages`
/// 与 `/v\d+` 版本段;`/zen/v1` 与 `/zen/go/v1` 不合并(不同套餐不同价)。
pub fn endpoint_key(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = url::Url::parse(&with_scheme).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let mut segs: Vec<String> = parsed
        .path_segments()
        .map(|ps| {
            ps.filter(|s| !s.is_empty())
                .map(|s| s.to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    while let Some(last) = segs.last() {
        if last == "completions" && segs.len() >= 2 && segs[segs.len() - 2] == "chat" {
            segs.truncate(segs.len() - 2);
        } else if matches!(last.as_str(), "responses" | "messages" | "completions")
            || is_version_segment(last)
        {
            segs.pop();
        } else {
            break;
        }
    }
    if segs.is_empty() {
        Some(host)
    } else {
        Some(format!("{host}/{}", segs.join("/")))
    }
}

fn is_version_segment(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('v') else {
        return false;
    };
    let digits_end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits_end == 0 {
        return false;
    }
    let tail = &rest[digits_end..];
    tail.is_empty()
        || tail == "alpha"
        || tail == "beta"
        || tail
            .strip_prefix("alpha")
            .or_else(|| tail.strip_prefix("beta"))
            .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit()))
}

/// 常见文本模型判据(价格同步复用;元数据同步不筛)。
pub fn is_text_model(
    model_id: &str,
    name: Option<&str>,
    output_modalities: Option<&[String]>,
) -> bool {
    if let Some(out) = output_modalities {
        let lower: Vec<String> = out.iter().map(|s| s.to_ascii_lowercase()).collect();
        if !lower.is_empty()
            && (!lower.iter().any(|m| m == "text")
                || lower
                    .iter()
                    .any(|m| matches!(m.as_str(), "audio" | "image" | "video")))
        {
            return false;
        }
    }
    let hay = format!(
        "{} {}",
        model_id.to_ascii_lowercase(),
        name.unwrap_or_default().to_ascii_lowercase()
    );
    const MARKERS: [&str; 9] = [
        "audio",
        "deprecated",
        "embedding",
        "image",
        "moderation",
        "realtime",
        "transcribe",
        "tts",
        "video",
    ];
    !MARKERS.iter().any(|m| hay.contains(m))
}

/// 家族键投影(仅用于目录呈现;未命中 = `other`)。
pub fn family_key(identity: &ModelIdentity) -> String {
    if identity.family == ModelFamily::Other {
        "other".to_string()
    } else {
        identity.family.as_str().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_key_normalizes_versions_and_request_paths() {
        assert_eq!(
            endpoint_key("https://api.anthropic.com/v1/messages").as_deref(),
            Some("api.anthropic.com")
        );
        assert_eq!(
            endpoint_key("https://openrouter.ai/api/v1/chat/completions").as_deref(),
            Some("openrouter.ai/api")
        );
        assert_eq!(
            endpoint_key("https://generativelanguage.googleapis.com/v1beta").as_deref(),
            Some("generativelanguage.googleapis.com")
        );
        assert_eq!(
            endpoint_key("https://gateway.example.com/zen/v1").as_deref(),
            Some("gateway.example.com/zen")
        );
        assert_eq!(
            endpoint_key("https://gateway.example.com/zen/go/v1").as_deref(),
            Some("gateway.example.com/zen/go")
        );
        assert_ne!(
            endpoint_key("https://gateway.example.com/zen/v1"),
            endpoint_key("https://gateway.example.com/zen/go/v1")
        );
    }

    #[test]
    fn text_model_filter_matches_cc_switch_semantics() {
        assert!(is_text_model(
            "claude-sonnet-4-5",
            None,
            Some(&["text".into()])
        ));
        assert!(!is_text_model("gpt-image-1", None, None));
        assert!(!is_text_model(
            "anything",
            None,
            Some(&["text".into(), "image".into()])
        ));
        assert!(is_text_model(
            "anything",
            Some("Chat"),
            Some(&["text".into()])
        ));
    }
}
