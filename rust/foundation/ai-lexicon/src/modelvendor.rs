//! 模型厂商目录(YTTRIUM_V1 D2 / 第三十八次业主后令③⑧;OPAL_V1 D1 匹配引擎 v2)。
//!
//! **病灶**:「模型厂商」(谁训练并发布了这个模型 —— ChatGLM/DeepSeek/OpenAI…)在
//! 本系统没有目录、没有列、没有归因;排行榜的「厂商」维实际分组在
//! 宿主渠道关系的厂商列(渠道**驱动**注册表)上 —— DeepSeek 渠道跑 OpenAI 模型
//! 会记成 DeepSeek 的市场份额(口径失真,业主令⑧明判「模型厂商 ≠ 提供商」)。
//! 图标侧同理:lobe 全量池里 `agnesai`/`zhipu` 等作者键无目录可达,首词启发式
//! (`modelIcons.ts`)只是呈现层补丁。
//!
//! **本模块** = 归一目录的唯一声明位:调用落账时把上游模型 wire 锚
//! (vendor_model_id,发往上游的 model 串)归一为闭集键(宿主调用记录的
//! 厂商键列),分组/呈现全部吃键。与
//! [`super::client::ClientKey`] 同款三件套(闭集枚举 + 有序模式表 + 纯函数
//! classify),形态纪律同源:零依赖、零共享可变态、演进只影响新落账行。
//!
//! # OPAL_V1 D1 匹配引擎 v2(第四十三次业主后令①,参考判据)
//!
//! 旧引擎 = 130 条有序**子串**模式(Contains/Prefix 两 mode,零归一化)⇒ 归属依赖
//! 遍历顺序、同一模型名可能被不同子串抢走。v2 采纳两条通用裁决:
//!
//! 1. **归一化先行**(参考 `normalize.ts` 管线 + 合法月日判据 +
//!    变体/量化/日期剥至不动点):`normalize_model_id` 六步 —— 小写 →
//!    `split('/')` 取末段 → 剥聚合商前缀(静态声明表,`COMMON_AGGREGATOR_PREFIXES`)
//!    → 剥合法日期后缀(`-YYYY-MM-DD`/`-YYMMDD`/`-MMDD`,**合法月日才剥**,`-9b` 类
//!    尺寸恒保护) → 变体/量化后缀剥至不动点 → 版本分隔符归一(`3.5/3,5/3p5/3_5` → `3-5`)。
//! 2. **锚定互斥模式表**(参考 `patterns/vendor-patterns.ts`「锚定+互斥⇒顺序无关」):
//!    每条模式 = 起点锚定(**Starts**)或任一点段锚定(**Dot**,bedrock 虚线 ARN 形态
//!    `us.anthropic.claude-…`/`us.amazon.nova-…`),互斥设计 ⇒ 归属与遍历顺序无关;
//!    先专后泛保留(微调品牌先于基座家族)。**禁具体模型字面量分支**(OP-01 臂).
//!
//! 双实现 parity:前端镜像(hermes-web `src/lib/domain/modelvendor.ts`)同算法同表,
//! 黄金语料 `tests/fixtures/modelvendor_corpus.json`(本 crate 内;≥400 条,目录抽样 +
//! 历届黄金用例 + 反例集)是**唯一副本** —— OGANESSON_V1 之前网关仓另持一份逐字
//! 相同的拷贝,两份只靠人工同步;现在前端的 `modelvendor.spec.ts` 与网关的 parity
//! 脚本都从同级检出读这一份,双侧同语料断言全等(OP-02 臂)。
//!
//! 规则余留:
//! * **未收录 = `Other`(其它)**、**无锚 = `Unknown`(未知)** —— 空串不猜身份
//!   (`physical_model_id` 为空的行:未出站失败/平台拒绝/历史未回填);
//! * 目录键 = `assets/lobe` 池基名(前端图标直接命中,零第二映射);
//!   **非作者型条目(聚合器/托管/工具:openrouter/together/groq/fireworks…)
//!   不进目录** —— 它们不是「谁训练了这个模型」的答案;
//! * 匹配为纯函数(零依赖、零共享可变态),表 = 唯一数据位;
//! * 顺序相关行(同一 needle 前缀指向不同键)仅一类:`yi-`(零一万物先、`Yi` 兜底
//!   后 —— THALLIUM_V1 双键制品,`Yi` 键为历史 wire 行保留,同展示名「零一万物」,
//!   下划线形态经归一化折为连字符 ⇒ 恒归零一万物,`Yi` 匹配行不留)。
//!
//! 术语对齐(业主令⑧):**模型厂商** = 本目录(训练/发布作者);**厂商**
//! (宿主厂商表)= 提供商渠道的驱动适配器目录;**提供商**(`channels`)=
//! 用户配置的渠道实体。三者两两不等,`TERMS.md` §17 为呈现面权威。

//! # PLUMBUM_V1 D1(第七十一次业主令①):值域重键到 lobe「模型方」
//!
//! 令① 逐字:「模型厂商识别功能要求**完全基于 lobe 的模型方列表**和当前的图标
//! 匹配」⇒ 识别键必须**同时**是 lobe 池中 `category` 为 `Model` 的键(识别 ≡ 图标,
//! 零第二映射)。本批把 9 个机构级 `Provider` 类键按**家族级**重键到 `Model` 类键:
//! `Anthropic→claude`、`Cohere→commanda`(+`aya`)、`Xai→grok`、`Zhipu→chatglm`
//! (+`glmv`/`cogview`/`cogvideo`/`codegeex`)、`Baidu→wenxin`、`Tencent→hunyuan`、
//! `Bytedance→doubao`、`Bfl→flux`、`Zeroone→yi`;`Google` 拆出
//! `gemini`/`gemma`/`palm`(+`nanobanana`),`Openai` 拆出 `codex`/`dalle`/`sora`;
//! `Kling` 拆出 `kolors`。
//!
//! **在册兜底例外**(`identity_sets.mjs` 判据③c 逐项登记,非「自造键」):lobe
//! 模型方列表里**没有**对应键的品牌,保留其 lobe `Provider` 类键作服务方兜底 ——
//! `openai`(gpt/o 系/whisper/tts/嵌入/审核线)、`google`(imagen/veo/lyria/learnlm/
//! 嵌入线)、`meta`/`microsoft`/`nvidia`/`perplexity`/`moonshot`/`snowflake`/`ibm`/
//! `lg`/`upstage`/`tii`/`yandex`/`nousresearch`/`briaai`/`stability`/`jina`/
//! `internlm`/`alephalpha`/`infinigence`;以及 lobe 归入 `Application` 类的
//! 图像/视频/音频/文档作者(`midjourney`/`luma`/`runway`/`kling`/`suno`…)。
//! 三者**都是 lobe 列表条目**(零自造),判据由门禁双向锁死。
//!
//! wire 值变更 ⇒ 存量归因由宿主再归因端点 `reconcile_model_vendor_ext(force)`
//! (管理端再归因端点 / 启动首航)按新目录重写;失败不阻断服务。

/// 模型厂商键闭集(= wire 出参值域 = lobe 池基名;宿主调用记录的厂商键列
/// 即此闭集)。顺序即展示序(国际 → 中国 → 归因哨兵)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelVendor {
    Openai,
    Claude,
    Google,
    Gemini,
    Gemma,
    Palm,
    Meta,
    Mistral,
    Commanda,
    Grok,
    Aya,
    Codex,
    Dalle,
    Sora,
    Deepseek,
    Agnesai,
    Ai21,
    Perplexity,
    Reka,
    Microsoft,
    Nvidia,
    Databricks,
    Snowflake,
    Ibm,
    Lg,
    Upstage,
    Tii,
    Yandex,
    Liquid,
    Nousresearch,
    Openchat,
    Inflection,
    Deepcogito,
    Arcee,
    Essentialai,
    Dolphin,
    Briaai,
    Nova,
    Stability,
    Flux,
    Ideogram,
    Recraft,
    Luma,
    Runway,
    Pika,
    Midjourney,
    Elevenlabs,
    Fishaudio,
    Suno,
    Udio,
    Coqui,
    Jina,
    Voyage,
    Baai,
    Chatglm,
    Glmv,
    Cogview,
    Cogvideo,
    Codegeex,
    Qwen,
    Moonshot,
    Minimax,
    Baichuan,
    Stepfun,
    Wenxin,
    Hunyuan,
    Spark,
    Sensenova,
    Doubao,
    Internlm,
    Rwkv,
    Xiaomimimo,
    Longcat,
    Skywork,
    Kwaipilot,
    Kling,
    Kolors,
    Vidu,
    Pixverse,
    // ── THALLIUM_V1 D5.2(第三十九次业主后令⑤):闭集扩容 12 键 ──────────────
    Alephalpha,
    Assemblyai,
    Deepl,
    Doc2x,
    Docsearch,
    Infinigence,
    Livekit,
    Metaai,
    Nanobanana,
    Vectorizerai,
    Yi,
    /// 未收录模型厂商(统一归并;禁止为未收录串伪造具名身份)
    Other,
    /// 无归因锚(无物理模型行 / 迁移 060 前历史未回填;与 `Other` 互斥)
    Unknown,
}

