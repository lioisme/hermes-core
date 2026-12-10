//! 真实 IP 解析核(GRANITE_V1 D9;PRISM_V1 D8 专业化重写;MEITNERIUM_V1 D2
//! 治理链「来源→解析→校验→回退→标记」收口):零 axum 纯函数,foundation 层
//! 单源。api 与 iam 各自的薄 axum 提取器(shared 不携带传输依赖,C11 围栏)
//! 调用本核。
//!
//! **受信代理链语义(nginx real_ip / AWS LB 同构)**:调用方以 CIDR 列表声明
//! 可信反代集合(如本机 nginx `127.0.0.1`、CF 回源段):
//! * 直连对端**不在**受信集合 → 客户端 = 对端,转发头一律忽略(直连面可伪造;
//!   私网直连客户端也是**真实 TCP 对端**,照实记录 —— 污染源是「代理地址冒充
//!   客户端」,不是「私网直连」);
//! * 对端受信 → 转发头优先链解析:`X-Forwarded-For` 链**右→左**逐跳校验
//!   (受信代理地址跳过,首个非受信地址 = 真实客户端;链全受信 = 回落链最左
//!   报告值,nginx recursive 同口径)→ `X-Real-IP` → `CF-Connecting-IP` →
//!   `True-Client-IP`(CDN 单值头,仅受信采纳)→ RFC 7239 `Forwarded`
//!   (`for=`,取最右节点);
//! * **MEITNERIUM_V1 D2 追加改判(业主 2026-11-04)**:获取优先级 = **真实入站地址
//!   尽力取,取不到真实 ⇒ 依次回落受信代理/容器网关等私有地址** —— 私网地址
//!   的记录价值恒高于 `unknown`(unknown 语义废除:其对 docker 发布端口路径
//!   全量触发,反而抹掉一切归因信息)。转发头缺位时一次性 warn 留痕,提示
//!   登记转发以获得逐客户端归位。
//!
//! **IPv4-mapped IPv6(M11)**:全链 `::ffff:a.b.c.d` 规范化为 v4 后再参与
//! 受信判定与落库(双栈监听下跨族 CIDR 恒 false 的失配根因)。
//!
//! 逐元素健壮解析:单个坏元素跳过取下一(区别于整头弃用)。

use std::net::{IpAddr, SocketAddr};

/// IPv4-mapped IPv6 规范化(M11):`::ffff:a.b.c.d` → v4;其余原样。
pub fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
        other => other,
    }
}

/// CIDR 网段(IPv4/IPv6;host 位自动按前缀掩码归一)。
///
/// TUNGSTEN_V1 D7(业主要求「严禁手写手搓」):前缀掩码/包含判定是标准原语,
/// 实现置换为 [`ipnet`] crate(手写 `apply_prefix` 掩码物理退役);
/// `parse`/`matches` 公共契约与全部信任链测试逐字节保持(调用点零改动)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    net: ipnet::IpNet,
}

impl Cidr {
    /// 解析 CIDR:`a.b.c.d/len` 或裸 IP(前缀 = 全长);越界前缀 → None。
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let net = match raw.split_once('/') {
            // host 位归一(`10.0.0.1/8` ≡ `10.0.0.0/8`)
            Some((addr, prefix)) => {
                let addr: IpAddr = addr.trim().parse().ok()?;
                let prefix: u8 = prefix.trim().parse().ok()?;
                ipnet::IpNet::new(addr, prefix).ok()?.trunc()
            }
            // 裸 IP = 全长前缀(`From<IpAddr> for IpNet`)
            None => ipnet::IpNet::from(raw.parse::<IpAddr>().ok()?),
        };
        Some(Self { net })
    }

    /// 目标地址是否落在本网段(ipnet `contains`:跨族恒 false)。
    pub fn matches(&self, ip: IpAddr) -> bool {
        self.net.contains(&ip)
    }
}

