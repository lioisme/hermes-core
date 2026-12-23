//! BOHRIUM_V1 D5(令⑤,契约 §B1-4/V-BH4):凭据级出网代理客户端工厂 —— 代理
//! 客户端构建**单源**(驱动零自建,契约三 C10 延伸;驱动/脚手架经本模块取代理
//! 客户端,直连客户端仍由装配根注入,两轨并行)。
//!
//! 设计判据(通用代理连接池语义):
//! * 缓存键 = `scheme://host:port`(**不含凭据**)+ 传输档(h1)—— 凭据不同的
//!   同一代理复用连接池;
//! * LRU 有界(上限 24,按使用时钟淘汰);
//! * `socks5` 重映射 `socks5h`(远端 DNS);
//! * **无总超时**(SSE 安全;连接超时随 [`init`] 注入,与直连同档);
//! * 构建在锁外(socks5 代理解析可能阻塞 DNS);
//! * 构建/语法失败 = 返回 Err,调用方 fail-closed 终止本次尝试(不回退直连);
//!   运行期代理不可达 = Transport 错误入既有故障转移(契约 §B1-4.3)。
//!
//! 本模块**零厂商名、零业务语义**(trait 层中立性;ADR 记录设计判据)。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use super::DriverError;

const MAX_CLIENTS: usize = 24;

struct FactoryInner {
    connect_timeout: Duration,
    entries: HashMap<String, (reqwest::Client, u64)>,
    clock: u64,
}

static FACTORY: OnceLock<Mutex<FactoryInner>> = OnceLock::new();

fn factory() -> &'static Mutex<FactoryInner> {
    FACTORY.get_or_init(|| {
        Mutex::new(FactoryInner {
            connect_timeout: Duration::from_secs(30),
            entries: HashMap::new(),
            clock: 0,
        })
    })
}

/// 装配根启动时注入连接超时(APOGEE_V1 D6.2 同档:settings 键启动读一次)。
/// 未 init 时 [`client_for`] 以 30s 缺省档兜底(测试/工具路径)。
pub fn init_with_ua(connect_timeout_secs: u64, user_agent: &str) {
    init(connect_timeout_secs);
    GLOBAL_UA.get_or_init(|| user_agent.to_string());
}

/// 全局默认 UA(P4/P5:宿主注入;缺省中立 `hermes-core/{version}` —— 宿主未注入时兜底)。
static GLOBAL_UA: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// WO-156 D9:网关默认 UA(实例策略 `gateway_default` 取值单源)。
/// 未注入时回中立缺省(与 client 构造同值)。
pub fn gateway_user_agent() -> &'static str {
    GLOBAL_UA
        .get()
        .map(String::as_str)
        .unwrap_or(concat!("hermes-core/", env!("CARGO_PKG_VERSION")))
}

pub fn init(connect_timeout_secs: u64) {
    let _ = FACTORY.set(Mutex::new(FactoryInner {
        connect_timeout: Duration::from_secs(connect_timeout_secs),
        entries: HashMap::new(),
        clock: 0,
    }));
}

/// 代理客户端缓存键:`scheme://host:port`(不含用户信息/路径)+ 传输档。
/// 参考实现同判:凭据不进键(同一代理多凭据共享连接池);h1 档分键(h2 能力差异)。
fn cache_key(proxy_url: &str, http1_only: bool) -> Option<String> {
    let url = reqwest::Url::parse(proxy_url).ok()?;
    let host = url.host_str()?;
    let port = url.port_or_known_default()?;
    Some(format!(
        "{}://{}:{}|h1:{}",
        url.scheme(),
        host,
        port,
        http1_only
    ))
}

/// OGANESSON_V1 T4.1:错误/日志里的代理 URL 脱敏(userinfo → `***`;
/// 非法串 → 占位符)—— 密文与密码永不出现在日志与错误文本。
pub fn redact_proxy_url(raw: &str) -> String {
    match reqwest::Url::parse(raw) {
        Ok(mut url) => {
            if !url.username().is_empty() || url.password().is_some() {
                let _ = url.set_username("***");
                let _ = url.set_password(None);
            }
            url.to_string()
        }
        Err(_) => "<invalid proxy url>".to_string(),
    }
}