impl ModelVendor {
    /// 闭集唯一枚举位(展示/文档/断言都从这里派生;新增键只改本表)。
    pub const ALL: [ModelVendor; 92] = [
        Self::Openai,
        Self::Claude,
        Self::Google,
        Self::Gemini,
        Self::Gemma,
        Self::Palm,
        Self::Meta,
        Self::Mistral,
        Self::Commanda,
        Self::Grok,
        Self::Aya,
        Self::Codex,
        Self::Dalle,
        Self::Sora,
        Self::Deepseek,
        Self::Agnesai,
        Self::Ai21,
        Self::Perplexity,
        Self::Reka,
        Self::Microsoft,
        Self::Nvidia,
        Self::Databricks,
        Self::Snowflake,
        Self::Ibm,
        Self::Lg,
        Self::Upstage,
        Self::Tii,
        Self::Yandex,
        Self::Liquid,
        Self::Nousresearch,
        Self::Openchat,
        Self::Inflection,
        Self::Deepcogito,
        Self::Arcee,
        Self::Essentialai,
        Self::Dolphin,
        Self::Briaai,
        Self::Nova,
        Self::Stability,
        Self::Flux,
        Self::Ideogram,
        Self::Recraft,
        Self::Luma,
        Self::Runway,
        Self::Pika,
        Self::Midjourney,
        Self::Elevenlabs,
        Self::Fishaudio,
        Self::Suno,
        Self::Udio,
        Self::Coqui,
        Self::Jina,
        Self::Voyage,
        Self::Baai,
        Self::Chatglm,
        Self::Glmv,
        Self::Cogview,
        Self::Cogvideo,
        Self::Codegeex,
        Self::Qwen,
        Self::Moonshot,
        Self::Minimax,
        Self::Baichuan,
        Self::Stepfun,
        Self::Wenxin,
        Self::Hunyuan,
        Self::Spark,
        Self::Sensenova,
        Self::Doubao,
        Self::Internlm,
        Self::Rwkv,
        Self::Xiaomimimo,
        Self::Longcat,
        Self::Skywork,
        Self::Kwaipilot,
        Self::Kling,
        Self::Kolors,
        Self::Vidu,
        Self::Pixverse,
        Self::Alephalpha,
        Self::Assemblyai,
        Self::Deepl,
        Self::Doc2x,
        Self::Docsearch,
        Self::Infinigence,
        Self::Livekit,
        Self::Metaai,
        Self::Nanobanana,
        Self::Vectorizerai,
        Self::Yi,
        Self::Other,
        Self::Unknown,
    ];

    /// wire 值(`model_vendor` 列值;= lobe 池基名,小写字母数字,稳定契约,
    /// 禁改名 —— 改名 = 历史行断链 + 前端图标键漂移)。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Claude => "claude",
            Self::Google => "google",
            Self::Gemini => "gemini",
            Self::Gemma => "gemma",
            Self::Palm => "palm",
            Self::Meta => "meta",
            Self::Mistral => "mistral",
            Self::Commanda => "commanda",
            Self::Grok => "grok",
            Self::Aya => "aya",
            Self::Codex => "codex",
            Self::Dalle => "dalle",
            Self::Sora => "sora",
            Self::Deepseek => "deepseek",
            Self::Agnesai => "agnesai",
            Self::Ai21 => "ai21",
            Self::Perplexity => "perplexity",
            Self::Reka => "reka",
            Self::Microsoft => "microsoft",
            Self::Nvidia => "nvidia",
            // THALLIUM_V1 D5.2:wire 键 = 池基名(databricks 无素材,dbrx 是池内实有键;
            // 改键只影响新落账行,历史行由回填语义稳定 = 报表可重现)。
            Self::Databricks => "dbrx",
            Self::Snowflake => "snowflake",
            Self::Ibm => "ibm",
            Self::Lg => "lg",
            Self::Upstage => "upstage",
            Self::Tii => "tii",
            Self::Yandex => "yandex",
            Self::Liquid => "liquid",
            Self::Nousresearch => "nousresearch",
            Self::Openchat => "openchat",
            Self::Inflection => "inflection",
            Self::Deepcogito => "deepcogito",
            Self::Arcee => "arcee",
            Self::Essentialai => "essentialai",
            Self::Dolphin => "dolphin",
            Self::Briaai => "briaai",
            Self::Nova => "nova",
            Self::Stability => "stability",
            Self::Flux => "flux",
            Self::Ideogram => "ideogram",
            Self::Recraft => "recraft",
            Self::Luma => "luma",
            Self::Runway => "runway",
            Self::Pika => "pika",
            Self::Midjourney => "midjourney",
            Self::Elevenlabs => "elevenlabs",
            Self::Fishaudio => "fishaudio",
            Self::Suno => "suno",
            Self::Udio => "udio",
            Self::Coqui => "coqui",
            Self::Jina => "jina",
            Self::Voyage => "voyage",
            Self::Baai => "baai",
            Self::Chatglm => "chatglm",
            Self::Glmv => "glmv",
            Self::Cogview => "cogview",
            Self::Cogvideo => "cogvideo",
            Self::Codegeex => "codegeex",
            Self::Qwen => "qwen",
            Self::Moonshot => "moonshot",
            Self::Minimax => "minimax",
            Self::Baichuan => "baichuan",
            Self::Stepfun => "stepfun",
            Self::Wenxin => "wenxin",
            Self::Hunyuan => "hunyuan",
            Self::Spark => "spark",
            Self::Sensenova => "sensenova",
            Self::Doubao => "doubao",
            Self::Internlm => "internlm",
            Self::Rwkv => "rwkv",
            Self::Xiaomimimo => "xiaomimimo",
            Self::Longcat => "longcat",
            Self::Skywork => "skywork",
            Self::Kwaipilot => "kwaipilot",
            Self::Kling => "kling",
            Self::Kolors => "kolors",
            Self::Vidu => "vidu",
            Self::Pixverse => "pixverse",
            Self::Alephalpha => "alephalpha",
            Self::Assemblyai => "assemblyai",
            Self::Deepl => "deepl",
            Self::Doc2x => "doc2x",
            Self::Docsearch => "docsearch",
            Self::Infinigence => "infinigence",
            Self::Livekit => "livekit",
            Self::Metaai => "metaai",
            Self::Nanobanana => "nanobanana",
            Self::Vectorizerai => "vectorizerai",
            Self::Yi => "yi",
            Self::Other => "other",
            Self::Unknown => "unknown",
        }
    }

    /// 权威展示名(品牌串;中文品牌以中文名为权威 —— 榜行 `name` 服务端直出,
    /// 呈现层零词典;`Other`/`Unknown` 不在此投影,由前端 i18n 键投影,与
    /// `clientLabelOf` 同律)。
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Openai => "OpenAI (ChatGPT)",
            Self::Claude => "Claude",
            Self::Google => "Google",
            Self::Gemini => "Gemini (Google)",
            Self::Gemma => "Gemma (Google)",
            Self::Palm => "PaLM (Google)",
            Self::Meta => "Meta",
            Self::Mistral => "Mistral",
            Self::Commanda => "CommandA (Cohere)",
            Self::Grok => "Grok (xAI)",
            Self::Aya => "Aya (Cohere)",
            Self::Codex => "Codex (OpenAI)",
            Self::Dalle => "DALL·E (OpenAI)",
            Self::Sora => "Sora (OpenAI)",
            Self::Deepseek => "DeepSeek",
            Self::Agnesai => "Agnes AI",
            Self::Ai21 => "Ai21Labs (Jamba)",
            Self::Perplexity => "Perplexity",
            Self::Reka => "Reka",
            Self::Microsoft => "Microsoft",
            Self::Nvidia => "Nvidia (Nemotron)",
            Self::Databricks => "DBRX (Databricks)",
            Self::Snowflake => "Snowflake",
            Self::Ibm => "IBM (Granite)",
            Self::Lg => "LG AI (KMMLU/EXAONE)",
            Self::Upstage => "Upstage",
            Self::Tii => "Technology Innovation Institute (Falcon)",
            Self::Yandex => "Yandex",
            Self::Liquid => "Liquid",
            Self::Nousresearch => "NousResearch (Hermes)",
            Self::Openchat => "OpenChat",
            Self::Inflection => "Inflection",
            Self::Deepcogito => "Deep Cogito",
            Self::Arcee => "Arcee",
            Self::Essentialai => "Essential AI",
            Self::Dolphin => "Dolphin (dphnAI)",
            Self::Briaai => "BRIA AI",
            Self::Nova => "Nova (AWS)",
            Self::Stability => "Stability (StableDiffusion)",
            Self::Flux => "Flux (black forest labs)",
            Self::Ideogram => "Ideogram",
            Self::Recraft => "Recraft",
            Self::Luma => "Luma",
            Self::Runway => "Runway",
            Self::Pika => "Pika",
            Self::Midjourney => "Midjourney",
            Self::Elevenlabs => "ElevenLabs",
            Self::Fishaudio => "FishAudio (Bert)",
            Self::Suno => "Suno",
            Self::Udio => "Udio",
            Self::Coqui => "Coqui",
            Self::Jina => "Jina AI",
            Self::Voyage => "Voyage",
            Self::Baai => "BAAI (智源研究院)",
            Self::Chatglm => "ChatGLM (智谱)",
            Self::Glmv => "GLM-V",
            Self::Cogview => "CogView",
            Self::Cogvideo => "CogVideo",
            Self::Codegeex => "CodeGeeX",
            Self::Qwen => "Qwen (千问)",
            Self::Moonshot => "Moonshot (月之暗面)",
            Self::Minimax => "Minimax",
            Self::Baichuan => "Baichuan (百川)",
            Self::Stepfun => "Stepfun (阶跃星辰)",
            Self::Wenxin => "Wenxin (文心)",
            Self::Hunyuan => "Hunyuan (腾讯混元)",
            Self::Spark => "Spark (讯飞星火)",
            Self::Sensenova => "SenseNova (商汤)",
            Self::Doubao => "Doubao (豆包)",
            Self::Internlm => "InternLM",
            Self::Rwkv => "RWKV",
            Self::Xiaomimimo => "Xiaomi MiMo",
            Self::Longcat => "LongCat",
            Self::Skywork => "Skywork (天工)",
            Self::Kwaipilot => "Kwaipilot",
            Self::Kling => "Kling (可灵)",
            Self::Kolors => "Kolors (快手可图)",
            Self::Vidu => "Vidu",
            Self::Pixverse => "PixVerse",
            Self::Alephalpha => "AlephAlpha",
            Self::Assemblyai => "AssemblyAI",
            Self::Deepl => "DeepL",
            Self::Doc2x => "Doc2X",
            Self::Docsearch => "DocSearch",
            Self::Infinigence => "Infinigence (无问芯穹)",
            Self::Livekit => "LiveKit",
            Self::Metaai => "MetaAI",
            Self::Nanobanana => "Nano Banana (Google)",
            Self::Vectorizerai => "Vectorizer.AI",
            Self::Yi => "Yi (零一万物)",
            Self::Other | Self::Unknown => "",
        }
    }

    /// 键 → 权威展示名(榜行投影单点;`other`/`unknown` 返回 None ⇒ 调用方
    /// 回落键本身,前端 i18n 投影)。
    pub fn display_of(key: &str) -> Option<&'static str> {
        Self::parse(key).and_then(|k| {
            let d = k.display_name();
            (!d.is_empty()).then_some(d)
        })
    }

    /// 反解析(测试与运维面用;非法值 = None,不猜)。
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|k| k.as_str() == s)
    }
}

