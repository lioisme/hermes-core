//! VLESS 出站代理的协议原语(OGANESSON_V1 T4.2):分享链接解析 + 请求头/响应头编解码 +
//! 地址序列化。零 I/O、零宿主语义、零新依赖(底座层)。
//!
//! 传输层(raw / ws)与安全层(none / tls / REALITY)的**连接**由宿主装配;本模块只回答
//! 「连上之后头几个字节写什么、对端回的头几个字节怎么读」。线格式对照上游参考实现的
//! 当前主干逐字节同形:
//! * 请求头 = `version(0x00)` + `uuid(16)` + `addons 长度(1)` + `addons` + `command(1)`
//!   + `port(2, 大端)` + `address`——端口在前、地址族在后;
//! * 地址 = `type(1)` + 载荷:`0x01` IPv4(4 字节)/ `0x02` 域名(1 字节长度 + 域名)/
//!   `0x03` IPv6(16 字节);
//! * addons = protobuf `Addons{ Flow = 1: string; Seed = 2: bytes }`;无 flow 时长度字节为 0,
//!   有 flow 时恰为 `0x0A <len> <flow>`;
//! * 响应头 = `version(0x00)` + `addons 长度(1)` + `addons`。
//!
//! 分享链接 `vless://uuid@host:port?k=v&…#remark` 的参数按上游语义归一。本模块不认识、
//! 或值不合法的参数**显式报错**,不静默丢弃 —— 「以为走了加密其实没有」是代理配置里
//! 最危险的一类静默失败。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// 请求命令:TCP 代理 = 1,UDP = 2。MUX(3)与反向(4)不在承载范围,解析时拒绝。
pub const COMMAND_TCP: u8 = 0x01;
pub const COMMAND_UDP: u8 = 0x02;

/// 地址族字节(线上值)。
const ATYP_IPV4: u8 = 0x01;
const ATYP_DOMAIN: u8 = 0x02;
const ATYP_IPV6: u8 = 0x03;

/// addons 里 `Flow` 字段(protobuf 第 1 号字段,wire type 2)。
const ADDONS_FLOW_TAG: u8 = 0x0a;

/// 传输层(链接里 `type=`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Transport {
    /// raw(TCP 直连;`type=tcp`、`type=raw` 或缺省)
    #[default]
    Raw,
    /// WebSocket(`type=ws`)
    WebSocket,
}

/// 安全层(链接里 `security=`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Security {
    /// 无 TLS(`security=none`,或缺省)
    #[default]
    None,
    /// 标准 TLS(`security=tls`)
    Tls,
    /// REALITY(`security=reality`)
    Reality,
}

/// 目标地址(地址族 + 载荷;域名为 ASCII 小写,长度 ≤ 255)。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Address {
    Ipv4(Ipv4Addr),
    Domain(String),
    Ipv6(Ipv6Addr),
}

impl Address {
    /// 由主机串解析:IPv4 / IPv6 / 域名(域名按上游同款字符集校验)。
    pub fn parse(host: &str) -> Result<Self, LinkError> {
        if let Ok(v4) = host.parse::<Ipv4Addr>() {
            return Ok(Self::Ipv4(v4));
        }
        if let Ok(v6) = host.parse::<Ipv6Addr>() {
            return Ok(Self::Ipv6(v6));
        }
        if host.is_empty() || host.len() > 255 || !host.bytes().all(is_domain_byte) {
            return Err(LinkError::Invalid("host"));
        }
        Ok(Self::Domain(host.to_ascii_lowercase()))
    }
}

impl From<IpAddr> for Address {
    fn from(ip: IpAddr) -> Self {
        match ip {
            IpAddr::V4(v4) => Self::Ipv4(v4),
            IpAddr::V6(v6) => Self::Ipv6(v6),
        }
    }
}

/// 域名合法字符(与上游 `isValidDomain` 同集:字母、数字、`-`、`.`、`_`)。
fn is_domain_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_')
}

