//! 模型身份单源(PLATINUM_V2 D1;第七十七次业主令③)。
//!
//! **病灶**:同一模型身份在四处各写一套归一 —— 价格匹配(`price_sync::match_keys_of`)、
//! 厂商识别(`modelvendor::classify`)、路由别名、前端图标。四处只要有一处规则不同,
//! 同一模型就会在账单、目录、路由、呈现上得到四个答案。
//!
//! **本模块**是唯一解析入口:一次解析产出 [`ModelIdentity`]:
//! * `vendor` —— 既有 92 键闭集(`modelvendor::classify`,行为零变化);
//! * `family` —— 家族级闭集(锚定前缀/词元,**禁具体模型字面量分支**);
//! * `variant` —— 命名空间 / 合法日期 / 量化 / 1M 标记 / `@tag` / effort 后缀;
//! * `normalized` —— 既有六步归一(与前端镜像同形);
//! * `canonical` —— 可选权威原厂 id(价格/目录合并用)。
//!
//! 纪律:
//! * 归一实现**委托** [`modelvendor::normalize_model_id`](crate::modelvendor::normalize_model_id),
//!   不复制第二份;厂商识别同样委托 [`modelvendor::classify`](crate::modelvendor::classify)。
//! * 家族识别只认**家族级**前缀/词元(如 `claude-`/`sonnet`/`gpt-`/`o\d`/`qwen`),
//!   禁写 `gpt-4o-mini` 这类具体型号分支。
//! * 空串 = `Unknown` 厂商 + `Other` 家族;不猜。
//! * 纯函数、零 I/O、零共享可变态。

use std::fmt;

use crate::modelvendor::{
    normalize_model_id, strip_legal_date_tail, ModelVendor, QUANT_SUFFIXES, VARIANT_SUFFIXES,
};

/// 模型家族闭集(用于定价分组、别名档位、呈现与能力默认值;不是厂商)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFamily {
    Claude,
    Gpt,
    OSeries,
    Gemini,
    Gemma,
    Palm,
    Grok,
    Deepseek,
    Qwen,
    Glm,
    Kimi,
    Minimax,
    Llama,
    Mistral,
    Command,
    Nova,
    Ernie,
    Hunyuan,
    Doubao,
    Seed,
    Yi,
    Baichuan,
    Step,
    Spark,
    Phi,
    Nemotron,
    Mimo,
    Longcat,
    Internlm,
    Codegeex,
    Flux,
    DallE,
    StableDiffusion,
    Midjourney,
    Sora,
    Kling,
    Runway,
    Luma,
    Ideogram,
    Recraft,
    Agnes,
    Other,
}

impl ModelFamily {
    pub const ALL: [ModelFamily; 42] = [
        Self::Claude,
        Self::Gpt,
        Self::OSeries,
        Self::Gemini,
        Self::Gemma,
        Self::Palm,
        Self::Grok,
        Self::Deepseek,
        Self::Qwen,
        Self::Glm,
        Self::Kimi,
        Self::Minimax,
        Self::Llama,
        Self::Mistral,
        Self::Command,
        Self::Nova,
        Self::Ernie,
        Self::Hunyuan,
        Self::Doubao,
        Self::Seed,
        Self::Yi,
        Self::Baichuan,
        Self::Step,
        Self::Spark,
        Self::Phi,
        Self::Nemotron,
        Self::Mimo,
        Self::Longcat,
        Self::Internlm,
        Self::Codegeex,
        Self::Flux,
        Self::DallE,
        Self::StableDiffusion,
        Self::Midjourney,
        Self::Sora,
        Self::Kling,
        Self::Runway,
        Self::Luma,
        Self::Ideogram,
        Self::Recraft,
        Self::Agnes,
        Self::Other,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Gpt => "gpt",
            Self::OSeries => "o-series",
            Self::Gemini => "gemini",
            Self::Gemma => "gemma",
            Self::Palm => "palm",
            Self::Grok => "grok",
            Self::Deepseek => "deepseek",
            Self::Qwen => "qwen",
            Self::Glm => "glm",
            Self::Kimi => "kimi",
            Self::Minimax => "minimax",
            Self::Llama => "llama",
            Self::Mistral => "mistral",
            Self::Command => "command",
            Self::Nova => "nova",
            Self::Ernie => "ernie",
            Self::Hunyuan => "hunyuan",
            Self::Doubao => "doubao",
            Self::Seed => "seed",
            Self::Yi => "yi",
            Self::Baichuan => "baichuan",
            Self::Step => "step",
            Self::Spark => "spark",
            Self::Phi => "phi",
            Self::Nemotron => "nemotron",
            Self::Mimo => "mimo",
            Self::Longcat => "longcat",
            Self::Internlm => "internlm",
            Self::Codegeex => "codegeex",
            Self::Flux => "flux",
            Self::DallE => "dall-e",
            Self::StableDiffusion => "stable-diffusion",
            Self::Midjourney => "midjourney",
            Self::Sora => "sora",
            Self::Kling => "kling",
            Self::Runway => "runway",
            Self::Luma => "luma",
            Self::Ideogram => "ideogram",
            Self::Recraft => "recraft",
            Self::Agnes => "agnes",
            Self::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|f| f.as_str().eq_ignore_ascii_case(s.trim()))
    }
}