/// 匹配锚定方式(OPAL_V1 D1 v2;全表互斥设计 ⇒ 归属与遍历顺序无关,先专后泛保留)。
///
/// * `Starts` —— 归一化串的**起点**锚定(`^needle`);
/// * `Dot` —— 归一化串**任一点段**锚定(`us.anthropic.claude-…` / `us.amazon.nova-…`
///   bedrock 虚线 ARN 形态;点段 = 按 `.` 切出的段,版本点号(`qwen2.5`)在段内,
///   不影响段首匹配)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Starts,
    Dot,
}

/// 有序匹配表(先专后泛;`yi-` 一类同前缀双键行顺序即语义,注释在册)。
/// needle 一律小写 ASCII,匹配对象 = `normalize_model_id` 的归一化串。
/// 输入 = 宿主物理模型的厂商模型列(发往上游的 model 串)。
///
/// YTTERBIUM_V1 D3(业主令③):`Kind` 转 pub —— DB 注册表层
/// (`model_vendor_rules.match_pattern` wire 契约 `starts:`/`dot:`)与管理端点
/// 校验面需按名引用锚定方式,闭集仍限本模块两态。
///
/// 行构造器(YTTERBIUM_V1 D3 令③:由 `Pattern` 结构体改为**同形 tuple**
/// —— 表类型即投影类型,`vendor_pattern_rows()` 零第二张表、零漂移风险;
/// 匹配侧改按 tuple 解构取值,语料判定语义逐字不变)。
const fn pat(
    kind: Kind,
    needle: &'static str,
    vendor: ModelVendor,
) -> (Kind, &'static str, ModelVendor) {
    (kind, needle, vendor)
}