/// 代理 URL 的脱敏回显(scheme://host:port;userinfo/路径/查询全部丢弃)。
/// 非法串返回空串(不编造)。管理面 `proxy_url_hint` 的单源。
pub fn proxy_hint(raw: &str) -> String {
    match reqwest::Url::parse(raw.trim()) {
        Ok(url) => {
            let host = url.host_str().unwrap_or("");
            if host.is_empty() {
                return String::new();
            }
            match url.port() {
                Some(port) => format!("{}://{}:{}", url.scheme(), host, port),
                None => format!("{}://{}", url.scheme(), host),
            }
        }
        Err(_) => String::new(),
    }
}

fn proxy_misconfigured(detail: String) -> DriverError {
    DriverError::BuildRequest(format!("proxy_misconfigured: {detail}"))
}

/// 取(或构建)该代理 URL 对应的出网客户端。`http1_only` = 直连客户端的
/// `TransportProfile` 档(代理客户端与直连同档,HTTP 版本属指纹面,禁漂)。
pub fn client_for(proxy_url: &str, http1_only: bool) -> Result<reqwest::Client, DriverError> {
    // OGANESSON_V1 T4.1:scheme 白名单前置 —— reqwest 的 Proxy::all 对未知
    // scheme 不报错(内部退化成 HTTP CONNECT),ftp/垃圾串必须在构建前拒绝。
    // `vless://` 只允许宿主经回环 SOCKS5 桥归一后传入(socks5h);此处直接收到
    // vless 链接 = 宿主漏了归一,同样 fail-closed。
    let scheme_ok = reqwest::Url::parse(proxy_url.trim())
        .ok()
        .is_some_and(|u| matches!(u.scheme(), "http" | "https" | "socks5" | "socks5h"));
    if !scheme_ok {
        return Err(proxy_misconfigured(format!(
            "unsupported proxy_url '{}'",
            redact_proxy_url(proxy_url)
        )));
    }
    let key = cache_key(proxy_url, http1_only).ok_or_else(|| {
        proxy_misconfigured(format!(
            "invalid proxy_url '{}'",
            redact_proxy_url(proxy_url)
        ))
    })?;
    // 命中:刷新使用时钟(锁内;先取克隆再更新时钟,避开借用冲突)。
    if let Ok(mut guard) = factory().lock() {
        if let Some((client, _)) = guard.entries.get(&key) {
            let hit = client.clone();
            guard.clock += 1;
            let stamp = guard.clock;
            if let Some((_, c)) = guard.entries.get_mut(&key) {
                *c = stamp;
            }
            return Ok(hit);
        }
    }
    // 未命中:锁外构建(socks5 代理解析可阻塞 DNS;参考实现同判)。
    let connect_timeout = factory()
        .lock()
        .map(|g| g.connect_timeout)
        .unwrap_or(Duration::from_secs(30));
    let client = build_proxy_client(proxy_url, http1_only, connect_timeout)?;
    if let Ok(mut guard) = factory().lock() {
        // 淘汰:LRU 上限 24,按使用时钟最低淘汰(参考实现 MAX_CLIENTS=24 同档)。
        while guard.entries.len() >= MAX_CLIENTS {
            let victim = guard
                .entries
                .iter()
                .min_by_key(|(_, (_, clock))| *clock)
                .map(|(k, _)| k.clone());
            match victim {
                Some(k) => {
                    guard.entries.remove(&k);
                }
                None => break,
            }
        }
        guard.clock += 1;
        let stamp = guard.clock;
        guard.entries.insert(key, (client.clone(), stamp));
    }
    Ok(client)
}

/// 当前缓存条目数(测试/诊断;非热路径)。
pub fn cached_len() -> usize {
    FACTORY
        .get()
        .and_then(|m| m.lock().ok())
        .map(|g| g.entries.len())
        .unwrap_or(0)
}