impl fmt::Display for ModelFamily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 模型变体事实(从原始 id 的**形态**提取;归一串本身由 `normalize_model_id` 产出)。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModelVariant {
    /// 命名空间(最后一个 `/` 之前;小写,空 = 无)
    pub namespace: Option<String>,
    /// 合法日期快照(仅数字,如 `20250929` / `250929` / `0901`)
    pub date: Option<String>,
    /// 量化/精度后缀(如 `q4_k_m` / `awq` / `fp8`)
    pub quantization: Option<String>,
    /// 上下文标记(`[1m]` → `1_000_000`;其余未知)
    pub context_marker: Option<u32>,
    /// `@tag` 形式的后缀(如 `@001`)
    pub tag: Option<String>,
    /// 思考档后缀(`-minimal`/`-low`/`-medium`/`-high`/`-xhigh`/`-thinking`)
    pub effort_suffix: Option<String>,
    /// 归一化后仍保留的通用变体后缀(`-instruct`/`-chat`/`-preview`/`-latest`)
    pub variant_suffix: Option<String>,
}

impl ModelVariant {
    pub fn has_any(&self) -> bool {
        self.namespace.is_some()
            || self.date.is_some()
            || self.quantization.is_some()
            || self.context_marker.is_some()
            || self.tag.is_some()
            || self.effort_suffix.is_some()
            || self.variant_suffix.is_some()
    }
}

/// 一次解析的完整身份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelIdentity {
    pub raw: String,
    /// 六步归一(价格匹配/目录索引/路由别名共用的键)
    pub normalized: String,
    /// 既有 92 键厂商闭集
    pub vendor: ModelVendor,
    /// 家族闭集(不猜:未命中 = `Other`)
    pub family: ModelFamily,
    pub variant: ModelVariant,
    /// 权威原厂 id 的归一形(models.dev `canonical_model_id`;无 = None)
    pub canonical: Option<String>,
}

impl ModelIdentity {
    /// 解析入口(无权威原厂 id)。
    pub fn resolve(raw: &str) -> Self {
        Self::resolve_with_canonical(raw, None)
    }

    /// 解析入口(可带权威原厂 id;canonical 同样过归一)。
    pub fn resolve_with_canonical(raw: &str, canonical: Option<&str>) -> Self {
        let raw = raw.trim();
        let normalized = normalize_model_id(raw);
        let vendor = crate::modelvendor::classify(raw);
        let family = family_of(&normalized, vendor);
        let variant = variant_of(raw);
        let canonical = canonical
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(normalize_model_id)
            .filter(|c| !c.is_empty());
        Self {
            raw: raw.to_string(),
            normalized,
            vendor,
            family,
            variant,
            canonical,
        }
    }