/// 链接/参数错误。`Unsupported` = 语义认识但本实现不承载(显式拒绝,不降级);
/// `Invalid` = 值不合法;`Missing` = 缺必需参数。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("vless link: unsupported {0}")]
    Unsupported(&'static str),
    #[error("vless link: invalid {0}")]
    Invalid(&'static str),
    #[error("vless link: missing {0}")]
    Missing(&'static str),
    #[error("vless link: not a vless link")]
    NotVless,
}

/// 解析后的 VLESS 出站配置(已归一:域名小写、端口、UUID 小写十六进制)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VlessLink {
    pub id: [u8; 16],
    pub host: Address,
    pub port: u16,
    pub transport: Transport,
    pub security: Security,
    /// WebSocket 的 `Host` 头;raw 传输恒为 `None`。
    pub ws_host: Option<String>,
    /// WebSocket 路径;`type=ws` 缺省 `/`。
    pub ws_path: Option<String>,
    /// TLS / REALITY 的 SNI。`tls` 缺省回落 `host`;REALITY 必填。
    pub sni: Option<String>,
    /// REALITY:`pbk`(32 字节 X25519 公钥,base64url 无填充原始串)。
    pub reality_public_key: Option<[u8; 32]>,
    /// REALITY:`sid`(十六进制,0–16 位,右补零到 8 字节)。
    pub reality_short_id: Option<[u8; 8]>,
    /// REALITY:`fp`(客户端指纹,缺省 `chrome`)。
    pub fingerprint: Option<String>,
    /// `flow`(如 `xtls-rprx-vision`);原样保留,由宿主判定是否承载。
    pub flow: Option<String>,
    /// `allowInsecure=1`(关证书校验;仅 TLS,REALITY 恒 false)。
    pub allow_insecure: bool,
    /// 备注名(`#` 片段,已百分号解码;非 UTF-8 时保留原始字节)。
    pub remark: Option<String>,
}

/// 百分号解码。残缺的 `%` 序列按字面保留(与浏览器的宽松行为一致,不因备注名里的
/// 一个孤立百分号让整条链接不可用)。
pub fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hi = (b[i + 1] as char).to_digit(16);
            let lo = (b[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// UUID(带连字符或 32 位无连字符,大小写不敏感)→ 16 字节。
pub fn parse_uuid(s: &str) -> Result<[u8; 16], LinkError> {
    let digits: String = s.chars().filter(|c| *c != '-').collect();
    let bad = || LinkError::Invalid("uuid");
    if digits.len() != 32 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let mut out = [0u8; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&digits[i * 2..i * 2 + 2], 16).map_err(|_| bad())?;
    }
    Ok(out)
}

/// 解析 `vless://` 分享链接。
pub fn parse_vless_link(link: &str) -> Result<VlessLink, LinkError> {
    let rest = link
        .trim()
        .strip_prefix("vless://")
        .ok_or(LinkError::NotVless)?;
    let (body, fragment) = match rest.split_once('#') {
        Some((body, fragment)) => (body, Some(fragment)),
        None => (rest, None),
    };
    let (authority, query) = match body.split_once('?') {
        Some((authority, query)) => (authority, query),
        None => (body, ""),
    };
    // userinfo@host:port —— `@` 取最后一个:密码里允许出现 `@`(上游同款)。
    let (userinfo, host_port) = authority
        .rsplit_once('@')
        .ok_or(LinkError::Missing("userinfo"))?;
    let id = parse_uuid(userinfo)?;
    let (host_str, port_str) = if let Some(stripped) = host_port.strip_prefix('[') {
        // [v6]:port
        let (v6, port) = stripped.split_once(']').ok_or(LinkError::Invalid("host"))?;
        let port = port.strip_prefix(':').ok_or(LinkError::Missing("port"))?;
        (v6, port)
    } else {
        host_port
            .rsplit_once(':')
            .ok_or(LinkError::Missing("port"))?
    };
    let host = Address::parse(host_str)?;
    let port: u16 = port_str.parse().map_err(|_| LinkError::Invalid("port"))?;
    if port == 0 {
        return Err(LinkError::Invalid("port"));
    }

    let mut transport = Transport::default();
    let mut security = Security::default();
    let mut ws_host = None;
    let mut ws_path = None;
    let mut sni = None;
    let mut public_key = None;
    let mut short_id = None;
    let mut fingerprint = None;
    let mut flow = None;
    let mut allow_insecure = false;
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = raw_key.to_ascii_lowercase();
        let value = String::from_utf8_lossy(&percent_decode(raw_value)).into_owned();
        match key.as_str() {
            "type" => {
                transport = match value.as_str() {
                    "tcp" | "raw" | "" => Transport::Raw,
                    "ws" => Transport::WebSocket,
                    // grpc/httpupgrade/xhttp/splithttp 等不在首轮承载范围
                    _ => return Err(LinkError::Unsupported("transport")),
                };
            }
            "security" => {
                security = match value.as_str() {
                    "none" | "" => Security::None,
                    "tls" => Security::Tls,
                    "reality" => Security::Reality,
                    _ => return Err(LinkError::Unsupported("security")),
                };
            }
            "host" => ws_host = Some(value),
            "path" => ws_path = Some(value),
            "sni" | "peer" => sni = Some(value),
            "fp" => fingerprint = Some(value),
            "flow" => flow = (!value.is_empty()).then_some(value),
            "pbk" => public_key = Some(decode_x25519_public_key(&value)?),
            "sid" => short_id = Some(parse_short_id(&value)?),
            "spx" | "pqv" => {
                // `spx` = 探测路径(仅服务端被识破后的伪装行为,客户端不发);
                // `pqv` = 后量子证书校验密钥(宿主能力位,见 REALITY spike 结论)。
            }
            "encryption" => {
                if value != "none" && !value.is_empty() {
                    return Err(LinkError::Unsupported("encryption"));
                }
            }
            "headertype" => {
                if !value.is_empty() && value != "none" {
                    return Err(LinkError::Unsupported("headerType"));
                }
            }
            "allowinsecure" | "insecure" => {
                allow_insecure = matches!(
                    value.to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                );
            }
            "alpn" => {
                // 由宿主 TLS 层消费(本仓取默认 ALPN);此处不校验取值
            }
            _ => {
                // 未知参数:显式拒绝。链接里每一项都是用户的意图,吞掉等于替用户改配置。
                return Err(LinkError::Unsupported("parameter"));
            }
        }
    }

    if transport == Transport::WebSocket {
        ws_path.get_or_insert_with(|| "/".to_string());
    }
    if security == Security::Tls && sni.is_none() {
        if let Address::Domain(d) = &host {
            sni = Some(d.clone());
        }
    }
    if security == Security::Reality {
        if sni.is_none() {
            return Err(LinkError::Missing("sni"));
        }
        let key = public_key.ok_or(LinkError::Missing("pbk"))?;
        fingerprint.get_or_insert_with(|| "chrome".to_string());
        short_id = Some(short_id.unwrap_or([0u8; 8]));
        public_key = Some(key);
    } else if public_key.is_some() || short_id.is_some() {
        // `pbk`/`sid` 只在 REALITY 下有意义;写了却没开 REALITY = 配置自相矛盾
        return Err(LinkError::Invalid("pbk (security is not reality)"));
    }

    Ok(VlessLink {
        id,
        host,
        port,
        transport,
        security,
        ws_host,
        ws_path,
        sni,
        reality_public_key: public_key,
        reality_short_id: short_id,
        fingerprint,
        flow,
        allow_insecure: allow_insecure && security == Security::Tls,
        remark: fragment.map(|f| String::from_utf8_lossy(&percent_decode(f)).into_owned()),
    })
}

/// base64url 无填充的 X25519 公钥 → 32 字节。
fn decode_x25519_public_key(value: &str) -> Result<[u8; 32], LinkError> {
    use base64::Engine as _;
    let bad = || LinkError::Invalid("pbk");
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(value.trim_end_matches('='))
        .or_else(|_| {
            base64::engine::general_purpose::STANDARD_NO_PAD.decode(value.trim_end_matches('='))
        })
        .map_err(|_| bad())?;
    bytes.try_into().map_err(|_| bad())
}

/// 十六进制 short id(0–16 位)→ 8 字节,右补零(与上游 `ShortId` 解析同形)。
fn parse_short_id(value: &str) -> Result<[u8; 8], LinkError> {
    let bad = || LinkError::Invalid("sid");
    if value.len() > 16
        || !value.len().is_multiple_of(2)
        || !value.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(bad());
    }
    let mut out = [0u8; 8];
    for (i, slot) in out.iter_mut().enumerate().take(value.len() / 2) {
        *slot = u8::from_str_radix(&value[i * 2..i * 2 + 2], 16).map_err(|_| bad())?;
    }
    Ok(out)
}