/// IP 采集来源(调试/审计旁注;持久化仅存地址字符串)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpSource {
    /// 连接对端(直连 —— 包括私网直连:真实 TCP 事实,照实记录)
    Direct,
    /// X-Forwarded-For 链解析
    ForwardedFor,
    /// X-Real-IP 单值头
    RealIp,
    /// CF-Connecting-IP 单值头(MEITNERIUM_V1 D2/M10,仅对端受信采纳)
    CfConnectingIp,
    /// True-Client-IP 单值头(MEITNERIUM_V1 D2/M10,仅对端受信采纳)
    TrueClientIp,
    /// RFC 7239 Forwarded 头
    ForwardedHeader,
}

/// 解析结果:地址字符串(落库形态)+ 来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientIpInfo {
    pub ip: String,
    pub source: IpSource,
}

/// 转发头束(提取器薄壳采集;核只认解析语义 —— 优先序在核内单源)。
#[derive(Debug, Clone, Copy, Default)]
pub struct ForwardedHeaders<'a> {
    pub x_forwarded_for: Option<&'a str>,
    pub x_real_ip: Option<&'a str>,
    pub cf_connecting_ip: Option<&'a str>,
    pub true_client_ip: Option<&'a str>,
    pub forwarded: Option<&'a str>,
}

/// 地址可用性分级(WO-152 令⑥,业主 2026-11-26):优先公网,其次可用私网,
/// 回环/未指定/链路本地/组播等永不作首选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum IpClass {
    /// 回环 / 未指定 / 链路本地 / 组播 / 广播 / 保留段(不作首选)
    Unusable,
    /// 私网 / 共享地址(CGNAT)/ 唯一本地 IPv6 —— 无公网时的 best-available
    Private,
    /// 公网(含文档段:仅实验室/测试出现,按可用值兜底)
    Public,
}

/// 地址分级(纯函数;IPv4/IPv6 逐段判定,零新依赖)。
fn class_ip(ip: IpAddr) -> IpClass {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            if v4.is_loopback()
                || v4.is_unspecified()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_multicast()
                || o[0] == 0 // 0.0.0.0/8「本网络」
                || o[0] >= 240
            // 240.0.0.0/4 保留 + 255.255.255.255
            {
                IpClass::Unusable
            } else if v4.is_private() || (o[0] == 100 && (64..=127).contains(&o[1])) {
                // RFC1918 + RFC6598 共享地址(CGNAT:运营商出口,非客户端)
                IpClass::Private
            } else {
                IpClass::Public
            }
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            if v6.is_loopback()
                || v6.is_unspecified()
                || (s[0] & 0xffc0) == 0xfe80 // fe80::/10 链路本地
                || (s[0] & 0xff00) == 0xff00
            // ff00::/8 组播
            {
                IpClass::Unusable
            } else if (s[0] & 0xfe00) == 0xfc00 {
                // fc00::/7 唯一本地
                IpClass::Private
            } else {
                IpClass::Public
            }
        }
    }
}

fn is_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback(),
    }
}

/// 从候选链(右→左)挑最真实客户端:跳过受信跳,先公网、再可用私网、最后
/// 不可用兜底;同级取**最右**(最接近服务器)的地址。
fn pick_client(chain: &[IpAddr], trusted: &impl Fn(IpAddr) -> bool) -> Option<IpAddr> {
    let mut private: Option<IpAddr> = None;
    let mut unusable: Option<IpAddr> = None;
    for ip in chain.iter().rev().filter(|ip| !trusted(**ip)) {
        match class_ip(*ip) {
            IpClass::Public => return Some(*ip),
            IpClass::Private => private.get_or_insert(*ip),
            IpClass::Unusable => unusable.get_or_insert(*ip),
        };
    }
    private.or(unusable)
}

/// 解析「可用」单值头(回环/链路本地/未指定 = 不可用 ⇒ 交下一头或对端兜底)。
fn parse_usable(raw: &str) -> Option<IpAddr> {
    let ip = canonical_ip(raw.trim().parse::<IpAddr>().ok()?);
    (class_ip(ip) != IpClass::Unusable).then_some(ip)
}