    /// 空身份(上游未给 model 时的显式值;禁伪造为某个已知模型)。
    pub fn unknown() -> Self {
        Self {
            raw: String::new(),
            normalized: String::new(),
            vendor: ModelVendor::Unknown,
            family: ModelFamily::Other,
            variant: ModelVariant::default(),
            canonical: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    /// 价格/目录匹配键梯(全串 → 逐层剥网关前缀)。
    ///
    /// 与 `price_sync::match_keys_of` 同语义,但**输入是已解析身份**,
    /// 禁止调用方再自行归一(单源纪律)。
    pub fn match_keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        let mut cur = self.normalized.clone();
        loop {
            if cur.chars().count() >= 4 {
                keys.push(cur.clone());
            }
            let mut next = None;
            for p in GATEWAY_PREFIXES {
                if let Some(rest) = cur.strip_prefix(p) {
                    if !rest.is_empty() {
                        next = Some(rest.to_string());
                    }
                    break;
                }
            }
            match next {
                Some(n) if n != cur => cur = n,
                _ => break,
            }
        }
        if let Some(c) = &self.canonical {
            if !keys.iter().any(|k| k == c) && c.chars().count() >= 4 {
                keys.push(c.clone());
            }
        }
        keys
    }
}

/// 自建网关/中转站常见前缀(价格匹配的本地锚清洗;与
/// [`modelvendor`](crate::modelvendor) 的厂商归因前缀表**用途不同**,互不替代)。
const GATEWAY_PREFIXES: &[&str] = &[
    "openai-", "azure-", "api-", "chat-", "ai-", "gateway-", "proxy-", "relay-", "myrelay-",
    "hub-", "gpt-", "bedrock-", "global.", "us.",
];

/// 思考档后缀(只登记,不改写;归一由 `normalize_model_id` 负责)。
const EFFORT_SUFFIXES: &[&str] = &[
    "-minimal",
    "-low",
    "-medium",
    "-high",
    "-xhigh",
    "-thinking",
];

/// 家族识别(锚定互斥;顺序 = 先专后泛)。**禁具体型号分支。**
fn family_of(normalized: &str, vendor: ModelVendor) -> ModelFamily {
    let n = normalized;
    let starts = |p: &str| n.starts_with(p);
    let b = n.as_bytes();
    // o 系列(o1/o3/o4/o5…):`o` + 数字,先于 gpt 判(互斥)。
    if b.first() == Some(&b'o') && b.get(1).is_some_and(|c| c.is_ascii_digit()) {
        return ModelFamily::OSeries;
    }
    if starts("claude") || n.contains("sonnet") || n.contains("opus") || n.contains("haiku") {
        return ModelFamily::Claude;
    }
    if n.contains("fable") || n.contains("mythos") {
        return ModelFamily::Claude;
    }
    if starts("gpt-") || starts("chatgpt-") || starts("codex-") {
        return ModelFamily::Gpt;
    }
    if starts("gemini-") {
        return ModelFamily::Gemini;
    }
    if starts("gemma") {
        return ModelFamily::Gemma;
    }
    if starts("palm") {
        return ModelFamily::Palm;
    }
    if starts("grok") {
        return ModelFamily::Grok;
    }
    if starts("deepseek") {
        return ModelFamily::Deepseek;
    }
    if starts("qwen") {
        return ModelFamily::Qwen;
    }
    if starts("glm") || starts("chatglm") || starts("cogview") || starts("cogvideo") {
        return ModelFamily::Glm;
    }
    if starts("codegeex") {
        return ModelFamily::Codegeex;
    }
    if starts("kimi") || starts("moonshot") {
        return ModelFamily::Kimi;
    }
    if starts("minimax") {
        return ModelFamily::Minimax;
    }
    if starts("llama") || starts("meta-llama") {
        return ModelFamily::Llama;
    }
    if starts("mistral") || starts("mixtral") || starts("codestral") || starts("magistral") {
        return ModelFamily::Mistral;
    }
    if starts("command") || starts("c4ai") {
        return ModelFamily::Command;
    }
    if starts("nova") {
        return ModelFamily::Nova;
    }
    if starts("ernie") || starts("wenxin") {
        return ModelFamily::Ernie;
    }
    if starts("hunyuan") {
        return ModelFamily::Hunyuan;
    }
    if starts("doubao") {
        return ModelFamily::Doubao;
    }
    if starts("seed-") {
        return ModelFamily::Seed;
    }
    if starts("yi-") {
        return ModelFamily::Yi;
    }
    if starts("baichuan") {
        return ModelFamily::Baichuan;
    }
    if starts("step-") {
        return ModelFamily::Step;
    }
    if starts("spark") {
        return ModelFamily::Spark;
    }
    if starts("phi-") {
        return ModelFamily::Phi;
    }
    if starts("nemotron") {
        return ModelFamily::Nemotron;
    }
    if starts("mimo-") {
        return ModelFamily::Mimo;
    }
    if starts("longcat") {
        return ModelFamily::Longcat;
    }
    if starts("internlm") {
        return ModelFamily::Internlm;
    }
    if starts("flux") {
        return ModelFamily::Flux;
    }
    if starts("dall-e") || starts("dalle") {
        return ModelFamily::DallE;
    }
    if starts("stable-diffusion") || starts("sdxl") || starts("sd3") {
        return ModelFamily::StableDiffusion;
    }
    if starts("midjourney") || starts("mj-") {
        return ModelFamily::Midjourney;
    }
    if starts("sora") {
        return ModelFamily::Sora;
    }
    if starts("kling") {
        return ModelFamily::Kling;
    }
    if starts("runway") || starts("gen-") {
        return ModelFamily::Runway;
    }
    if starts("luma") || starts("ray-") {
        return ModelFamily::Luma;
    }
    if starts("ideogram") {
        return ModelFamily::Ideogram;
    }
    if starts("recraft") {
        return ModelFamily::Recraft;
    }
    if starts("agnes") {
        return ModelFamily::Agnes;
    }
    // 厂商兜底:家族未命中但厂商已识别时,家族仍归 Other(不把厂商当家族)。
    let _ = vendor;
    ModelFamily::Other
}

/// 变体形态提取(原始串;归一链会剥掉一部分,故必须从原文取)。
fn variant_of(raw: &str) -> ModelVariant {
    let lower = raw.trim().to_ascii_lowercase();
    let mut variant = ModelVariant::default();

    // 命名空间:最后一个 `/` 之前(保留层级拼接,小写)
    if let Some((ns, _)) = lower.rsplit_once('/') {
        if !ns.is_empty() {
            variant.namespace = Some(ns.to_string());
        }
    }
    let mut core = lower.rsplit('/').next().unwrap_or(&lower).to_string();

    // `[1m]` 上下文标记(Claude Code 客户端约定)
    if let Some(stripped) = core.strip_suffix("[1m]") {
        variant.context_marker = Some(1_000_000);
        core = stripped.trim_end().to_string();
    }

    // `@tag`
    if let Some(i) = core.find('@') {
        if i + 1 < core.len() {
            variant.tag = Some(core[i + 1..].to_string());
            core.truncate(i);
        }
    }

    // 合法日期尾部(与归一链同一判据;只记录,不改写)
    if let Some(rest) = strip_legal_date_tail(&core) {
        let date = core[rest.len()..].trim_start_matches('-').to_string();
        if !date.is_empty() {
            variant.date = Some(date);
        }
        core = rest.to_string();
    }

    // 量化/精度后缀(只记一枚;归一链会剥至不动点)
    for sfx in QUANT_SUFFIXES {
        if let Some(rest) = core.strip_suffix(sfx) {
            if !rest.is_empty() {
                variant.quantization = Some(sfx.trim_start_matches('-').to_string());
                core = rest.to_string();
                break;
            }
        }
    }

    // 通用变体后缀(-instruct/-chat/-preview/-latest)
    for sfx in VARIANT_SUFFIXES {
        if let Some(rest) = core.strip_suffix(sfx) {
            if !rest.is_empty() {
                variant.variant_suffix = Some(sfx.trim_start_matches('-').to_string());
                core = rest.to_string();
                break;
            }
        }
    }

    // 思考档后缀(只登记;档位名不是模型名的一部分)
    for sfx in EFFORT_SUFFIXES {
        if core.ends_with(sfx) && core.len() > sfx.len() {
            variant.effort_suffix = Some(sfx.trim_start_matches('-').to_string());
            break;
        }
    }

    variant
}

// 厂商归因辅助:厂商与家族正交,调用方按需分别消费 `identity.vendor` / `identity.family`。

#[cfg(test)]
mod tests {
    use super::*;