static PATTERNS: &[(Kind, &str, ModelVendor)] = &[
    // ── 微调/作品品牌先于基座家族(作者权先于基座)────────────────────────
    pat(Kind::Starts, "dolphin", ModelVendor::Dolphin),
    pat(Kind::Starts, "hermes", ModelVendor::Nousresearch),
    pat(Kind::Starts, "nous-", ModelVendor::Nousresearch),
    pat(Kind::Starts, "openchat", ModelVendor::Openchat),
    // ── 厂商命名空间 / 自报前缀(bedrock 虚线 ARN 形态经 Dot 锚定)──────────
    pat(Kind::Starts, "openai", ModelVendor::Openai),
    pat(Kind::Dot, "anthropic", ModelVendor::Claude),
    pat(Kind::Starts, "claude", ModelVendor::Claude),
    pat(Kind::Dot, "google", ModelVendor::Google),
    pat(Kind::Starts, "gemini", ModelVendor::Gemini),
    pat(Kind::Starts, "gemma", ModelVendor::Gemma),
    pat(Kind::Starts, "palm-", ModelVendor::Palm),
    pat(Kind::Starts, "imagen", ModelVendor::Google),
    pat(Kind::Starts, "veo", ModelVendor::Google),
    pat(Kind::Starts, "learnlm", ModelVendor::Google),
    pat(Kind::Starts, "lyria", ModelVendor::Google),
    pat(Kind::Starts, "nano-banana", ModelVendor::Nanobanana),
    // OPAL_V1 D1 语料补锚(参考实现 models.json ownedBy 实证):
    // `deep-research-*` = Google(与 Perplexity `sonar-deep-research`/Qwen
    // `qwen-deep-research` 无交集 —— 本锚要求起点,前导词先于 Deep 命中);
    // `text-embedding-0xx` = Google 裸嵌入线(参考实现 vendor-patterns.ts:52 注释;
    // OpenAI 嵌入线只有 `-3`/`-ada` 两 SKU,行在后方段,先扫到本行无冲突);
    // `text-multilingual-embedding-*` = Google 多语嵌入;`paligemma` = Google
    // PaLI-Gemma(参考实现 models.json ownedBy nvidia = NIM 托管,作者归 Google)。
    pat(Kind::Starts, "deep-research", ModelVendor::Gemini),
    pat(Kind::Starts, "text-embedding-0", ModelVendor::Google),
    pat(
        Kind::Starts,
        "text-multilingual-embedding",
        ModelVendor::Google,
    ),
    pat(Kind::Starts, "paligemma", ModelVendor::Gemma),
    pat(Kind::Starts, "meta-llama", ModelVendor::Meta),
    // `metaai`(THALLIUM 闭集键)必须**先于** `Dot "meta"` —— 该键以 "meta" 开头,
    // 点段锚定会把它吞进 Meta(先专后泛;同律见 `nano-banana` 于 Google 段)。
    pat(Kind::Starts, "metaai", ModelVendor::Metaai),
    pat(Kind::Dot, "meta", ModelVendor::Meta),
    pat(Kind::Starts, "llama", ModelVendor::Meta),
    pat(Kind::Dot, "mistralai", ModelVendor::Mistral),
    pat(Kind::Starts, "deepseek", ModelVendor::Deepseek),
    pat(Kind::Starts, "deepseek-ai", ModelVendor::Deepseek),
    pat(Kind::Starts, "zhipu", ModelVendor::Chatglm),
    pat(Kind::Dot, "qwen", ModelVendor::Qwen),
    pat(Kind::Dot, "moonshotai", ModelVendor::Moonshot),
    pat(Kind::Starts, "moonshot", ModelVendor::Moonshot),
    pat(Kind::Starts, "01-ai", ModelVendor::Yi),
    pat(Kind::Starts, "01ai", ModelVendor::Yi),
    pat(Kind::Dot, "microsoft", ModelVendor::Microsoft),
    pat(Kind::Dot, "nvidia", ModelVendor::Nvidia),
    // `hymba-*` = NVIDIA(参考实现 models.json ownedBy nvidia 实证;XENON_V1 D9 同源
    // 判据「hymba = NVIDIA,hy3/hy4 = 混元」在此落成匹配行,不再归 Other)。
    pat(Kind::Starts, "hymba", ModelVendor::Nvidia),
    pat(Kind::Dot, "xai", ModelVendor::Grok),
    pat(Kind::Starts, "grok", ModelVendor::Grok),
    pat(Kind::Dot, "amazon", ModelVendor::Nova),
    pat(Kind::Dot, "cohere", ModelVendor::Commanda),
    // `c4ai-*` = Cohere For AI 开放权重线(键 `aya`:lobe「模型方」Aya (Cohere))(参考实现 models.json ownedBy cohere 实证)
    pat(Kind::Starts, "c4ai-", ModelVendor::Aya),
    pat(Kind::Dot, "ai21", ModelVendor::Ai21),
    pat(Kind::Dot, "minimax", ModelVendor::Minimax),
    pat(Kind::Starts, "bytedance", ModelVendor::Doubao),
    pat(Kind::Starts, "agnes", ModelVendor::Agnesai),
    pat(Kind::Starts, "yandex", ModelVendor::Yandex),
    // ── OpenAI 系(线名与型号名;o 系必须前缀,防 gpt-4o1 类误中)──────────
    pat(Kind::Starts, "gpt", ModelVendor::Openai),
    pat(Kind::Starts, "chatgpt", ModelVendor::Openai),
    pat(Kind::Starts, "dall", ModelVendor::Dalle),
    pat(Kind::Starts, "whisper", ModelVendor::Openai),
    pat(Kind::Starts, "tts-", ModelVendor::Openai),
    // `text-embedding-3`/`text-embedding-ada` = OpenAI 嵌入线全部 SKU
    // (参考实现 vendor-patterns.ts:50-52 同裁:OpenAI 只认 `-3|ada`,`text-embedding-
    // 0xx` 是 Google 裸嵌入线 —— 行 464 段先扫,此处两行必在 Google 行之后)。
    pat(Kind::Starts, "text-embedding-3", ModelVendor::Openai),
    pat(Kind::Starts, "text-embedding-ada", ModelVendor::Openai),
    pat(Kind::Starts, "text-moderation", ModelVendor::Openai),
    pat(Kind::Starts, "codex", ModelVendor::Codex),
    pat(Kind::Starts, "davinci", ModelVendor::Openai),
    pat(Kind::Starts, "babbage", ModelVendor::Openai),
    pat(Kind::Starts, "sora", ModelVendor::Sora),
    pat(Kind::Starts, "o1", ModelVendor::Openai),
    pat(Kind::Starts, "o3", ModelVendor::Openai),
    pat(Kind::Starts, "o4", ModelVendor::Openai),
    // ── Mistral 家族(线名逐枚,家族串最后)───────────────────────────────
    pat(Kind::Starts, "mixtral", ModelVendor::Mistral),
    pat(Kind::Starts, "codestral", ModelVendor::Mistral),
    pat(Kind::Starts, "ministral", ModelVendor::Mistral),
    pat(Kind::Starts, "pixtral", ModelVendor::Mistral),
    pat(Kind::Starts, "voxtral", ModelVendor::Mistral),
    pat(Kind::Starts, "magistral", ModelVendor::Mistral),
    pat(Kind::Starts, "devstral", ModelVendor::Mistral),
    pat(Kind::Starts, "mathstral", ModelVendor::Mistral),
    pat(Kind::Starts, "open-mistral", ModelVendor::Mistral),
    pat(Kind::Starts, "open-mixtral", ModelVendor::Mistral),
    pat(Kind::Starts, "labs-mistral", ModelVendor::Mistral),
    pat(Kind::Starts, "labs-pixtral", ModelVendor::Mistral),
    pat(Kind::Starts, "mistral", ModelVendor::Mistral),
    // ── 国际其余 ─────────────────────────────────────────────────────────
    pat(Kind::Starts, "command", ModelVendor::Commanda),
    // `tiny-aya-*` = Cohere 紧凑 Aya 线(键 `aya`)(参考实现 models.json ownedBy cohere 实证;
    // 开局即终点 "tiny-aya",与 `aya-` 行无交集 —— 锚定互斥,零误吞)
    pat(Kind::Starts, "tiny-aya", ModelVendor::Aya),
    pat(Kind::Starts, "aya-", ModelVendor::Aya),
    pat(Kind::Starts, "jamba", ModelVendor::Ai21),
    pat(Kind::Starts, "sonar", ModelVendor::Perplexity),
    pat(Kind::Starts, "pplx", ModelVendor::Perplexity),
    pat(Kind::Starts, "perplexity", ModelVendor::Perplexity),
    pat(Kind::Starts, "reka", ModelVendor::Reka),
    pat(Kind::Starts, "phi", ModelVendor::Microsoft),
    pat(Kind::Starts, "nemotron", ModelVendor::Nvidia),
    // OPAL_V1 D1 语料补锚:裸 `cosmos-*` = NVIDIA Cosmos 世界模型(参考实现 ownedBy
    // nvidia 实证,与微软 phi-cosmos 无交集 —— 本锚要求起点);`nv-embed*` =
    // NVIDIA 官方嵌入线(嵌名 `nv-embed-v1`/`nv-embedcode-7b-v1`,`nv-` 单前缀
    // 过泛不取,取完整线名)。
    pat(Kind::Starts, "cosmos-", ModelVendor::Nvidia),
    pat(Kind::Starts, "nv-embed", ModelVendor::Nvidia),
    pat(Kind::Starts, "dbrx", ModelVendor::Databricks),
    pat(Kind::Starts, "databricks", ModelVendor::Databricks),
    pat(Kind::Starts, "arctic", ModelVendor::Snowflake),
    pat(Kind::Starts, "snowflake", ModelVendor::Snowflake),
    pat(Kind::Starts, "granite", ModelVendor::Ibm),
    pat(Kind::Starts, "exaone", ModelVendor::Lg),
    pat(Kind::Starts, "solar", ModelVendor::Upstage),
    pat(Kind::Starts, "upstage", ModelVendor::Upstage),
    pat(Kind::Starts, "falcon", ModelVendor::Tii),
    pat(Kind::Starts, "lfm", ModelVendor::Liquid),
    pat(Kind::Starts, "liquid", ModelVendor::Liquid),
    pat(Kind::Starts, "inflection", ModelVendor::Inflection),
    pat(Kind::Starts, "deepcogito", ModelVendor::Deepcogito),
    pat(Kind::Starts, "cdg-", ModelVendor::Deepcogito),
    pat(Kind::Starts, "arcee", ModelVendor::Arcee),
    // `trinity-*` = Arcee(参考实现 models.json ownedBy arceeai 实证;专利产品线名)
    pat(Kind::Starts, "trinity-", ModelVendor::Arcee),
    pat(Kind::Starts, "essentialai", ModelVendor::Essentialai),
    pat(Kind::Starts, "bria", ModelVendor::Briaai),
    // `fibo-*` = Bria 图像线(参考实现 models.json ownedBy bria 实证;FIBO 系列)
    pat(Kind::Starts, "fibo", ModelVendor::Briaai),
    pat(Kind::Starts, "nova-", ModelVendor::Nova),
    // `titan-*` = Amazon Titan 嵌入/文本线(参考实现 models.json ownedBy amazon 实证;
    //   与 `nova-*` 同属 Amazon 键,bedrock 虚线形态由 `Dot "amazon"` 承接)
    pat(Kind::Starts, "titan-", ModelVendor::Nova),
    // ── 图像 / 视频 / 音频作者 ───────────────────────────────────────────
    pat(Kind::Starts, "stable-", ModelVendor::Stability),
    pat(Kind::Starts, "sdxl", ModelVendor::Stability),
    pat(Kind::Starts, "sd3", ModelVendor::Stability),
    pat(Kind::Starts, "flux", ModelVendor::Flux),
    pat(Kind::Starts, "ideogram", ModelVendor::Ideogram),
    pat(Kind::Starts, "recraft", ModelVendor::Recraft),
    pat(Kind::Starts, "luma", ModelVendor::Luma),
    // `photon`/`photon-*` = Luma 视频线(参考实现 models.json ownedBy luma 实证;
    // 单名模型 + 后缀线,起点锚定互斥)
    pat(Kind::Starts, "photon", ModelVendor::Luma),
    pat(Kind::Starts, "runway", ModelVendor::Runway),
    pat(Kind::Starts, "pika", ModelVendor::Pika),
    pat(Kind::Starts, "midjourney", ModelVendor::Midjourney),
    pat(Kind::Starts, "elevenlabs", ModelVendor::Elevenlabs),
    pat(Kind::Starts, "fishaudio", ModelVendor::Fishaudio),
    pat(Kind::Starts, "fish-speech", ModelVendor::Fishaudio),
    pat(Kind::Starts, "suno", ModelVendor::Suno),
    pat(Kind::Starts, "udio", ModelVendor::Udio),
    pat(Kind::Starts, "coqui", ModelVendor::Coqui),
    pat(Kind::Starts, "jina", ModelVendor::Jina),
    pat(Kind::Starts, "voyage", ModelVendor::Voyage),
    pat(Kind::Starts, "bge", ModelVendor::Baai),
    pat(Kind::Starts, "aquila", ModelVendor::Baai),
    // ── 中国作者 ─────────────────────────────────────────────────────────
    pat(Kind::Starts, "glmv", ModelVendor::Glmv),
    pat(Kind::Starts, "glm", ModelVendor::Chatglm),
    pat(Kind::Starts, "chatglm", ModelVendor::Chatglm),
    pat(Kind::Starts, "codegeex", ModelVendor::Codegeex),
    pat(Kind::Starts, "cogview", ModelVendor::Cogview),
    pat(Kind::Starts, "cogvideo", ModelVendor::Cogvideo),
    pat(Kind::Starts, "cogvlm", ModelVendor::Glmv),
    pat(Kind::Starts, "qingyan", ModelVendor::Chatglm),
    pat(Kind::Starts, "qwq", ModelVendor::Qwen),
    pat(Kind::Starts, "qvq", ModelVendor::Qwen),
    pat(Kind::Starts, "tongyi", ModelVendor::Qwen),
    pat(Kind::Starts, "wanx", ModelVendor::Qwen),
    pat(Kind::Starts, "wan2", ModelVendor::Qwen),
    // 裸 `wan` 起点锚 = 阿里 Wan 视频线(wan-v2/v3 系,参考实现 ownedBy 实证;
    // wanx/wan2 两行在本行前先命中同键,顺序无关)
    pat(Kind::Starts, "wan", ModelVendor::Qwen),
    pat(Kind::Starts, "kimi", ModelVendor::Moonshot),
    // `k3-*` = Kimi Code 裸 K3 线(参考实现 kimi 模式 `/^(?:kimi|moonshot|k3(?:[-_.]|$))/i`
    // 零正则翻译;归一化把 `k3.5` 折为 `k3-5`,同锚覆盖)
    pat(Kind::Starts, "k3-", ModelVendor::Moonshot),
    pat(Kind::Starts, "abab", ModelVendor::Minimax),
    pat(Kind::Starts, "hailuo", ModelVendor::Minimax),
    pat(Kind::Starts, "baichuan", ModelVendor::Baichuan),
    pat(Kind::Starts, "step", ModelVendor::Stepfun),
    pat(Kind::Starts, "ernie", ModelVendor::Wenxin),
    pat(Kind::Starts, "wenxin", ModelVendor::Wenxin),
    pat(Kind::Starts, "baidu", ModelVendor::Wenxin),
    pat(Kind::Starts, "hunyuan", ModelVendor::Hunyuan),
    pat(Kind::Starts, "tencent", ModelVendor::Hunyuan),
    // XENON_V1 D9(业主第四十次后令⑥)+ OPAL_V1 D1 收编:混元 = `hunyuan-*` 与
    // `hy3`/`hy4` 版本化家族,另有 `hy-` 连字符线名形态(参考实现 hunyuan 模式
    // `/^(?:hunyuan|hy-|hy\d)/` 零正则翻译)。裸 `hy` **不**设锚:`hymba-*`(NVIDIA,
    // 本表已单独成行)与 `hyperbolic-*`(第三方托管)不得误中 —— 起点锚定即此语义。
    pat(Kind::Starts, "hy3", ModelVendor::Hunyuan),
    pat(Kind::Starts, "hy4", ModelVendor::Hunyuan),
    pat(Kind::Starts, "hy-", ModelVendor::Hunyuan),
    pat(Kind::Starts, "spark", ModelVendor::Spark),
    // PLUMBUM_V1 D1:`zeroone`(Provider 键)退役,零一万物统一归 lobe「模型方」键
    // `yi`;归一化把 `yi_` 折为 `yi-`,下划线形态同锚(`01-ai`/`01ai` 两行同键)。
    pat(Kind::Starts, "yi-", ModelVendor::Yi),
    pat(Kind::Starts, "sensenova", ModelVendor::Sensenova),
    pat(Kind::Starts, "sensechat", ModelVendor::Sensenova),
    pat(Kind::Starts, "sensevoice", ModelVendor::Sensenova),
    pat(Kind::Starts, "sensecoder", ModelVendor::Sensenova),
    pat(Kind::Starts, "doubao", ModelVendor::Doubao),
    // `kat-coder-*` = 字节火山 StreamLake 代码线(参考实现 models.json ownedBy
    // streamlake 实证 —— 字节系,归 doubao)
    pat(Kind::Starts, "kat-coder", ModelVendor::Doubao),
    // 豆包(Doubao)其余线(参考实现 doubao 模式 `/^(?:doubao|skylark|seed|seedance|seedream|ep-)/i`
    // 零正则翻译;`ep-` 太泛不设锚 —— 目录未收录则归 Other,不冒认)。
    pat(Kind::Starts, "skylark", ModelVendor::Doubao),
    pat(Kind::Starts, "seedance-", ModelVendor::Doubao),
    pat(Kind::Starts, "seedream-", ModelVendor::Doubao),
    pat(Kind::Starts, "seed-", ModelVendor::Doubao),
    pat(Kind::Starts, "internlm", ModelVendor::Internlm),
    pat(Kind::Starts, "rwkv", ModelVendor::Rwkv),
    pat(Kind::Starts, "mimo", ModelVendor::Xiaomimimo),
    pat(Kind::Starts, "xiaomi", ModelVendor::Xiaomimimo),
    pat(Kind::Starts, "longcat", ModelVendor::Longcat),
    pat(Kind::Starts, "skywork", ModelVendor::Skywork),
    pat(Kind::Starts, "tiangong", ModelVendor::Skywork),
    pat(Kind::Starts, "kwaipilot", ModelVendor::Kwaipilot),
    pat(Kind::Starts, "kling", ModelVendor::Kling),
    // `kolors` = 快手可图(lobe「模型方」键;与 Kling 应用键同厂,参考实现 ownedBy kling 实证)
    pat(Kind::Starts, "kolors", ModelVendor::Kolors),
    pat(Kind::Starts, "vidu", ModelVendor::Vidu),
    pat(Kind::Starts, "pixverse", ModelVendor::Pixverse),
    // ── THALLIUM_V1 D5.2 扩容键(先专后泛;前缀锚定防子串误中)──────────────
    pat(Kind::Starts, "alephalpha", ModelVendor::Alephalpha),
    pat(Kind::Starts, "assemblyai", ModelVendor::Assemblyai),
    pat(Kind::Starts, "universal-", ModelVendor::Assemblyai),
    pat(Kind::Starts, "deepl", ModelVendor::Deepl),
    pat(Kind::Starts, "doc2x", ModelVendor::Doc2x),
    pat(Kind::Starts, "docsearch", ModelVendor::Docsearch),
    pat(Kind::Starts, "infinigence", ModelVendor::Infinigence),
    pat(Kind::Starts, "livekit", ModelVendor::Livekit),
    pat(Kind::Starts, "nanobanana", ModelVendor::Nanobanana),
    pat(Kind::Starts, "vectorizer", ModelVendor::Vectorizerai),
];