/// 解析客户端真实 IP(信任边界 = 受信代理 CIDR 列表):
/// * 列表为空(缺省部署形态)—— 恒取连接对端,转发头一律忽略(防伪造默认);
/// * 对端受信 —— 按 XFF(右→左逐跳)→ X-Real-IP → CF-Connecting-IP →
///   True-Client-IP → Forwarded 的优先链解析;全部不可用 ⇒ 对端(Direct;D2 追加改判 best-available)。
pub fn resolve_client_ip(
    trusted_proxies: &[Cidr],
    headers: ForwardedHeaders<'_>,
    remote: SocketAddr,
) -> ClientIpInfo {
    let remote_ip = canonical_ip(remote.ip());
    // WO-152 令⑥:回环对端自动受信 —— 只有本机进程能经 loopback 建连(远程
    // 无法伪造该对端),同机 nginx/容器 host 反代因此免配置即可取真实客户端。
    // 私网/容器网段仍须显式登记(禁借「公网优先」放宽受信边界)。
    let trusted = |ip: IpAddr| is_loopback(ip) || trusted_proxies.iter().any(|c| c.matches(ip));
    // 直连对端不受信 → 转发头一律忽略(直连面可伪造;私网直连 = 真实事实)
    if !trusted(remote_ip) {
        return ClientIpInfo {
            ip: remote_ip.to_string(),
            source: IpSource::Direct,
        };
    }
    // X-Forwarded-For:右→左逐跳,跳过受信代理后 **公网优先**,无公网回退可用
    // 私网,最后才用不可用地址;链全受信 = 回落链最左报告值(best-available)。
    if let Some(raw) = headers.x_forwarded_for {
        let chain: Vec<IpAddr> = raw
            .split(',')
            .filter_map(|e| e.trim().parse::<IpAddr>().ok().map(canonical_ip))
            .collect();
        let client = pick_client(&chain, &trusted).or_else(|| chain.first().copied());
        if let Some(ip) = client {
            return ClientIpInfo {
                ip: ip.to_string(),
                source: IpSource::ForwardedFor,
            };
        }
    }
    // 单值头族(仅对端受信可达此处):回环/链路本地/未指定值视为无效(反代自报
    // 的本机地址),继续看下一个头;私网值仍作 best-available 采纳。
    for (raw, source) in [
        (headers.x_real_ip, IpSource::RealIp),
        (headers.cf_connecting_ip, IpSource::CfConnectingIp),
        (headers.true_client_ip, IpSource::TrueClientIp),
    ] {
        if let Some(ip) = raw.and_then(parse_usable) {
            return ClientIpInfo {
                ip: ip.to_string(),
                source,
            };
        }
    }
    // RFC 7239 Forwarded:逐节点取 `for=`,与 XFF 同律(跳过受信跳、公网优先);
    // 全无可用节点 ⇒ 最右报告值(best-available)。
    if let Some(raw) = headers.forwarded {
        let nodes: Vec<IpAddr> = raw
            .split(',')
            .filter_map(|node| {
                node.split(';')
                    .find(|p| {
                        p.trim()
                            .get(..4)
                            .map(|k| k.eq_ignore_ascii_case("for="))
                            .unwrap_or(false)
                    })
                    .and_then(|p| parse_forwarded_node(&p[4..]))
                    .map(canonical_ip)
            })
            .collect();
        if let Some(ip) = pick_client(&nodes, &trusted).or_else(|| nodes.last().copied()) {
            return ClientIpInfo {
                ip: ip.to_string(),
                source: IpSource::ForwardedHeader,
            };
        }
    }
    // MEITNERIUM_V1 D2 追加改判:对端受信且全链不可解析 ⇒ 记对端(受信代理/容器
    // 网关地址 —— best-available,其归因价值恒高于 unknown;转发头缺位已在
    // 提取器一次性 warn 留痕)。
    ClientIpInfo {
        ip: remote_ip.to_string(),
        source: IpSource::Direct,
    }
}