    fn id(raw: &str) -> ModelIdentity {
        ModelIdentity::resolve(raw)
    }

    #[test]
    fn claude_family_and_date_variant() {
        let x = id("claude-sonnet-4-5-20250929");
        assert_eq!(x.vendor, ModelVendor::Claude);
        assert_eq!(x.family, ModelFamily::Claude);
        assert_eq!(x.normalized, "claude-sonnet-4-5");
        assert_eq!(x.variant.date.as_deref(), Some("20250929"));
    }

    #[test]
    fn namespace_and_gpt_family() {
        let x = id("openai/gpt-4o");
        assert_eq!(x.vendor, ModelVendor::Openai);
        assert_eq!(x.family, ModelFamily::Gpt);
        assert_eq!(x.variant.namespace.as_deref(), Some("openai"));
        assert_eq!(x.normalized, "gpt-4o");
    }

    #[test]
    fn o_series_is_not_gpt_family() {
        let x = id("o3-mini-2025-01-31");
        assert_eq!(x.family, ModelFamily::OSeries);
        assert_eq!(x.variant.date.as_deref(), Some("2025-01-31"));
    }

    #[test]
    fn qwen_variant_instruct_is_recorded_and_stripped() {
        let x = id("Qwen/Qwen3-235B-A22B-Instruct");
        assert_eq!(x.family, ModelFamily::Qwen);
        assert_eq!(x.variant.namespace.as_deref(), Some("qwen"));
        assert_eq!(x.variant.variant_suffix.as_deref(), Some("instruct"));
        assert_eq!(x.normalized, "qwen3-235b-a22b");
    }

