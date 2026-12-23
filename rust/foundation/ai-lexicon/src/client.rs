//! 客户端身份目录(ZIRCONIUM_V1 D1 / 审计 A-03;单一事实源)。
//!
//! **病灶**:宿主调用记录的用户代理列(050)只有原串 —— 分组按 UA 逐串独立成组
//! (`usage_spec.rs` 旧 `GroupDim::Client = NULLIF(l.user_agent,'')`),同一客户端
//! 的 `claude-code/1.9` 与 `claude-code/2.0` 是两组,未收录的客户端各有各的名字,
//! 「市面上主流客户端」无处内置。旧形态在前端做标签投影
//! (hermes-web `src/lib/domain/clientName.ts` 正则表)= 第二实现 + 服务端不可分组。
//!
//! **本模块** = 归一目录的唯一声明位:调用落账时把 UA 原串归一为闭集键
//! (`client_key` 列,迁移 058),分组/过滤/呈现全部吃键;原串仍留在
//! `user_agent` 列 —— 「派生值不得吃掉事实」(INDIUM D1 判例),明细永远可回看。
//!
//! # PLUMBUM_V1 D1(第七十一次业主令⑩,2026-10-16)——**值域改建到 lobe「应用」列表**
//!
//! 业主令(逐字):「**客户端识别功能的客户端要求仅仅是 lobe 的「应用」列表**」。
//! 旧形态是**自建指纹闭集**(42 键:含 `curl`/`python`/`go-http`/`undici`/`browser`/
//! `android` 等运行时与 SDK 串,以及 `ai-sdk`/`openai-sdk`/`codex` 等
//! lobe 池中根本没有的键,键名还与 lobe 分叉)⇒ ① 与 lobe 列表不同源;
//! ② 图标缺位(审计 PB-33:42 具名客户端里 22 枚无图,`zcode` 即在其中 ——
//! lobe 里叫 `zai`);③ 键名分叉(`claude-code` vs `claudecode`、`roo-code` vs
//! `roocode`、`gemini-cli` vs `geminicli`、`kilo-code` vs `kilocode`)。
//!
//! **现值域 = lobe「应用」列表的键**(hermes-web `src/lib/brandAssets.gen.ts` 的
//! `category === 'Application'`),逐键机械对账、零自造:
//! * 键名与 lobe 逐字同形(图标 = 键直出,零第二映射);
//! * **不具应用身份的 UA 串**(HTTP 库 / SDK / 运行时 / 自建中转)统一归 `Other`
//!   —— 业主口径下「它们不是 lobe 应用」;事实不丢(原串仍在 `user_agent` 列),
//!   丢掉的只是「为未收录形态伪造具名身份」;
//! * 判据:`scripts/validation/identity_sets.mjs`(闭集 ⊆ lobe 应用列表,双向差集)。
//!
//! 规则(有序匹配,先专后泛):
//! * **未收录 = `Other`(其它)**、**未上报 = `Unknown`(未知)** —— 空串不猜身份,
//!   与 `utils::user_agent_from_headers`「不伪造」同律;
//! * 客户端想被区分,正确做法是改它自己的 User-Agent(登记 §2.5-4:网关不新增
//!   第二自报头采集面);
//! * 目录演进只影响**新落账行**(历史行 `client_key` 稳定 = 报表可重现);
//!   全量重算走管理端回填端点(幂等,同 `rebuild_rollup` 判例)。

/// 客户端键闭集(= wire 出参值域 = lobe 应用键域;宿主调用记录的客户端键列即此闭集)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClientKey {
    /// Z.ai(lobe `zai`;旧自建键 `zcode` 已并入)
    Zai,
    Claudecode,
    Cursor,
    Roocode,
    Cline,
    Kilocode,
    Windsurf,
    Geminicli,
    Copilot,
    Opencode,
    Qoder,
    Openclaw,
    Cherrystudio,
    Openwebui,
    Dify,
    Trae,
    Sillytavern,
    Langchain,
    Poe,
    /// 未收录客户端 / 不具 lobe 应用身份(统一归并;禁止为未收录串伪造具名身份)
    Other,
    /// 未上报(空 UA;与 `Other` 互斥)
    Unknown,
}