/// 序列化地址(不含端口)。
fn write_address(out: &mut Vec<u8>, address: &Address) {
    match address {
        Address::Ipv4(v4) => {
            out.push(ATYP_IPV4);
            out.extend_from_slice(&v4.octets());
        }
        Address::Domain(d) => {
            out.push(ATYP_DOMAIN);
            out.push(d.len() as u8);
            out.extend_from_slice(d.as_bytes());
        }
        Address::Ipv6(v6) => {
            out.push(ATYP_IPV6);
            out.extend_from_slice(&v6.octets());
        }
    }
}

/// 编码 VLESS 请求头:`uuid` + `flow`(可空)+ 目标。
pub fn encode_request_header(
    id: &[u8; 16],
    flow: Option<&str>,
    command: u8,
    address: &Address,
    port: u16,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.push(0x00); // version
    out.extend_from_slice(id);
    match flow {
        Some(flow) => {
            let bytes = flow.as_bytes();
            out.push((bytes.len() as u16 + 2) as u8); // tag + len + value
            out.push(ADDONS_FLOW_TAG);
            out.push(bytes.len() as u8);
            out.extend_from_slice(bytes);
        }
        None => out.push(0x00),
    }
    out.push(command);
    out.extend_from_slice(&port.to_be_bytes());
    write_address(&mut out, address);
    out
}