/// YTTERBIUM_V1 D3(业主令③):模式表行投影 —— DB 种子派生专用。
///
/// 平台域仓储 `model_vendor_rules::builtin_seed` 按 `(kind, needle, key)`
/// 折叠成 `model_vendor_rules` 内置行(同键多 needle 经归一 `|` 连接;
/// wire 契约 `starts:`/`dot:` = [`Kind::Starts`]/[`Kind::Dot`]),与
/// `client::BUILTIN_PATTERNS` 投影同范式。**PATTERNS 本身禁改**(黄金语料
/// 1003 条的判定基准 —— 本投影只读不写、零语义漂移)。
pub const fn vendor_pattern_rows() -> &'static [(Kind, &'static str, ModelVendor)] {
    PATTERNS
}

// ─────────────────────────────────────────────────────────────────────────────
// 归一化链(OPAL_V1 D1;Rust/TS 双实现同形,黄金语料 parity 锁死)
// ─────────────────────────────────────────────────────────────────────────────

/// 聚合商/托管转发前缀(剥后剩余串才进模式匹配)。采用同类实现中的 `COMMON_AGGREGATOR_
/// PREFIXES`(normalize.ts)稳健子集,并按
/// `stripHostReprefix`(normalize.ts:159-174)补平台聚合。**真品牌前缀不在列**
/// (`deepseek-`/`minimax-` 剥了会把 `deepseek-chat` 误作 `chat`);本表每条 = 「托管
/// 方自己名字 + 被托管的原模型」形态,剥后剩余串是作者的模型 id。
static AGGREGATOR_PREFIXES: &[&str] = &[
    "blian-",
    "blian_",
    "aihubmix-",
    "aihub-",
    "ahm-",
    "alicloud-",
    "azure-",
    "baidu-",
    "cbs-",
    "cc-",
    "sf-",
    "web-",
    "deepinfra-",
    "groq-",
    "nvidia-",
    "sophnet-",
    "siliconflow-",
    "chutes-",
    "huoshan-",
    "coding-",
    "dmxapi-",
    "perplexity-",
    "ai21-",
    "openai-",
    "dmxapi_",
    "aistudio_",
    "databricks-",
    "cerebras-",
    "z-ai-",
    "umans-",
    "replicate-",
    "openrouter-",
    "together-",
    "fireworks-",
    "novita-",
];

/// 变体后缀(模式无关的通用词,剥至不动点)。刻意**收窄**自参考实现
/// `HYPHEN_VARIANT_SUFFIXES`(normalize.ts:73-99):参考实现清单里多数是厂商私有词
/// (`-ssvip/-aliyun/-huoshan/-tee/-fw/-di/-t/-reverse`),本表只剥**跨厂商通用**的
/// 模式词;SKU 档词(`-pro/-max/-lite/-flash/-large/-sonnet`)与家族词一律保留 ——
/// 剥错档词会把 `mistral-large` 剥成 `mistral`(档位消失),锚定模式下更危险。
/// `-turbo` 刻意不剥:`hy-turbo` 剥成裸 `hy` 会丢锚(腾讯混元线名形态)。
pub(crate) static VARIANT_SUFFIXES: &[&str] = &["-instruct", "-chat", "-preview", "-latest"];

/// 量化后缀(参考实现 `QUANTIZATION_SUFFIXES` normalize.ts:115-118 verbatim + 本地运行器
/// 常见档)。量化标记 = 同一逻辑模型的不同精度,剥除后可折叠冗余写法。
pub(crate) static QUANT_SUFFIXES: &[&str] = &[
    "-fp8", "-fp16", "-bf16", "-awq", "-int4", "-int8", "-gguf", "-gptq", "-q4", "-q4_0",
    "-q4_k_m", "-q4_k_s", "-q5", "-q5_k_m", "-q5_k_s", "-q6_k", "-q8", "-q8_0", "-q3_k_m", "-q2_k",
    "-f16",
];