impl ClientKey {
    /// 闭集唯一枚举位(展示/文档/断言都从这里派生;新增键只改本表)。
    pub const ALL: [ClientKey; 21] = [
        Self::Zai,
        Self::Claudecode,
        Self::Cursor,
        Self::Roocode,
        Self::Cline,
        Self::Kilocode,
        Self::Windsurf,
        Self::Geminicli,
        Self::Copilot,
        Self::Opencode,
        Self::Qoder,
        Self::Openclaw,
        Self::Cherrystudio,
        Self::Openwebui,
        Self::Dify,
        Self::Trae,
        Self::Sillytavern,
        Self::Langchain,
        Self::Poe,
        Self::Other,
        Self::Unknown,
    ];

    /// wire 值(= lobe 应用键;哨兵 `other`/`unknown` 不在 lobe 列表内,为本域固有)。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Zai => "zai",
            Self::Claudecode => "claudecode",
            Self::Cursor => "cursor",
            Self::Roocode => "roocode",
            Self::Cline => "cline",
            Self::Kilocode => "kilocode",
            Self::Windsurf => "windsurf",
            Self::Geminicli => "geminicli",
            Self::Copilot => "copilot",
            Self::Opencode => "opencode",
            Self::Qoder => "qoder",
            Self::Openclaw => "openclaw",
            Self::Cherrystudio => "cherrystudio",
            Self::Openwebui => "openwebui",
            Self::Dify => "dify",
            Self::Trae => "trae",
            Self::Sillytavern => "sillytavern",
            Self::Langchain => "langchain",
            Self::Poe => "poe",
            Self::Other => "other",
            Self::Unknown => "unknown",
        }
    }

    /// 反解析(测试与运维面用;非法值 = None,不猜)。
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|k| k.as_str() == s)
    }
}

/// 匹配模式:前缀(锚定,防子串误中)优于包含。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Prefix,
    Contains,
}

/// 运行时匹配规则(D11 起注册表快照的行载体;内置面 = [`BUILTIN_PATTERNS`] 派生)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub mode: Mode,
    pub needle: String,
    /// 命中所归的键(客户端键闭集成员 ∨ 管理面新增白名单键)。
    pub key: String,
}

/// 有序匹配表(先专后泛;顺序即语义,改动须跑黄金用例)。
/// needle 一律小写 ASCII;匹配对 UA 做 ASCII 小写归一。
///
/// **值域纪律(PLUMBUM_V1 D1)**:目标键必须是 lobe「应用」键(与
/// hermes-web `src/lib/brandAssets.gen.ts` 的 `category === 'Application'` 逐键等值,
/// 由 `scripts/validation/identity_sets.mjs` 双向对账)。**禁**在此新增
/// 「HTTP 库 / SDK / 运行时 / 自建中转」类自建键 —— 它们没有 lobe 应用身份,
/// 统一落 `Other`(业主令⑩:客户端识别只认 lobe 应用列表)。
pub static BUILTIN_PATTERNS: &[(Mode, &str, &str)] = &[
    // ── 编码 Agent / CLI ────────────────────────────────────────────────
    // 先专后泛:`claude-code`/`claude-cli` 必须先于裸 `claude`
    (Mode::Contains, "claude-code", "claudecode"),
    (Mode::Contains, "claude-cli", "claudecode"),
    (Mode::Contains, "claudecode", "claudecode"),
    // 先专后泛:`roo-cline`/`kilo-code` 必须先于裸 `cline`
    (Mode::Contains, "roo-cline", "roocode"),
    (Mode::Contains, "roo-code", "roocode"),
    (Mode::Prefix, "roocode/", "roocode"),
    (Mode::Contains, "kilo-code", "kilocode"),
    (Mode::Prefix, "kilocode/", "kilocode"),
    (Mode::Contains, "cline/", "cline"),
    (Mode::Contains, "gemini-cli", "geminicli"),
    (Mode::Contains, "geminicli", "geminicli"),
    (Mode::Prefix, "cursor/", "cursor"),
    (Mode::Contains, "cursor-agent", "cursor"),
    (Mode::Prefix, "windsurf/", "windsurf"),
    (Mode::Prefix, "codeium/", "windsurf"),
    (Mode::Contains, "opencode", "opencode"),
    (Mode::Prefix, "qoder/", "qoder"),
    (Mode::Contains, "openclaw", "openclaw"),
    (Mode::Contains, "trae", "trae"),
    // ── 桌面客户端 / 自托管 UI ──────────────────────────────────────────
    (Mode::Contains, "cherrystudio", "cherrystudio"),
    (Mode::Contains, "cherry-studio", "cherrystudio"),
    (Mode::Contains, "open-webui", "openwebui"),
    (Mode::Contains, "open webui", "openwebui"),
    (Mode::Prefix, "openwebui/", "openwebui"),
    (Mode::Contains, "dify", "dify"),
    (Mode::Contains, "sillytavern", "sillytavern"),
    // ── 应用平台 / 框架(有 lobe 应用身份者)────────────────────────────
    (Mode::Contains, "langchain", "langchain"),
    (Mode::Prefix, "poe/", "poe"),
    (Mode::Contains, "copilot", "copilot"),
    // ── Z.ai 官方 CLI（旧自建键 `zcode` → lobe 应用键 `zai`）────────────
    (Mode::Contains, "zcode", "zai"),
    (Mode::Prefix, "zai/", "zai"),
];

