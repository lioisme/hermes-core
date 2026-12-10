//! Crockford Base32 码原语(RUTHENIUM_V1 D10 上移单源;原 commerce::redeem_code
//! 内联实现迁入 —— 兑换码与邀请码同用「人读无歧义」字母表,原语层一份实现)。
//!
//! 字母表 = 0-9 + 大写去歧义集(无 I/L/O/U);归一:I/L→1、O→0,剔分隔符
//! 与非法字符;生成 = OsRng,5 bit/符。

/// Crockford 字母表(0-9 + A-Z 去歧义)。
pub const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// 生成一枚定长码(OsRng;归一形态,大写无分隔符)。`len` 符 × 5 bit 熵。
pub fn generate(len: usize) -> String {
    use rand::RngCore;
    // 5 bit/符:字节流按位切(尾位余量丢弃)
    let nbytes = (len * 5).div_ceil(8);
    let mut bytes = vec![0u8; nbytes];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let bit = |idx: usize| (bytes[idx / 8] >> (7 - idx % 8)) & 1;
    let mut out = Vec::with_capacity(len);
    for symbol in 0..len {
        let mut acc = 0usize;
        for b in 0..5 {
            acc = (acc << 1) | usize::from(bit(symbol * 5 + b));
        }
        out.push(ALPHABET[acc]);
    }
    String::from_utf8(out).expect("crockford alphabet is ascii")
}

/// 归一:去 `-`/空格、大写、I/L→1、O→0、剔非法字符(缺符位调用侧按码长校验)。
pub fn normalize(input: &str) -> String {
    input
        .chars()
        .filter(|c| !matches!(c, '-' | ' '))
        .map(|c| c.to_ascii_uppercase())
        .filter_map(|c| match c {
            'I' | 'L' => Some('1'),
            'O' => Some('0'),
            c if ALPHABET.contains(&(c as u8)) => Some(c),
            _ => None,
        })
        .collect()
}

/// 展示形态:5 符分组,`-` 连接(仅展示;存储为归一形态)。
pub fn format_groups(normalized: &str) -> String {
    normalized
        .chars()
        .collect::<Vec<_>>()
        .chunks(5)
        .map(|g| g.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_has_requested_length_and_alphabet() {
        let code = generate(20);
        assert_eq!(code.len(), 20);
        assert!(code.chars().all(|c| ALPHABET.contains(&(c as u8))));
        // 两枚码同位不同符(概率性;100 bit 下全同概率可忽略,取 3 枚对照)
        assert_ne!(generate(20), generate(20));
    }

    #[test]
    fn normalize_maps_ambiguous_symbols() {
        assert_eq!(normalize("oIl1-0O"), "011100");
        assert_eq!(normalize("ab cd"), "ABCD");
        assert_eq!(normalize("Uu@"), ""); // U 与非法字符剔除
    }

    #[test]
    fn format_groups_every_five() {
        // 20 符 = 5-5-5-5 四组;去分隔符后与归一形逐字节一致
        let code = generate(20);
        let formatted = format_groups(&code);
        assert_eq!(
            formatted,
            format!(
                "{}-{}-{}-{}",
                &code[0..5],
                &code[5..10],
                &code[10..15],
                &code[15..20]
            )
        );
        assert_eq!(formatted.replace('-', ""), code);
    }
}