    #[test]
    fn one_m_marker() {
        let x = id("deepseek-v4-pro[1M]");
        assert_eq!(x.variant.context_marker, Some(1_000_000));
        assert_eq!(x.normalized, "deepseek-v4-pro");
        assert_eq!(x.family, ModelFamily::Deepseek);
    }

    #[test]
    fn quantization_and_tag() {
        let x = id("meta-llama/Llama-3.3-70B-Instruct-Q4_K_M");
        assert_eq!(x.family, ModelFamily::Llama);
        assert_eq!(x.variant.quantization.as_deref(), Some("q4_k_m"));
        let y = id("gemini-2-0@001");
        assert_eq!(y.family, ModelFamily::Gemini);
        assert_eq!(y.variant.tag.as_deref(), Some("001"));
        assert_eq!(y.normalized, "gemini-2-0");
    }

    #[test]
    fn effort_suffix_is_family_neutral_and_recorded() {
        let x = id("gpt-5.4-high");
        assert_eq!(x.family, ModelFamily::Gpt);
        assert_eq!(x.variant.effort_suffix.as_deref(), Some("high"));
        // 归一链不剥 effort 后缀(与既有价格/厂商行为零漂移)
        assert_eq!(x.normalized, "gpt-5-4-high");
    }

    #[test]
    fn unknown_and_empty_do_not_guess() {
        assert_eq!(id("totally-new-model").family, ModelFamily::Other);
        let e = id("   ");
        assert!(e.is_empty());
        assert_eq!(e.vendor, ModelVendor::Unknown);
        assert_eq!(e.family, ModelFamily::Other);
    }

    #[test]
    fn canonical_is_normalized_and_appended_to_match_keys() {
        let x =
            ModelIdentity::resolve_with_canonical("gateway-openai-gpt-4o", Some("openai/gpt-4o"));
        assert_eq!(x.canonical.as_deref(), Some("gpt-4o"));
        let keys = x.match_keys();
        assert!(keys.contains(&"gateway-openai-gpt-4o".to_string()));
        assert!(keys.contains(&"openai-gpt-4o".to_string()));
        assert!(keys.contains(&"gpt-4o".to_string()));
    }

    #[test]
    fn family_closed_set_roundtrips() {
        for f in ModelFamily::ALL {
            assert_eq!(ModelFamily::parse(f.as_str()), Some(f));
        }
        assert_eq!(ModelFamily::parse("nope"), None);
    }

    #[test]
    fn family_rules_are_family_level_not_model_literals() {
        // 负控:家族识别只依赖家族级前缀/词元;换具体型号仍同族。
        for (model, family) in [
            ("claude-opus-4-8", ModelFamily::Claude),
            ("claude-sonnet-9-9", ModelFamily::Claude),
            ("gpt-9-preview", ModelFamily::Gpt),
            ("qwen9-max", ModelFamily::Qwen),
            ("glm-9-air", ModelFamily::Glm),
            ("kimi-k9", ModelFamily::Kimi),
        ] {
            assert_eq!(id(model).family, family, "{model}");
        }
    }

    #[test]
    fn vendor_and_family_are_orthogonal() {
        // 厂商识别来自既有 92 键表;家族来自形态。二者不互相替代。
        let x = id("deepseek-r1");
        assert_eq!(x.vendor, ModelVendor::Deepseek);
        assert_eq!(x.family, ModelFamily::Deepseek);
        let y = id("openrouter/auto");
        assert_eq!(y.normalized, "auto");
        assert_eq!(y.family, ModelFamily::Other);
    }
}