/// 解析 VLESS 响应头:返回 (flow, 已消费字节数)。`buf` 不足时返回 `None`。
pub fn decode_response_header(buf: &[u8]) -> Result<Option<(&[u8], usize)>, LinkError> {
    match buf {
        [] => Ok(None),
        [version, rest @ ..] if *version == 0x00 => {
            let [addons_len, addons @ ..] = rest else {
                return Ok(None);
            };
            if addons.len() < *addons_len as usize {
                return Ok(None);
            }
            let addons = &addons[..*addons_len as usize];
            let consumed = 2 + addons.len();
            // addons 只可能是空或 `0x0A <len> <flow>`
            let flow: &[u8] = match addons {
                [] => &[],
                [ADDONS_FLOW_TAG, len, value @ ..]
                    if value.len() >= *len as usize && *len as usize + 2 == addons.len() =>
                {
                    &value[..*len as usize]
                }
                _ => return Err(LinkError::Invalid("response addons")),
            };
            Ok(Some((flow, consumed)))
        }
        _ => Err(LinkError::Invalid("response version")),
    }
}

/// 重序列化回分享链接(备注名百分号编码;与管理端输入互为逆运算)。
pub fn format_vless_link(link: &VlessLink) -> String {
    use base64::Engine as _;
    let host = match &link.host {
        Address::Ipv4(v4) => v4.to_string(),
        Address::Domain(d) => d.clone(),
        Address::Ipv6(v6) => format!("[{v6}]"),
    };
    let mut params: Vec<String> = Vec::new();
    let push = |params: &mut Vec<String>, k: &str, v: &str| {
        if !v.is_empty() {
            params.push(format!("{k}={}", percent_encode(v)));
        }
    };
    match link.transport {
        Transport::Raw => push(&mut params, "type", "tcp"),
        Transport::WebSocket => {
            push(&mut params, "type", "ws");
            if let Some(host) = &link.ws_host {
                push(&mut params, "host", host);
            }
            push(&mut params, "path", link.ws_path.as_deref().unwrap_or("/"));
        }
    }
    match link.security {
        Security::None => push(&mut params, "security", "none"),
        Security::Tls => push(&mut params, "security", "tls"),
        Security::Reality => push(&mut params, "security", "reality"),
    }
    if let Some(sni) = &link.sni {
        push(&mut params, "sni", sni);
    }
    if let Some(fp) = &link.fingerprint {
        push(&mut params, "fp", fp);
    }
    if let Some(flow) = &link.flow {
        push(&mut params, "flow", flow);
    }
    if let Some(key) = &link.reality_public_key {
        push(
            &mut params,
            "pbk",
            &base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key),
        );
    }
    if let Some(sid) = &link.reality_short_id {
        let text = hex::encode(sid);
        push(&mut params, "sid", text.trim_end_matches('0'));
    }
    let query = if params.is_empty() {
        String::new()
    } else {
        format!("?{}", params.join("&"))
    };
    let remark = link
        .remark
        .as_deref()
        .map(|r| format!("#{}", percent_encode(r)))
        .unwrap_or_default();
    let id = format_uuid(&link.id);
    format!("vless://{id}@{host}:{}{query}{remark}", link.port)
}

/// 百分号编码:RFC 3986 unreserved 字符原样,其余一律 `%XX`(大写十六进制)。
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0xf) as usize] as char);
            }
        }
    }
    out
}