/// Forwarded `for=` 节点值解析:裸 IP、`[IPv6]`、`"obfuscated"`(带引号未知
/// 形态 → None)。端口形态(`for=192.0.2.60:8080`/`[v6]:443`)取地址部分。
fn parse_forwarded_node(value: &str) -> Option<IpAddr> {
    let v = value.trim().trim_matches('"');
    if let Some(inner) = v.strip_prefix('[') {
        // IPv6 字面量(可带 ]:port)
        let end = inner.find(']')?;
        return inner[..end].parse().ok();
    }
    if v.starts_with('_') {
        // 混淆标识(obfuscated node id)非 IP
        return None;
    }
    // IPv4 可能带 :port;IPv6 裸形态不含 ']'
    let host = match v.rfind(':') {
        Some(idx) if v.matches(':').count() == 1 => &v[..idx],
        _ => v,
    };
    host.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn remote() -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), 2017)
    }

    fn docker_trusted() -> Vec<Cidr> {
        vec![
            Cidr::parse("172.16.0.0/12").expect("valid cidr"),
            Cidr::parse("127.0.0.1").expect("valid cidr"),
            Cidr::parse("10.0.0.0/8").expect("valid cidr"),
        ]
    }

    /// 头束便捷构造(缺省全 None;逐字段覆盖)。
    fn hdr<'a>(
        xff: Option<&'a str>,
        xreal: Option<&'a str>,
        cf: Option<&'a str>,
        tci: Option<&'a str>,
        fwd: Option<&'a str>,
    ) -> ForwardedHeaders<'a> {
        ForwardedHeaders {
            x_forwarded_for: xff,
            x_real_ip: xreal,
            cf_connecting_ip: cf,
            true_client_ip: tci,
            forwarded: fwd,
        }
    }

    // ── CIDR 解析与匹配 ────────────────────────────────────────────────────

    #[test]
    fn cidr_parse_and_match() {
        let c = Cidr::parse("172.16.0.0/12").unwrap();
        assert!(c.matches(IpAddr::V4(Ipv4Addr::new(172, 20, 0, 1))));
        assert!(c.matches(IpAddr::V4(Ipv4Addr::new(172, 31, 255, 254))));
        assert!(!c.matches(IpAddr::V4(Ipv4Addr::new(172, 32, 0, 1))));
        // host 位归一:10.0.0.1/8 ≡ 10.0.0.0/8
        let sloppy = Cidr::parse("10.0.0.1/8").unwrap();
        assert!(sloppy.matches(IpAddr::V4(Ipv4Addr::new(10, 200, 1, 1))));
        // 裸 IP = 全长前缀;IPv6 网段;跨族不匹配
        assert!(Cidr::parse("127.0.0.1")
            .unwrap()
            .matches("127.0.0.1".parse::<IpAddr>().unwrap()));
        let v6 = Cidr::parse("2001:db8::/32").unwrap();
        assert!(v6.matches("2001:db8::42".parse::<IpAddr>().unwrap()));
        assert!(!v6.matches(remote().ip()));
        // 非法形态
        assert!(Cidr::parse("10.0.0.0/33").is_none());
        assert!(Cidr::parse("garbage").is_none());
        assert!(Cidr::parse("::/129").is_none());
    }

    // ── M11:IPv4-mapped IPv6 规范化 ───────────────────────────────────────

    #[test]
    fn canonical_ip_strips_v4_mapped_prefix() {
        let mapped: IpAddr = "::ffff:203.0.113.9".parse().unwrap();
        assert_eq!(
            canonical_ip(mapped),
            "203.0.113.9".parse::<IpAddr>().unwrap()
        );
        // 非内嵌 v4 的 v6 与 v4 原样
        assert_eq!(
            canonical_ip("2001:db8::1".parse().unwrap()),
            "2001:db8::1".parse::<IpAddr>().unwrap()
        );
        assert_eq!(canonical_ip(remote().ip()), remote().ip());
    }

    #[test]
    fn mapped_v6_peer_matches_trusted_cidr() {
        // 双栈监听:对端以 `::ffff:127.0.0.1` 形态抵达 —— 规范化后命中受信
        // 127.0.0.1(旧形跨族失配 ⇒ 被当直连记 ::ffff: 串)
        let trusted = vec![Cidr::parse("127.0.0.1").unwrap()];
        let peer = SocketAddr::new("::ffff:127.0.0.1".parse::<IpAddr>().unwrap(), 8080);
        assert_eq!(
            resolve_client_ip(&trusted, hdr(None, None, None, None, None), peer),
            ClientIpInfo {
                ip: "127.0.0.1".into(),
                source: IpSource::Direct
            }
        );
    }

    #[test]
    fn mapped_v6_xff_element_is_trusted_hop() {
        // XFF 链中 `::ffff:10.0.0.9`(受信 10/8)规范化后按受信跳跳过 ⇒
        // 取首个非受信(旧形把 mapped 形态当非受信跳采纳 = 冒充向量)
        let trusted = docker_trusted();
        let proxy = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(172, 20, 0, 1)), 3128);
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(
                    Some("198.51.100.23, ::ffff:10.0.0.9, 172.20.0.1"),
                    None,
                    None,
                    None,
                    None
                ),
                proxy,
            )
            .ip,
            "198.51.100.23"
        );
    }

    #[test]
    fn mapped_v6_direct_records_canonical_v4() {
        // 不受信直连的 mapped 对端:落库 = 规范化 v4(禁 ::ffff: 前缀入库)
        let peer = SocketAddr::new("::ffff:203.0.113.9".parse::<IpAddr>().unwrap(), 9999);
        assert_eq!(
            resolve_client_ip(&docker_trusted(), hdr(None, None, None, None, None), peer),
            ClientIpInfo {
                ip: "203.0.113.9".into(),
                source: IpSource::Direct
            }
        );
    }

    // ── 信任边界 ──────────────────────────────────────────────────────────

    #[test]
    fn untrusted_remote_ignores_forwarding_headers() {
        // 缺省(无受信代理)/对端不受信:伪造头一律忽略,恒取对端
        // (remote 10.0.0.1 不在两个受信集合内)
        let trusted_sets: [Vec<Cidr>; 2] = [
            Vec::new(),
            vec![Cidr::parse("127.0.0.1").expect("valid cidr")],
        ];
        for trusted in trusted_sets.iter().map(|v| v.as_slice()) {
            assert_eq!(
                resolve_client_ip(
                    trusted,
                    hdr(Some("1.2.3.4"), Some("5.6.7.8"), None, None, None),
                    remote(),
                ),
                ClientIpInfo {
                    ip: "10.0.0.1".into(),
                    source: IpSource::Direct
                }
            );
        }
    }

    #[test]
    fn private_direct_peer_is_real_record_not_pollution() {
        // M9 语义锚:私网**直连**客户端 = 真实 TCP 对端,照实记录
        // (污染源是「代理地址冒充客户端」,不是「私网直连」);
        // 对端私网段不在受信集合内 ⇒ 直连语义
        let trusted = vec![Cidr::parse("127.0.0.1").expect("valid cidr")];
        let lan = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 50, 1, 2)), 51000);
        assert_eq!(
            resolve_client_ip(&trusted, hdr(None, None, None, None, None), lan),
            ClientIpInfo {
                ip: "10.50.1.2".into(),
                source: IpSource::Direct
            }
        );
    }

    #[test]
    fn trusted_single_nginx_takes_reported_client() {
        // docker 桥受信:nginx(127.0.0.1 跳板)报告的客户端地址生效
        let trusted = vec![Cidr::parse("127.0.0.1").unwrap()];
        let nginx = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 8080);
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(Some("203.0.113.7"), None, None, None, None),
                nginx,
            ),
            ClientIpInfo {
                ip: "203.0.113.7".into(),
                source: IpSource::ForwardedFor
            }
        );
    }

    #[test]
    fn docker_bridge_chain_resolves_real_client() {
        // docker 反代(172.20.0.1)+ 上级 nginx(10.0.0.9 受信):真实客户端取首个非受信
        let trusted = docker_trusted();
        let proxy = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(172, 20, 0, 1)), 3128);
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(
                    Some("198.51.100.23, 10.0.0.9, 172.20.0.1"),
                    None,
                    None,
                    None,
                    None
                ),
                proxy,
            ),
            ClientIpInfo {
                ip: "198.51.100.23".into(),
                source: IpSource::ForwardedFor
            }
        );
    }

    #[test]
    fn spoofed_xff_ignored_when_direct_untrusted() {
        // 直连不受信:伪造 XFF 链无效果
        let attacker = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 66)), 9999);
        assert_eq!(
            resolve_client_ip(
                &docker_trusted(),
                hdr(Some("1.1.1.1, 10.0.0.9"), None, None, None, None),
                attacker,
            )
            .ip,
            "203.0.113.66"
        );
    }

    // ── 链全受信回落(D2 追加改判 best-available)──────────────────────────

    #[test]
    fn all_trusted_chain_falls_back_to_reported_first() {
        // D2 追加改判:链全受信 = 未见任何非受信跳 ⇒ 回落链最左报告值
        // (nginx recursive 同口径;原 unknown 语义废除)
        let trusted = docker_trusted();
        let proxy = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(172, 20, 0, 1)), 3128);
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(Some("10.0.0.9, 172.20.0.1"), None, None, None, None),
                proxy,
            ),
            ClientIpInfo {
                ip: "10.0.0.9".into(),
                source: IpSource::ForwardedFor
            }
        );
    }

    #[test]
    fn trusted_peer_without_headers_records_peer() {
        // D2 追加改判:对端受信且无转发头(健康探针/docker 发布端口)⇒ 记对端地址
        // (best-available;受信代理/容器网关地址优于 unknown)
        let trusted = docker_trusted();
        let proxy = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(172, 20, 0, 1)), 3128);
        assert_eq!(
            resolve_client_ip(&trusted, hdr(None, None, None, None, None), proxy),
            ClientIpInfo {
                ip: "172.20.0.1".into(),
                source: IpSource::Direct
            }
        );
        // 头全无效同判(解析失败 ≠ 无头豁免,兜底对端)
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(
                    Some("not-an-ip"),
                    Some(""),
                    Some(""),
                    Some(""),
                    Some("_hidden")
                ),
                proxy,
            ),
            ClientIpInfo {
                ip: "172.20.0.1".into(),
                source: IpSource::Direct
            }
        );
    }

    // ── M10:CDN 单值头(仅对端受信采纳)──────────────────────────────────

    #[test]
    fn cf_connecting_ip_adopted_only_when_trusted() {
        let trusted = docker_trusted();
        let proxy = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(172, 20, 0, 1)), 3128);
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(None, None, Some("198.51.100.77"), None, None),
                proxy,
            ),
            ClientIpInfo {
                ip: "198.51.100.77".into(),
                source: IpSource::CfConnectingIp
            }
        );
        // 对端不受信:CDN 头一律忽略(可伪造)
        let attacker = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 66)), 9999);
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(None, None, Some("198.51.100.77"), None, None),
                attacker,
            )
            .source,
            IpSource::Direct
        );
    }

    #[test]
    fn single_value_header_precedence() {
        // 优先序:XFF > X-Real-IP > CF-Connecting-IP > True-Client-IP > Forwarded
        let trusted = docker_trusted();
        let proxy = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(172, 20, 0, 1)), 3128);
        let info = resolve_client_ip(
            &trusted,
            hdr(
                Some("198.51.100.23"),
                Some("203.0.113.7"),
                Some("198.51.100.77"),
                Some("198.51.100.88"),
                Some("for=192.0.2.60"),
            ),
            proxy,
        );
        assert_eq!(info.ip, "198.51.100.23");
        assert_eq!(info.source, IpSource::ForwardedFor);
        // XFF 缺失 ⇒ X-Real-IP;X-Real-IP 缺失 ⇒ CF;CF 缺失 ⇒ True-Client
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(None, Some("203.0.113.7"), Some("198.51.100.77"), None, None),
                proxy
            )
            .source,
            IpSource::RealIp
        );
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(
                    None,
                    None,
                    Some("198.51.100.77"),
                    Some("198.51.100.88"),
                    None
                ),
                proxy
            )
            .source,
            IpSource::CfConnectingIp
        );
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(None, None, None, Some("198.51.100.88"), None),
                proxy
            )
            .source,
            IpSource::TrueClientIp
        );
        // RFC 7239 Forwarded 兜底(前面全缺)
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(None, None, None, None, Some("for=192.0.2.60;proto=http")),
                proxy
            )
            .ip,
            "192.0.2.60"
        );
        // IPv6 `[..]` 形态
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(None, None, None, None, Some("for=\"[2001:db8::1]:443\"")),
                proxy
            )
            .ip,
            "2001:db8::1"
        );
    }

    // ── 健壮性 ────────────────────────────────────────────────────────────

    #[test]
    fn per_element_garbage_is_skipped() {
        // 逐元素健壮解析:坏元素跳过取下一(区别于旧「整头弃用」)
        let trusted = vec![Cidr::parse("127.0.0.1").unwrap()];
        let nginx = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 8080);
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(Some("garbage, 198.51.100.5"), None, None, None, None),
                nginx
            )
            .ip,
            "198.51.100.5"
        );
    }

    // ── WO-152 令⑥:地址分级 / 回环自动受信 / 公网优先 ─────────────────────

    #[test]
    fn loopback_peer_is_trusted_without_config() {
        // 同机 nginx:零受信配置 + 对端 127.0.0.1 ⇒ 采信 XFF 的真实客户端
        let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080);
        assert_eq!(
            resolve_client_ip(&[], hdr(Some("203.0.113.7"), None, None, None, None), peer),
            ClientIpInfo {
                ip: "203.0.113.7".into(),
                source: IpSource::ForwardedFor
            }
        );
    }

    #[test]
    fn public_wins_over_untrusted_private_hops() {
        // 容器/局域网内部跳未登记受信 ⇒ 仍优先公网地址,而非私网跳
        let trusted = vec![Cidr::parse("172.20.0.0/16").unwrap()];
        let proxy = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(172, 20, 0, 1)), 3128);
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(
                    Some("198.51.100.23, 10.0.0.9, 172.20.0.1"),
                    None,
                    None,
                    None,
                    None
                ),
                proxy,
            )
            .ip,
            "198.51.100.23"
        );
    }

    #[test]
    fn private_is_best_available_when_no_public() {
        // 链上只有私网客户端 ⇒ 记私网(best-available,仍优于代理地址)
        let trusted = vec![Cidr::parse("172.20.0.0/16").unwrap()];
        let proxy = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(172, 20, 0, 1)), 3128);
        assert_eq!(
            resolve_client_ip(
                &trusted,
                hdr(Some("10.1.2.3, 172.20.0.1"), None, None, None, None),
                proxy,
            )
            .ip,
            "10.1.2.3"
        );
    }

    #[test]
    fn loopback_header_values_are_ignored() {
        // 反代自报回环/未指定值 = 无效,继续看下一个头或落对端
        let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080);
        let info = resolve_client_ip(&[], hdr(None, Some("127.0.0.1"), None, None, None), peer);
        assert_eq!(info.ip, "127.0.0.1");
        assert_eq!(info.source, IpSource::Direct);
        let info = resolve_client_ip(
            &[],
            hdr(None, Some("::1"), None, Some("198.51.100.88"), None),
            peer,
        );
        assert_eq!(info.ip, "198.51.100.88");
        assert_eq!(info.source, IpSource::TrueClientIp);
        let info = resolve_client_ip(&[], hdr(None, Some("0.0.0.0"), None, None, None), peer);
        assert_eq!(info.source, IpSource::Direct);
    }

    #[test]
    fn forwarded_header_skips_trusted_hops_and_prefers_public() {
        let trusted = vec![Cidr::parse("172.20.0.0/16").unwrap()];
        let proxy = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(172, 20, 0, 1)), 3128);
        let info = resolve_client_ip(
            &trusted,
            hdr(
                None,
                None,
                None,
                None,
                Some("for=203.0.113.9, for=172.20.0.1"),
            ),
            proxy,
        );
        assert_eq!(info.ip, "203.0.113.9");
        assert_eq!(info.source, IpSource::ForwardedHeader);
    }
}