fn build_proxy_client(
    proxy_url: &str,
    http1_only: bool,
    connect_timeout: Duration,
) -> Result<reqwest::Client, DriverError> {
    // socks5 → socks5h(远端 DNS;参考实现同判:socks5 用户意图 = 代理解析)。
    let effective = if let Some(rest) = proxy_url.strip_prefix("socks5://") {
        format!("socks5h://{rest}")
    } else {
        proxy_url.to_string()
    };
    let proxy = reqwest::Proxy::all(&effective).map_err(|e| {
        proxy_misconfigured(format!(
            "invalid proxy_url '{}': {e}",
            redact_proxy_url(proxy_url)
        ))
    })?;
    let mut builder = reqwest::Client::builder()
        .proxy(proxy)
        // 无总超时 = SSE 安全(直连客户端同档;响应头等待由调用面 timeout 包裹)。
        .connect_timeout(connect_timeout)
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(8)
        .user_agent(
            GLOBAL_UA
                .get()
                .cloned()
                .unwrap_or_else(|| format!("hermes-core/{}", env!("CARGO_PKG_VERSION"))),
        );
    if http1_only {
        builder = builder.http1_only();
    }
    builder.build().map_err(|e| {
        proxy_misconfigured(format!(
            "failed to build proxy client for '{}': {e}",
            redact_proxy_url(proxy_url)
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_key_strips_credentials_and_distinguishes_transport() {
        let a = cache_key("http://user:pass@127.0.0.1:8080", false).unwrap();
        let b = cache_key("http://other:secret@127.0.0.1:8080", false).unwrap();
        let c = cache_key("http://user:pass@127.0.0.1:8080", true).unwrap();
        assert_eq!(a, b, "凭据不进键:同代理同键");
        assert_ne!(a, c, "传输档分键");
        assert!(a.starts_with("http://127.0.0.1:8080|"));
    }

    /// 工厂为进程级全局态(OnceLock)——缓存/上限断言必须在**单个**测试内
    /// 顺序执行,禁拆多测(并行测试共享工厂 = 相互污染读数)。
    #[test]
    fn factory_cache_reuse_and_lru_bound() {
        init(1);
        let _ = client_for("http://127.0.0.1:18081", false).unwrap();
        let len_after_first = cached_len();
        let _ = client_for("http://user:pw@127.0.0.1:18081", false).unwrap();
        assert_eq!(cached_len(), len_after_first, "同键复用(凭据差异不新增)");
        // 上限 24:灌入 30 个不同代理,缓存恰达上限。
        for i in 0u16..30 {
            let _ = client_for(&format!("http://10.0.0.{i}:1"), false).unwrap();
        }
        assert_eq!(cached_len(), 24, "LRU 上限 24,实测 {}", cached_len());
        // socks5 合法(重映射 socks5h 在 build 期;满员再入 = 淘汰一位仍为 24)。
        let _ = client_for("socks5://127.0.0.1:1081", false).unwrap();
        assert_eq!(cached_len(), 24, "满员插入后仍为上限");
        // 非法 = fail-closed(BuildRequest),禁静默直连。
        let err = client_for("http://", false).unwrap_err();
        assert!(matches!(err, DriverError::BuildRequest(_)));
        assert!(err
            .to_string()
            .starts_with("request build failed: proxy_misconfigured:"));
    }

    #[test]
    fn redaction_hides_credentials() {
        let redacted = redact_proxy_url("http://user:secret@proxy.example:8080");
        assert!(redacted.contains("proxy.example:8080"), "{redacted}");
        assert!(!redacted.contains("secret"), "{redacted}");
        assert!(!redacted.contains("user"), "{redacted}");
        assert!(redacted.contains("***"), "{redacted}");
        let err = client_for("not a url with secret", false)
            .unwrap_err()
            .to_string();
        assert!(!err.contains("secret"), "{err}");
        assert_eq!(
            proxy_hint("http://user:pass@proxy.example:8080/path?x=1"),
            "http://proxy.example:8080"
        );
        assert_eq!(
            proxy_hint(
                "vless://11111111-2222-3333-4444-555555555555@example.test:443?security=tls"
            ),
            "vless://example.test:443"
        );
        assert_eq!(proxy_hint("garbage"), "");
    }
}