/// 数字尾段是否形如合法日期快照(参考实现 `DATE_SNAPSHOT_PATTERN` normalize.ts:126-127
/// 零正则翻译;`-YYYY-MM-DD`/`-YYYYMMDD`/`-YYMMDD`/`-YYMM`/`-MMDD`,月 01-12 日 01-31
/// 才剥 —— 尺寸如 `-9b`/`-120b` 尾非纯数字串、`-2024` 的 MM=20 非法 ⇒ 恒保护)。
pub(crate) fn strip_legal_date_tail(s: &str) -> Option<&str> {
    let legal = |m: u8, d: u8| (1..=12).contains(&m) && (1..=31).contains(&d);
    // `-YYYY-MM-DD`(参考实现 `-20\d{2}-MM-DD` 形态;YY = 20xx)。注意 rfind('-')
    // 只能拿到**最后一段**,故 10 位带杠形态必须按「倒数第 11/第 6 位都是
    // '-'」判形,而不能依赖 rfind 尾段。
    let n = s.len();
    let b = s.as_bytes();
    if n >= 11 && b[n - 11] == b'-' && b[n - 6] == b'-' {
        let ymd = &s[n - 10..];
        let y: u32 = ymd[..4].parse().ok()?;
        let m: u8 = ymd[5..7].parse().ok()?;
        let d: u8 = ymd[8..].parse().ok()?;
        return ((2000..=2099).contains(&y) && legal(m, d)).then(|| &s[..n - 11]);
    }
    let dash = s.rfind('-')?;
    let tail = &s[dash + 1..];
    if !tail.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // `-YYYYMMDD`(8 位,参考实现 `-20\d{2}MMDD` 形态)
    if tail.len() == 8 && tail.starts_with("20") {
        let m: u8 = tail[4..6].parse().ok()?;
        let d: u8 = tail[6..].parse().ok()?;
        return legal(m, d).then(|| &s[..dash]);
    }
    // `-YYMMDD`(6 位,参考实现 `-2\dMMDD` 形态 —— YY 首位 2 才剥,`-120105` 类保护)
    if tail.len() == 6 && tail.as_bytes()[0] == b'2' {
        let m: u8 = tail[2..4].parse().ok()?;
        let d: u8 = tail[4..].parse().ok()?;
        return legal(m, d).then(|| &s[..dash]);
    }
    // `-YYMM`(5 位,参考实现 `-2\dMM` 形态 —— 与上同宽,月份校验后剥)
    if tail.len() == 5 && tail.as_bytes()[0] == b'2' {
        let m: u8 = tail[3..].parse().ok()?;
        return ((1..=12).contains(&m)).then(|| &s[..dash]);
    }
    // `-MMDD`(4 位,任意年)
    if tail.len() == 4 {
        let m: u8 = tail[..2].parse().ok()?;
        let d: u8 = tail[2..].parse().ok()?;
        return legal(m, d).then(|| &s[..dash]);
    }
    None
}

/// 模型 id 归一化链(单源;Rust/TS 双实现同形,parity 锁死)。
///
/// 六步(OPAL_V1 D1 裁定 1):小写 → `split('/')` 取末段(剥命名空间与聚合商主机) →
/// 剥聚合商前缀 → 剥合法日期后缀(合法月日才剥,尺寸恒保护) → 变体/量化剥至不动点
/// → 版本分隔符归一(`3.5/3,5/3p5/3_5 → 3-5`)+ 下划线折连字符。
pub fn normalize_model_id(model_id: &str) -> String {
    let mut s = model_id.trim().to_ascii_lowercase();
    // ⓪ 客户端上下文标记(`[1M]`):不是模型名的一部分(PLATINUM_V2 D1)
    if let Some(rest) = s.strip_suffix("[1m]") {
        let rest = rest.trim_end();
        if !rest.is_empty() {
            s = rest.to_string();
        }
    }
    // ① 命名空间剥除:取最后一个 `/` 段(上游把作者放命名空间位时,模型名才是判别位)
    if let Some(leaf) = s.rsplit('/').next() {
        if !leaf.is_empty() {
            s = leaf.to_string();
        }
    }
    // ② 聚合商前缀(静态声明表 + 目录 oracle:剥后串继续走模式匹配,剥空 = 无身份)
    for p in AGGREGATOR_PREFIXES {
        if let Some(rest) = s.strip_prefix(p) {
            if !rest.is_empty() {
                s = rest.to_string();
            }
            break;
        }
    }
    // ③ 尾部 `@tag`(参考实现 stripDateSnapshot 的 `/@.*$/` 形态,从首个 `@` 起剥;
    //    `gemini-2-0@001` → `gemini-2-0`)与合法日期剥至不动点
    if let Some(i) = s.find('@') {
        if !s[i + 1..].is_empty() {
            s.truncate(i);
        }
    }
    while let Some(rest) = strip_legal_date_tail(&s) {
        if rest.is_empty() || rest == s {
            break;
        }
        s = rest.to_string();
    }
    // ④ 变体/量化后缀剥至不动点(尺寸 `-9b` 类不在后缀表 ⇒ 恒保护)
    loop {
        let mut next = None;
        for sfx in VARIANT_SUFFIXES.iter().chain(QUANT_SUFFIXES) {
            if let Some(rest) = s.strip_suffix(sfx) {
                if !rest.is_empty() && rest != s {
                    next = Some(rest.to_string());
                    break;
                }
            }
        }
        match next {
            Some(n) => s = n,
            None => break,
        }
    }
    // ⑤ 版本分隔符归一(`3.5/3,5/3p5/3_5 → 3-5`)+ 下划线折连字符(HF 风格)
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    for i in 0..bytes.len() {
        let b = bytes[i];
        let prev_digit = i > 0 && bytes[i - 1].is_ascii_digit();
        let next_digit = i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit();
        // 下划线双语义 = 数字间版本分隔符 或 一般连字符折叠(HF 风格),两径同果。
        if (prev_digit && next_digit && (b == b'.' || b == b',' || b == b'p')) || b == b'_' {
            out.push('-');
        } else {
            out.push(b as char);
        }
    }
    out
}