/// 内置展示名(key → 权威英文名;**逐字取自 lobe 上游 title**,管理面行名直接吃它,
/// 前端零词典投影)。见 hermes-web `src/lib/brandAssets.gen.ts` 的 `title` 字段。
pub static BUILTIN_DISPLAY: &[(&str, &str)] = &[
    ("zai", "Z.ai"),
    ("claudecode", "Claude Code"),
    ("cursor", "Cursor"),
    ("roocode", "RooCode"),
    ("cline", "Cline"),
    ("kilocode", "Kilo Code"),
    ("windsurf", "Windsurf"),
    ("geminicli", "Gemini CLI"),
    ("copilot", "Microsoft Copilot"),
    ("opencode", "opencode"),
    ("qoder", "Qoder"),
    ("openclaw", "OpenClaw (MoltBot/ClawdBot)"),
    ("cherrystudio", "Cherry Studio"),
    ("openwebui", "OpenWebUI"),
    ("dify", "Dify"),
    ("trae", "TRAE"),
    ("sillytavern", "SillyTavern"),
    ("langchain", "LangChain"),
    ("poe", "Poe"),
];

/// 内置白名单键(管理面 restore 的全量;闭集键 + 新增内置键)。
pub fn builtin_names() -> impl Iterator<Item = (&'static str, &'static str)> {
    BUILTIN_DISPLAY.iter().map(|&(k, d)| (k, d))
}

/// 内置匹配规则(注册表兜底与静态面派生共用;顺序 = [`BUILTIN_PATTERNS`] 声明序)。
pub fn builtin_rules() -> Vec<Rule> {
    BUILTIN_PATTERNS
        .iter()
        .map(|&(mode, needle, key)| Rule {
            mode,
            needle: needle.to_string(),
            key: key.to_string(),
        })
        .collect()
}

/// UA 原串 → 键字符串(运行时注册表面;**落账写路径唯一入口**,D11 起经
/// `usage::client_registry` 读快照;本纯函数供快照与测试复用)。
///
/// 空串 → "unknown"(未上报不猜);未命中 → "other"(不伪造)。
pub fn classify_with(ua: &str, rules: &[Rule]) -> String {
    let s = ua.trim();
    if s.is_empty() {
        return String::from("unknown");
    }
    let lower = s.to_ascii_lowercase();
    for r in rules {
        let hit = match r.mode {
            Mode::Prefix => lower.starts_with(&r.needle),
            Mode::Contains => lower.contains(&r.needle),
        };
        if hit {
            return r.key.clone();
        }
    }
    String::from("other")
}