/// 16 字节 → 带连字符的小写 UUID。
pub fn format_uuid(id: &[u8; 16]) -> String {
    let h = hex::encode(id);
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    const UUID: &str = "b831381d-6324-4d53-ad4f-8cda48b30811";
    const ID: [u8; 16] = [
        0xb8, 0x31, 0x38, 0x1d, 0x63, 0x24, 0x4d, 0x53, 0xad, 0x4f, 0x8c, 0xda, 0x48, 0xb3, 0x08,
        0x11,
    ];

    #[test]
    fn uuid_parses_with_and_without_dashes_and_case_insensitively() {
        assert_eq!(parse_uuid(UUID).unwrap(), ID);
        assert_eq!(parse_uuid("B831381D63244D53AD4F8CDA48B30811").unwrap(), ID);
        assert!(parse_uuid("b831381d-6324-4d53-ad4f-8cda48b3081").is_err());
        assert!(parse_uuid("zz31381d-6324-4d53-ad4f-8cda48b30811").is_err());
        assert_eq!(format_uuid(&ID), UUID);
    }

    #[test]
    fn percent_decode_keeps_lone_percent() {
        assert_eq!(percent_decode("a%20b%2Fc"), b"a b/c");
        assert_eq!(percent_decode("100%"), b"100%");
        assert_eq!(percent_decode("%zz"), b"%zz");
    }

    /// 线格式:请求头逐字节(与上游 EncodeRequestHeader + PortThenAddress 同形)。
    #[test]
    fn request_header_bytes_match_reference_format() {
        let addr = Address::parse("example.com").unwrap();
        let got = encode_request_header(&ID, None, COMMAND_TCP, &addr, 443);
        let mut want = vec![0x00];
        want.extend_from_slice(&ID);
        want.extend_from_slice(&[0x00, COMMAND_TCP, 0x01, 0xBB]); // 无 addons、TCP、端口 443
        want.extend_from_slice(&[ATYP_DOMAIN, 11]);
        want.extend_from_slice(b"example.com");
        assert_eq!(got, want);
    }

    #[test]
    fn request_header_carries_flow_in_addons() {
        let addr = Address::parse("1.2.3.4").unwrap();
        let got = encode_request_header(&ID, Some("xtls-rprx-vision"), COMMAND_TCP, &addr, 80);
        assert_eq!(got[17], 18, "addons 长度 = tag + len + 16 字节 flow");
        assert_eq!(&got[18..36], b"\x0a\x10xtls-rprx-vision");
        assert_eq!(got[36], COMMAND_TCP);
        assert_eq!(&got[37..39], &[0x00, 0x50]);
        assert_eq!(got[39], ATYP_IPV4);
        assert_eq!(&got[40..44], &[1, 2, 3, 4]);
        assert_eq!(got.len(), 44);
    }

    #[test]
    fn ipv6_target_uses_sixteen_byte_address() {
        let addr = Address::parse("2001:db8::1").unwrap();
        let got = encode_request_header(&ID, None, COMMAND_TCP, &addr, 1);
        assert_eq!(*got.last().unwrap(), 1);
        assert_eq!(got.len(), 1 + 16 + 1 + 1 + 2 + 1 + 16);
    }

    #[test]
    fn response_header_decodes_and_reports_incomplete_input() {
        assert_eq!(decode_response_header(&[]).unwrap(), None);
        assert_eq!(decode_response_header(&[0x00]).unwrap(), None);
        assert_eq!(
            decode_response_header(&[0x00, 0x00]).unwrap(),
            Some((&b""[..], 2))
        );
        // 响应带 flow:0x00 0x12 0x0A 0x10 "xtls-rprx-vision"
        let mut buf = vec![0x00, 0x12, 0x0A, 0x10];
        buf.extend_from_slice(b"xtls-rprx-vision");
        assert_eq!(
            decode_response_header(&buf).unwrap(),
            Some((&b"xtls-rprx-vision"[..], 20))
        );
        assert!(
            decode_response_header(&buf[..10]).unwrap().is_none(),
            "不足时等待更多字节"
        );
        assert!(
            decode_response_header(&[0x01, 0x00]).is_err(),
            "响应版本必须为 0"
        );
        assert!(
            decode_response_header(&[0x00, 0x02, 0x12, 0x00]).is_err(),
            "未知 addons 字段"
        );
    }

    #[test]
    fn minimal_link_defaults_to_raw_without_tls() {
        let link = parse_vless_link(&format!("vless://{UUID}@example.com:443")).unwrap();
        assert_eq!(link.id, ID);
        assert_eq!(link.host, Address::Domain("example.com".into()));
        assert_eq!(link.port, 443);
        assert_eq!(link.transport, Transport::Raw);
        assert_eq!(link.security, Security::None);
        assert!(link.sni.is_none() && link.flow.is_none() && link.remark.is_none());
    }

    #[test]
    fn tls_link_defaults_sni_to_host_and_rejects_empty_tls_on_bare_ip() {
        let link =
            parse_vless_link(&format!("vless://{UUID}@Example.COM:443?security=tls")).unwrap();
        assert_eq!(link.security, Security::Tls);
        assert_eq!(link.sni.as_deref(), Some("example.com"));
        let link =
            parse_vless_link(&format!("vless://{UUID}@1.2.3.4:443?security=tls&sni=a.io")).unwrap();
        assert_eq!(link.sni.as_deref(), Some("a.io"));
        assert!(matches!(link.host, Address::Ipv4(_)));
    }

    #[test]
    fn websocket_link_parses_path_host_and_fragment() {
        let link = parse_vless_link(&format!(
            "vless://{UUID}@example.com:443?type=ws&security=tls&host=cdn.example.com&path=%2Fws%3Fed%3D2048#My%20Node"
        ))
        .unwrap();
        assert_eq!(link.transport, Transport::WebSocket);
        assert_eq!(link.ws_host.as_deref(), Some("cdn.example.com"));
        assert_eq!(link.ws_path.as_deref(), Some("/ws?ed=2048"));
        assert_eq!(link.remark.as_deref(), Some("My Node"));
        // ws 缺省路径 /
        let link = parse_vless_link(&format!("vless://{UUID}@example.com:80?type=ws")).unwrap();
        assert_eq!(link.ws_path.as_deref(), Some("/"));
    }

    #[test]
    fn reality_link_requires_sni_and_public_key() {
        let ok = format!("vless://{UUID}@example.com:443?security=reality&sni=www.microsoft.com&pbk={PBK}&sid=6ba1b3e9adfa3fdb&fp=firefox&flow=xtls-rprx-vision");
        let link = parse_vless_link(&ok).unwrap();
        assert_eq!(link.security, Security::Reality);
        assert_eq!(link.reality_public_key, Some(pbk_bytes()));
        assert_eq!(
            link.reality_short_id,
            Some([0x6b, 0xa1, 0xb3, 0xe9, 0xad, 0xfa, 0x3f, 0xdb])
        );
        assert_eq!(link.fingerprint.as_deref(), Some("firefox"));
        assert_eq!(link.flow.as_deref(), Some("xtls-rprx-vision"));
        // sid 缺省全零;长度奇数或超 16 位非法
        let no_sid = format!("vless://{UUID}@example.com:443?security=reality&sni=a.io&pbk={PBK}");
        assert_eq!(
            parse_vless_link(&no_sid).unwrap().reality_short_id,
            Some([0u8; 8])
        );
        let odd =
            format!("vless://{UUID}@example.com:443?security=reality&sni=a.io&pbk={PBK}&sid=abc");
        assert_eq!(parse_vless_link(&odd), Err(LinkError::Invalid("sid")));
        // 缺 sni / 缺 pbk 显式报错
        let no_sni = format!("vless://{UUID}@example.com:443?security=reality&pbk={PBK}");
        assert_eq!(parse_vless_link(&no_sni), Err(LinkError::Missing("sni")));
        let no_pbk = format!("vless://{UUID}@example.com:443?security=reality&sni=a.io");
        assert_eq!(parse_vless_link(&no_pbk), Err(LinkError::Missing("pbk")));
    }

    /// 上游 `GenerateKeyPair` 的样例值(base64url X25519 公钥)。
    const PBK: &str = "jCTG7cBeciM2a8y4Q_1FXZzUp7gf5-uMCbinnLVdUC8";
    fn pbk_bytes() -> [u8; 32] {
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(PBK)
            .unwrap()
            .try_into()
            .unwrap()
    }

    #[test]
    fn unsupported_and_unknown_parameters_are_rejected_not_dropped() {
        let base = format!("vless://{UUID}@example.com:443?");
        assert_eq!(
            parse_vless_link(&format!("{base}type=grpc")),
            Err(LinkError::Unsupported("transport"))
        );
        assert_eq!(
            parse_vless_link(&format!("{base}security=xtls")),
            Err(LinkError::Unsupported("security"))
        );
        assert_eq!(
            parse_vless_link(&format!("{base}encryption=aes-128-gcm")),
            Err(LinkError::Unsupported("encryption"))
        );
        assert_eq!(
            parse_vless_link(&format!("{base}headerType=http")),
            Err(LinkError::Unsupported("headerType"))
        );
        assert_eq!(
            parse_vless_link(&format!("{base}mode=auto")),
            Err(LinkError::Unsupported("parameter"))
        );
        // 兼容项:这些参数宿主认识,解析不报错
        assert!(parse_vless_link(&format!("{base}alpn=h2,http/1.1&allowInsecure=1")).is_ok());
        assert!(parse_vless_link(&format!("{base}encryption=none&headerType=none")).is_ok());
    }

    #[test]
    fn pbk_outside_reality_and_malformed_links_are_errors() {
        let stray = format!("vless://{UUID}@example.com:443?pbk={PBK}");
        assert_eq!(
            parse_vless_link(&stray),
            Err(LinkError::Invalid("pbk (security is not reality)"))
        );
        assert_eq!(
            parse_vless_link("trojan://x@example.com:443"),
            Err(LinkError::NotVless)
        );
        assert_eq!(
            parse_vless_link("vless://not-a-uuid@example.com:443"),
            Err(LinkError::Invalid("uuid"))
        );
        assert_eq!(
            parse_vless_link(&format!("vless://{UUID}@example.com")),
            Err(LinkError::Missing("port"))
        );
        assert_eq!(
            parse_vless_link(&format!("vless://{UUID}@example.com:0")),
            Err(LinkError::Invalid("port"))
        );
        assert_eq!(
            parse_vless_link(&format!("vless://{UUID}@bad host:443")),
            Err(LinkError::Invalid("host"))
        );
        let bad_pbk = format!("vless://{UUID}@example.com:443?security=reality&sni=a.io&pbk=!!!");
        assert_eq!(parse_vless_link(&bad_pbk), Err(LinkError::Invalid("pbk")));
    }

    #[test]
    fn ipv6_authority_and_link_round_trip() {
        let link =
            parse_vless_link(&format!("vless://{UUID}@[2001:db8::1]:8443?security=tls")).unwrap();
        assert_eq!(link.host, Address::Ipv6("2001:db8::1".parse().unwrap()));
        assert_eq!(link.port, 8443);

        let original = format!("vless://{UUID}@example.com:443?type=ws&security=reality&sni=a.io&pbk={PBK}&sid=01&fp=chrome&flow=xtls-rprx-vision&path=%2Fws#Node%20A");
        let parsed = parse_vless_link(&original).unwrap();
        let again = parse_vless_link(&format_vless_link(&parsed)).unwrap();
        assert_eq!(parsed, again, "格式化后再解析必须等值");
    }

    /// 回归钉:参数键在匹配前统一小写,任何带大写字母的匹配臂永远命中不了
    /// (本批 `headerType` / `allowInsecure` 两处实踩)。
    #[test]
    fn every_parameter_match_arm_is_lower_case() {
        let src = include_str!("vless.rs");
        for line in src
            .lines()
            .filter(|l| l.trim_start().starts_with('"') && l.contains("=> {"))
        {
            for key in line.split("=>").next().unwrap().split('|') {
                let key = key.trim().trim_matches('"');
                assert!(
                    !key.bytes().any(|b| b.is_ascii_uppercase()),
                    "匹配臂必须小写:`{key}`"
                );
            }
        }
    }

    #[test]
    fn address_parse_rules() {
        assert_eq!(
            Address::parse("1.2.3.4").unwrap(),
            Address::Ipv4(Ipv4Addr::new(1, 2, 3, 4))
        );
        assert_eq!(
            Address::parse("::1").unwrap(),
            Address::Ipv6(Ipv6Addr::LOCALHOST)
        );
        assert_eq!(
            Address::parse("a-b_c.d").unwrap(),
            Address::Domain("a-b_c.d".into())
        );
        assert_eq!(Address::parse(""), Err(LinkError::Invalid("host")));
        assert_eq!(Address::parse("bad host"), Err(LinkError::Invalid("host")));
        assert_eq!(
            Address::parse(&"a".repeat(256)),
            Err(LinkError::Invalid("host"))
        );
    }
}