/// 锚定命中判据(YTTERBIUM_V1 D3 令③:`Pattern` 结构体改 tuple 后按位解构,
/// 判定逻辑逐字不变 = 黄金语料 1003 条同判)。
fn pattern_hits((kind, needle, _): &(Kind, &'static str, ModelVendor), lower: &str) -> bool {
    match kind {
        Kind::Starts => lower.starts_with(needle),
        Kind::Dot => lower.split('.').any(|seg| seg.starts_with(needle)),
    }
}

/// 模型 id 原串 → 模型厂商键(落账写路径唯一调用点;纯函数,幂等)。
///
/// 空串 → [`ModelVendor::Unknown`](无锚不猜);未命中 → [`ModelVendor::Other`]
/// (不伪造;目录演进只影响新落账行,历史行稳定 = 报表可重现)。判定在
/// `normalize_model_id` 归一化串上做起点/点段锚定匹配,与前端镜像同形。
pub fn classify(model_id: &str) -> ModelVendor {
    let s = model_id.trim();
    if s.is_empty() {
        return ModelVendor::Unknown;
    }
    let lower = normalize_model_id(s);
    for p in PATTERNS {
        if pattern_hits(p, &lower) {
            return p.2;
        }
    }
    ModelVendor::Other
}

#[cfg(test)]
mod mendelevium_golden_tests {
    /// MENDELEVIUM_V1 D6(MD-34):归一化黄金语料 —— 与前端镜像
    /// `normalizeModelId`(hermes-web `src/lib/domain/modelvendor.ts`)**共读同一份夹具**:
    /// 本文件是唯一副本(OGANESSON_V1 T2.1 之前前端另持一份逐字相同的副本,只靠人工同步),
    /// 前端 `model-vendor-golden.spec.ts` 从同级检出读它。
    /// 任一侧算法漂移 ⇒ 本测试或前端同名测试即红(禁各写一份表)。
    #[test]
    fn normalize_model_id_matches_shared_golden_corpus() {
        let raw = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/model-id-golden.json"
        ));
        let doc: serde_json::Value =
            serde_json::from_str(raw).expect("golden fixture is valid JSON");
        let cases = doc
            .get("cases")
            .and_then(|c| c.as_array())
            .expect("cases array");
        assert!(cases.len() >= 10, "黄金语料下限自证(≥10 例)");
        for case in cases {
            let input = case.get("in").and_then(|v| v.as_str()).expect("in");
            let want = case.get("out").and_then(|v| v.as_str()).expect("out");
            assert_eq!(
                super::normalize_model_id(input),
                want,
                "normalize_model_id({input:?})"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    /// 黄金语料 parity(vitest 侧同读):语料随 crate 提交、`include_str!` 编译期读入,
    /// 双实现各跑同语料断言全等 = 契约(OP-02 臂)。
    #[derive(Deserialize)]
    struct Corpus {
        #[serde(rename = "entries")]
        entries: Vec<CorpusEntry>,
    }
    #[derive(Deserialize)]
    struct CorpusEntry {
        #[serde(rename = "id")]
        id: String,
        #[serde(rename = "v")]
        v: String,
    }

    #[test]
    fn golden_corpus_parity() {
        let raw = include_str!("../tests/fixtures/modelvendor_corpus.json");
        let corpus: Corpus = serde_json::from_str(raw)
            .expect("黄金语料 JSON 必须可解析(tests/fixtures/modelvendor_corpus.json)");
        assert!(
            corpus.entries.len() >= 400,
            "黄金语料须 ≥400 条,现值 {}",
            corpus.entries.len()
        );
        let mut seen = std::collections::HashSet::new();
        for e in &corpus.entries {
            assert!(
                ModelVendor::parse(&e.v).is_some(),
                "语料期望键不在闭集:{}({})",
                e.v,
                e.id
            );
            assert!(seen.insert(e.id.as_str()), "语料 id 重复:{}({})", e.id, e.v);
            let got = classify(&e.id);
            assert_eq!(
                got.as_str(),
                e.v,
                "语料分歧(id={}, 期望 {}) —— Rust 侧须与语料全等",
                e.id,
                e.v
            );
        }
    }

    /// 归一化链 golden vectors(六步各取样;与 TS 侧同语料同断言)。
    #[test]
    fn normalize_chain_golden() {
        // 命名空间剥除
        assert_eq!(normalize_model_id("openai/gpt-4o"), "gpt-4o");
        assert_eq!(normalize_model_id("deepseek-ai/DeepSeek-V3"), "deepseek-v3");
        // 聚合商前缀
        assert_eq!(normalize_model_id("azure-gpt-4o"), "gpt-4o");
        assert_eq!(
            normalize_model_id("siliconflow-01-ai/Yi-1.5-34B"),
            "yi-1-5-34b"
        );
        assert_eq!(normalize_model_id("openrouter/auto"), "auto");
        // 合法日期剥(月日合法才剥;`-9b` 尺寸恒保护;MMDD/YYMMDD/YYYYMMDD 三形态)
        assert_eq!(normalize_model_id("gpt-4o-2024-08-06"), "gpt-4o");
        assert_eq!(
            normalize_model_id("claude-sonnet-4-5-20250929"),
            "claude-sonnet-4-5"
        );
        assert_eq!(normalize_model_id("kimi-k2-250905"), "kimi-k2");
        assert_eq!(normalize_model_id("llava-v1.6-0802"), "llava-v1-6");
        // 尺寸恒保护(尾非纯数字串或月日非法):`-9b`/`-235b`/`-2024`(MM=20 非法)
        assert_eq!(normalize_model_id("glm-4-9b"), "glm-4-9b");
        assert_eq!(normalize_model_id("qwen3-235b"), "qwen3-235b");
        assert_eq!(normalize_model_id("gpt-4o-2024"), "gpt-4o-2024");
        // 变体/量化剥至不动点(`-turbo` 不剥 —— `hy-turbo` 剥成裸 `hy` 会丢锚)
        assert_eq!(normalize_model_id("mistral-large-latest"), "mistral-large");
        assert_eq!(normalize_model_id("deepseek-chat"), "deepseek");
        assert_eq!(normalize_model_id("gpt-4-turbo"), "gpt-4-turbo");
        assert_eq!(normalize_model_id("glm-4.5-fp8"), "glm-4-5");
        // 版本分隔符归一
        assert_eq!(normalize_model_id("claude-3.5-sonnet"), "claude-3-5-sonnet");
        assert_eq!(normalize_model_id("qwen3,5"), "qwen3-5");
        assert_eq!(normalize_model_id("gpt-4p5"), "gpt-4-5");
        // 下划线折连字符
        assert_eq!(normalize_model_id("yi_34b"), "yi-34b");
    }

    /// 闭集自洽:as_str 唯一、parse 可逆、display 全非空(ALL 表零漂移)。
    #[test]
    fn closed_set_self_consistent() {
        let mut seen = std::collections::HashSet::new();
        for k in ModelVendor::ALL {
            let s = k.as_str();
            assert!(
                !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
                "wire 值须为小写字母数字:{s}"
            );
            assert!(seen.insert(s), "重复 wire 值:{s}");
            assert_eq!(ModelVendor::parse(s), Some(k));
        }
        assert_eq!(seen.len(), ModelVendor::ALL.len());
        assert_eq!(ModelVendor::parse("no-such-key"), None);
        for k in ModelVendor::ALL {
            if !matches!(k, ModelVendor::Other | ModelVendor::Unknown) {
                assert!(!k.display_name().is_empty(), "{} 缺展示名", k.as_str());
            }
        }
    }

    /// 键 → 展示名投影:在册键必命中;other/unknown = None(前端 i18n)。
    #[test]
    fn display_of_projects_known_keys_only() {
        assert_eq!(ModelVendor::display_of("chatglm"), Some("ChatGLM (智谱)"));
        assert_eq!(ModelVendor::display_of("openai"), Some("OpenAI (ChatGPT)"));
        assert_eq!(ModelVendor::display_of("other"), None);
        assert_eq!(ModelVendor::display_of("unknown"), None);
        assert_eq!(ModelVendor::display_of("nope"), None);
    }

    /// 黄金用例:主流模型 id 实样(先专后泛的顺序即语义;改表必跑)。
    #[test]
    fn golden_mainstream_model_ids() {
        // OpenAI(含命名空间与 o 系前缀)
        assert_eq!(classify("gpt-4o"), ModelVendor::Openai);
        assert_eq!(classify("gpt-5-mini"), ModelVendor::Openai);
        assert_eq!(classify("chatgpt-4o-latest"), ModelVendor::Openai);
        assert_eq!(classify("o3-mini"), ModelVendor::Openai);
        assert_eq!(classify("o4-mini"), ModelVendor::Openai);
        assert_eq!(classify("codex-mini-latest"), ModelVendor::Codex);
        assert_eq!(classify("dall-e-3"), ModelVendor::Dalle);
        assert_eq!(classify("whisper-1"), ModelVendor::Openai);
        assert_eq!(classify("text-embedding-3-large"), ModelVendor::Openai);
        assert_eq!(classify("openai/gpt-4o"), ModelVendor::Openai);
        // 日期后缀剥除后仍正判(OPAL_D1 判据例一)
        assert_eq!(classify("gpt-4o-2024-08-06"), ModelVendor::Openai);
        // Claude / Google / Meta / xAI
        assert_eq!(classify("claude-sonnet-4-5"), ModelVendor::Claude);
        assert_eq!(classify("anthropic.claude-3-5-sonnet"), ModelVendor::Claude);
        assert_eq!(classify("gemini-2.5-pro"), ModelVendor::Gemini);
        assert_eq!(classify("gemma-3-27b"), ModelVendor::Gemma);
        assert_eq!(classify("nano-banana"), ModelVendor::Nanobanana);
        assert_eq!(classify("meta-llama/Llama-3-70b"), ModelVendor::Meta);
        assert_eq!(classify("llama-4-scout"), ModelVendor::Meta);
        assert_eq!(classify("grok-4"), ModelVendor::Grok);
        assert_eq!(classify("xai/grok-3"), ModelVendor::Grok);
        // DeepSeek / Mistral / Commanda / 国际
        assert_eq!(classify("deepseek-chat"), ModelVendor::Deepseek);
        assert_eq!(classify("deepseek-ai/DeepSeek-V3"), ModelVendor::Deepseek);
        assert_eq!(classify("deepseek-r1"), ModelVendor::Deepseek);
        // OPAL_D1 判据例二:先专后泛不破(deepseek 蒸馏 qwen 仍是 deepseek 的作品)
        assert_eq!(
            classify("deepseek-r1-distill-qwen-32b"),
            ModelVendor::Deepseek
        );
        assert_eq!(classify("mistral-large-latest"), ModelVendor::Mistral);
        assert_eq!(classify("mixtral-8x7b"), ModelVendor::Mistral);
        assert_eq!(classify("codestral-latest"), ModelVendor::Mistral);
        assert_eq!(classify("ministral-8b"), ModelVendor::Mistral);
        assert_eq!(classify("command-r-plus"), ModelVendor::Commanda);
        assert_eq!(classify("us.cohere.command-r"), ModelVendor::Commanda);
        assert_eq!(classify("aya-expanse-32b"), ModelVendor::Aya);
        assert_eq!(classify("jamba-1.5-large"), ModelVendor::Ai21);
        assert_eq!(classify("sonar-pro"), ModelVendor::Perplexity);
        assert_eq!(classify("phi-4"), ModelVendor::Microsoft);
        assert_eq!(classify("phi-3-mini"), ModelVendor::Microsoft);
        // `gpt-oss-*` = OpenAI 开源权重线(参考实现 models.json ownedBy openai 实证;
        // 2025-08 发布 gpt-oss-20b/120b,非微软产物)—— 归 OpenAI 系
        assert_eq!(classify("gpt-oss-20b"), ModelVendor::Openai);
        assert_eq!(classify("gpt-oss-120b"), ModelVendor::Openai);
        assert_eq!(classify("nemotron-70b"), ModelVendor::Nvidia);
        assert_eq!(classify("hymba-1.5b"), ModelVendor::Nvidia);
        assert_eq!(classify("dbrx-instruct"), ModelVendor::Databricks);
        assert_eq!(classify("snowflake-arctic-embed"), ModelVendor::Snowflake);
        assert_eq!(classify("granite-3.1-8b"), ModelVendor::Ibm);
        assert_eq!(classify("exaone-3.5"), ModelVendor::Lg);
        assert_eq!(classify("solar-pro"), ModelVendor::Upstage);
        assert_eq!(classify("falcon-180b"), ModelVendor::Tii);
        assert_eq!(classify("yandexgpt"), ModelVendor::Yandex);
        assert_eq!(classify("lfm-7b"), ModelVendor::Liquid);
        assert_eq!(classify("Nous-Hermes-2-Mixtral"), ModelVendor::Nousresearch);
        // 微调品牌先于基座家族
        assert_eq!(classify("dolphin-mixtral"), ModelVendor::Dolphin);
        // Amazon Nova(bedrock 虚线形态 + 裸前缀)+ Titan 线
        assert_eq!(classify("us.amazon.nova-lite-v1:0"), ModelVendor::Nova);
        assert_eq!(classify("nova-pro"), ModelVendor::Nova);
        assert_eq!(classify("titan-embed-g1-text-02"), ModelVendor::Nova);
        // Commanda For AI 开放权重线
        assert_eq!(classify("c4ai-embedding-2-2024"), ModelVendor::Aya);
        // 嵌入/图像/视频作者
        assert_eq!(classify("bge-m3"), ModelVendor::Baai);
        assert_eq!(classify("voyage-3"), ModelVendor::Voyage);
        assert_eq!(classify("jina-embeddings-v3"), ModelVendor::Jina);
        assert_eq!(classify("stable-diffusion-3.5"), ModelVendor::Stability);
        assert_eq!(classify("sdxl"), ModelVendor::Stability);
        assert_eq!(classify("FLUX.1-dev"), ModelVendor::Flux);
        assert_eq!(classify("flux.1-schnell"), ModelVendor::Flux);
        assert_eq!(classify("ideogram-v2"), ModelVendor::Ideogram);
        assert_eq!(classify("recraft-v3"), ModelVendor::Recraft);
        assert_eq!(classify("kling-v2-master"), ModelVendor::Kling);
        assert_eq!(classify("vidu-q1"), ModelVendor::Vidu);
        assert_eq!(classify("pixverse-v4"), ModelVendor::Pixverse);
        assert_eq!(classify("elevenlabs-tts"), ModelVendor::Elevenlabs);
        assert_eq!(classify("fish-speech-1.5"), ModelVendor::Fishaudio);
        assert_eq!(classify("suno-v4"), ModelVendor::Suno);
    }

    /// 黄金用例:中国作者(业主令③点名域;含 lobe 别名收编形态)。
    #[test]
    fn golden_chinese_model_vendors() {
        assert_eq!(classify("glm-4.5"), ModelVendor::Chatglm);
        assert_eq!(classify("glm-5.2"), ModelVendor::Chatglm);
        // OPAL_D1 判据例三:尺寸保护(`-9b` 不被当作日期/变体剥除,glm 家族归 ChatGLM)
        assert_eq!(classify("glm-4-9b"), ModelVendor::Chatglm);
        assert_eq!(classify("chatglm3-6b"), ModelVendor::Chatglm);
        assert_eq!(classify("zhipu/glm-4"), ModelVendor::Chatglm);
        assert_eq!(classify("cogvideox-2"), ModelVendor::Cogvideo);
        assert_eq!(classify("codegeex-4"), ModelVendor::Codegeex);
        assert_eq!(classify("qwen3-max"), ModelVendor::Qwen);
        assert_eq!(classify("Qwen/Qwen2.5-72B"), ModelVendor::Qwen);
        assert_eq!(classify("qwq-32b"), ModelVendor::Qwen);
        assert_eq!(classify("qvq-72b-preview"), ModelVendor::Qwen);
        assert_eq!(classify("wanx-v1"), ModelVendor::Qwen);
        assert_eq!(classify("wan2.1-t2v"), ModelVendor::Qwen);
        assert_eq!(classify("kimi-k2-instruct"), ModelVendor::Moonshot);
        assert_eq!(classify("moonshot-v1-8k"), ModelVendor::Moonshot);
        assert_eq!(classify("MiniMax-M2"), ModelVendor::Minimax);
        assert_eq!(classify("abab6.5s-chat"), ModelVendor::Minimax);
        assert_eq!(classify("hailuo-02"), ModelVendor::Minimax);
        assert_eq!(classify("Baichuan2-13B"), ModelVendor::Baichuan);
        assert_eq!(classify("step-2-16k"), ModelVendor::Stepfun);
        assert_eq!(classify("step3"), ModelVendor::Stepfun);
        assert_eq!(classify("ernie-4.5"), ModelVendor::Wenxin);
        assert_eq!(classify("wenxinworkshop"), ModelVendor::Wenxin);
        assert_eq!(classify("hunyuan-turbos"), ModelVendor::Hunyuan);
        // XENON_V1 D9 + OPAL_V1 D1 收编:混元 = `hunyuan-*`/`hy3`/`hy4`/`hy-`;
        // 裸 `hy` 不设锚 ⇒ `hyperbolic-*`(第三方托管)不误中;`hymba-*` = NVIDIA
        // 断言见 golden_mainstream_model_ids
        assert_eq!(classify("hy3"), ModelVendor::Hunyuan);
        assert_eq!(classify("hy3-x"), ModelVendor::Hunyuan);
        assert_eq!(classify("hy4-preview"), ModelVendor::Hunyuan);
        assert_eq!(classify("hy-turbo"), ModelVendor::Hunyuan);
        assert_eq!(classify("hyperbolic-nano"), ModelVendor::Other);
        assert_eq!(classify("sparkdesk-v3.5"), ModelVendor::Spark);
        assert_eq!(classify("yi-34b"), ModelVendor::Yi);
        assert_eq!(classify("yi-lightning"), ModelVendor::Yi);
        assert_eq!(classify("01-ai/Yi-1.5-34B"), ModelVendor::Yi);
        assert_eq!(classify("sensechat-5"), ModelVendor::Sensenova);
        assert_eq!(classify("doubao-pro-32k"), ModelVendor::Doubao);
        // 字节其余线(参考实现 doubao 模式同源)
        assert_eq!(classify("seed-1-pro"), ModelVendor::Doubao);
        assert_eq!(classify("seedance-1-0-pro"), ModelVendor::Doubao);
        assert_eq!(classify("seedream-3.0"), ModelVendor::Doubao);
        assert_eq!(classify("skylark2-pro-32k"), ModelVendor::Doubao);
        assert_eq!(classify("internlm2-20b"), ModelVendor::Internlm);
        assert_eq!(classify("rwkv-6"), ModelVendor::Rwkv);
        assert_eq!(classify("MiMo-7B-RL"), ModelVendor::Xiaomimimo);
        assert_eq!(classify("longcat-flash"), ModelVendor::Longcat);
        assert_eq!(classify("skywork-13b"), ModelVendor::Skywork);
        assert_eq!(classify("kwaipilot-a"), ModelVendor::Kwaipilot);
        // 业主令③点名的 AgnesAI(测试上游 agnes-2.0-flash ⇒ 呈现面图标可达性)
        assert_eq!(classify("agnes-2.0-flash"), ModelVendor::Agnesai);
        assert_eq!(classify("agnesai/agnes-2.5"), ModelVendor::Agnesai);
    }

    /// 哨兵与误中防御:起点锚定、空串不猜、未收录归其它。
    #[test]
    fn sentinels_and_misfire_guards() {
        assert_eq!(classify(""), ModelVendor::Unknown);
        assert_eq!(classify("   "), ModelVendor::Unknown);
        assert_eq!(classify("my-private-llm"), ModelVendor::Other);
        // 起点锚定:含 "phi"/"step" 子串但不以其开头 ⇒ 不得误中(v2 锚定改判后仍成立)
        assert_eq!(classify("delphi-7"), ModelVendor::Other);
        assert_eq!(classify("two-step-rl"), ModelVendor::Other);
        // "o1" 起点锚定不匹配中缀
        assert_eq!(classify("gpt-4o-2024"), ModelVendor::Openai);
        // llama 误中面:llava 不在目录(社区作品,不冒认 Meta)
        assert_eq!(classify("llava-1.6"), ModelVendor::Other);
        // qwen 系与ERNIE 大小写归一
        assert_eq!(classify("ERNIE-4.5-turbo"), ModelVendor::Wenxin);
        // "spark" 是起点锚定:sparkdesk 归讯飞
        assert_eq!(classify("SparkDesk-lite"), ModelVendor::Spark);
        // bedrock 虚线 ARN 的全局区域段(点段锚定)
        assert_eq!(classify("global.meta.llama3-70b"), ModelVendor::Meta);
        assert_eq!(
            classify("us.anthropic.claude-sonnet-4-5-v1:0"),
            ModelVendor::Claude
        );
    }

    /// YTTERBIUM_V1 D3(业主令③):模式表投影同形单测 —— 行数守恒、kind 恒在
    /// 闭集、needle 小写且非空(DB 种子派生面的形态契约;判定语义仍由上方
    /// 黄金语料/黄金用例两测试锁死,本测试只验投影形状)。
    #[test]
    fn vendor_pattern_rows_projection_shape() {
        let rows = vendor_pattern_rows();
        assert!(!rows.is_empty(), "模式表投影不得为空");
        for (kind, needle, vendor) in rows {
            assert!(
                !needle.is_empty()
                    && needle.chars().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.')
                    }),
                "needle 须小写 ASCII(数字/连字符/下划线/点):{needle}"
            );
            assert!(
                ModelVendor::parse(vendor.as_str()).is_some(),
                "键须在闭集:{}",
                vendor.as_str()
            );
            assert!(
                matches!(kind, Kind::Starts | Kind::Dot),
                "kind 仅 starts/dot 两态"
            );
            // Other/Unknown 双哨兵不产匹配行(无锚/未收录是分类出参,不是 needle)
            assert!(!matches!(vendor, ModelVendor::Other | ModelVendor::Unknown));
        }
        // 与静态 PATTERNS 同源同数(投影即表本身,禁第二张表)
        assert_eq!(rows.len(), PATTERNS.len());
    }
}