/// UA 原串 → 客户端键(静态内置面;黄金用例契约面。闭集可解析 → 枚举;
/// 新增内置键(不在闭集)命中 → [`ClientKey::Other`] —— 与「未收录不伪造」同律,
/// 由 [`classify_with`]/运行时注册表承担新键)。
///
/// 空串 → [`ClientKey::Unknown`](未上报不猜);未命中 → [`ClientKey::Other`](不伪造)。
pub fn classify(ua: &str) -> ClientKey {
    let s = ua.trim();
    if s.is_empty() {
        return ClientKey::Unknown;
    }
    let lower = s.to_ascii_lowercase();
    for (mode, needle, key) in BUILTIN_PATTERNS {
        let hit = match mode {
            Mode::Prefix => lower.starts_with(needle),
            Mode::Contains => lower.contains(needle),
        };
        if hit {
            return ClientKey::parse(key).unwrap_or(ClientKey::Other);
        }
    }
    ClientKey::Other
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 闭集自洽:as_str 唯一、parse 可逆(ALL 表与 wire 值零漂移)。
    #[test]
    fn closed_set_self_consistent() {
        let mut seen = std::collections::HashSet::new();
        for k in ClientKey::ALL {
            let s = k.as_str();
            assert!(!s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c == '-'));
            assert!(seen.insert(s), "重复 wire 值:{s}");
            assert_eq!(ClientKey::parse(s), Some(k));
        }
        assert_eq!(seen.len(), ClientKey::ALL.len());
        assert_eq!(ClientKey::parse("no-such-key"), None);
    }

    /// 黄金用例:主流客户端 UA 实样(先专后泛的顺序即语义;改表必跑)。
    #[test]
    fn golden_mainstream_clients() {
        assert_eq!(classify("ZCode/1.4.2 (linux)"), ClientKey::Zai);
        assert_eq!(
            classify("claude-cli/1.0.60 (external, cli)"),
            ClientKey::Claudecode
        );
        assert_eq!(classify("claude-code/2.1.5"), ClientKey::Claudecode);
        assert_eq!(classify("Cursor/0.48 (Chat)"), ClientKey::Cursor);
        assert_eq!(classify("roo-cline/3.20.0"), ClientKey::Roocode);
        assert_eq!(classify("RooCode/1.0"), ClientKey::Roocode);
        assert_eq!(classify("kilo-code/4.0"), ClientKey::Kilocode);
        assert_eq!(classify("gemini-cli/0.5.0"), ClientKey::Geminicli);
        assert_eq!(classify("Cline/3.1.0"), ClientKey::Cline);
        assert_eq!(classify("Windsurf/1.2"), ClientKey::Windsurf);
        assert_eq!(classify("opencode/0.5.0"), ClientKey::Opencode);
        assert_eq!(classify("Qoder/1.0"), ClientKey::Qoder);
        assert_eq!(classify("CherryStudio/1.4.0"), ClientKey::Cherrystudio);
        assert_eq!(classify("Open WebUI/0.4.0"), ClientKey::Openwebui);
        assert_eq!(classify("Dify/1.0"), ClientKey::Dify);
        assert_eq!(classify("SillyTavern/1.12.2"), ClientKey::Sillytavern);
        assert_eq!(classify("langchain-core/0.3.10"), ClientKey::Langchain);
        assert_eq!(classify("Poe/1.0.0"), ClientKey::Poe);
        assert_eq!(classify("TRAE/1.0"), ClientKey::Trae);
        assert_eq!(classify(""), ClientKey::Unknown);
    }

    /// **PLUMBUM_V1 D1 判据(业主令⑩)**:不具 lobe 应用身份的 UA —— HTTP 库 /
    /// SDK / 运行时 / 自建中转 —— 一律归 `Other`,**不得**再产出自建具名键
    /// (旧形态 42 键里有 23 枚此类)。这些 UA 原串仍由宿主落账留存,
    /// 事实不丢;丢掉的只是「伪造身份」。
    #[test]
    fn non_application_uas_collapse_to_other() {
        for ua in [
            "curl/8.5.0",
            "python-requests/2.32.3",
            "Go-http-client/1.1",
            "undici/6.19.2",
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36",
            "okhttp/4.12.0",
            "Java/17.0.9",
            "PostmanRuntime/7.40.0",
            "insomnia/2024.5.0",
            "HTTPie/3.2.1",
            "chainlit/1.2.0",
            "ai/4.0.0 (Vercel AI SDK)",
            "OpenAI/1.40.0",
            "acme-client/1.0",
            "example-agent/0.6.0",
            "Chatbox/1.9.0",
            "NextChat/2.15.0",
            "LibreChat/0.7.0",
            "LobeChat/1.0.0",
            "Jan/0.5.5",
            "Zed/0.150.0",
            "aider/0.60.0",
            "continue/0.9.0",
            "codex_cli_rs/0.9.0",
        ] {
            assert_eq!(classify(ua), ClientKey::Other, "UA 应归其它:{ua}");
        }
    }

    /// 内置名全量 = lobe 应用键逐字(BUILTIN_DISPLAY 与闭集键域等值)。
    #[test]
    fn builtin_display_covers_closed_set() {
        let names: Vec<&str> = builtin_names().map(|(k, _)| k).collect();
        assert_eq!(names.len(), 19, "内置应用键 19 枚(值域 = lobe 应用列表)");
        for k in ClientKey::ALL {
            let key = k.as_str();
            if key == "other" || key == "unknown" {
                assert!(!names.contains(&key), "哨兵不入内置白名单:{key}");
            } else {
                assert!(names.contains(&key), "闭集键必须在内置白名单:{key}");
            }
        }
        // 每条规则的目标键都必须在内置白名单(禁孤立规则 ⇒ 禁静默自造键)。
        for r in builtin_rules() {
            assert!(
                names.contains(&r.key.as_str()),
                "规则目标键不在值域内(自造键禁止):{}",
                r.key
            );
        }
    }
}
