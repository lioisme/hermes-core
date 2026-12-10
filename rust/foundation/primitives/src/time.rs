//! 时间单源(HARMONY_V1 D6;APOGEE_V1 D1.1 升级,不变量 V2):后端全链
//! **unix epoch 秒**(INTEGER 列)唯一取时/换算点,存储与比较零字符串;
//! RFC3339(`Z` 后缀,秒精度)仅存在于序列化边界([`format_epoch`]),
//! API 出参契约因此不变。毫秒历史精度([`epoch_of_rfc3339`] 兼容解析)
//! 仅作为输入侧宽容,不再有任何存储形态。
//!
//! R13 纪律(后端零本地时区)的实现面收口:本模块只产 UTC,
//! 不暴露任何本地时区语义。

use chrono::{DateTime, TimeZone, Utc};

/// APOGEE_V1 D1.1/V2:全库时间存储唯一形态 = **unix epoch 秒**(UTC INTEGER 列)。
/// 本函数是全程序唯一取时钟点(取代 `now_ts` 字符串形态;写路径一律显式传参,
/// DDL 不留 DEFAULT)。
/// 一天的秒数(86400;RT-F3 反模式清零:全仓 39 处字面量收敛此单源)。
pub const DAY_SECS: i64 = 86_400;

pub fn now_epoch() -> i64 {
    Utc::now().timestamp()
}

/// 当前墙钟毫秒(TG05/D2:wire 面取时点 —— 上游 OAuth/云 API 以毫秒承载
/// 时间戳与 expires 的腿,取时恒走本单源;存储恒 [`now_epoch`] 秒,毫秒禁入库)。
pub fn now_epoch_millis() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// 当前墙钟纳秒(TG05/D2:非存储单调性用途的唯一取时点 —— 协议层 chunk id
/// 外观盐等「进程内唯一性」语义;i128 承载 as_nanos 原生宽度,292 年溢出余量)。
pub fn now_epoch_nanos() -> i128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0)
}

/// epoch 毫秒 → epoch 秒(TG05/D2 **唯一换算点**:驱动面禁裸 `/1000` 就地
/// 换算 —— 单位语义在此成文,两处手搓即两处漂移)。负值向**下**取整
/// (`div_euclid`,与 [`utc_day_start`] 日切同律);亚秒信息有意丢弃 ——
/// 存储形态 = epoch 秒 INTEGER,毫秒仅上游 wire。
pub fn epoch_millis_to_secs(millis: i64) -> i64 {
    millis.div_euclid(1000)
}

/// UTC 年(TG05/D1:模板槽位/页脚版权年;取时恒经 [`now_epoch`] 单源,
/// `chrono::Utc` 显式 UTC,R13 合规 —— 年份只有一种算法,就不该有第二个实现点)。
pub fn utc_year(epoch: i64) -> i32 {
    use chrono::Datelike;
    Utc.timestamp_opt(epoch, 0)
        .single()
        .expect("chrono epoch→UTC is total")
        .year()
}

/// epoch 秒 → RFC3339 秒精度 UTC(`Z` 后缀)。**仅序列化边界使用**
/// (TimeStamp serde / 报表出参);存储与比较零字符串。
pub fn format_epoch(epoch: i64) -> String {
    Utc.timestamp_opt(epoch, 0)
        .single()
        .expect("chrono epoch→UTC is total")
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// RFC3339 输入(含历史毫秒精度)→ epoch 秒;解析失败 None(调用方 400 /
/// fail-closed 语义自行选择,如订阅 end_date 坏串 = 0 = 已过期)。
pub fn epoch_of_rfc3339(value: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(value.trim())
        .ok()
        .map(|dt| dt.timestamp())
}

/// COPPER_V1 D2:`YYYYMMDDTHHMMSSZ` 紧凑 UTC 形态(华为云 `x-sdk-date` 与
/// AWS 系 `dateStamp` 的共同形状:ISO-8601 去 `-`/`:`,毫秒丢弃)。
///
/// 单源理由与 [`format_epoch`] 同:日期格式是**契约字面量**(参与 HMAC 签名
/// 串),两处手搓即两处漂移;此处是唯一实现点,`%Y%m%dT%H%M%SZ` 是 chrono
/// 的固定字面格式(无本地时区语义,R13 不破)。
pub fn format_compact_utc(epoch: i64) -> String {
    Utc.timestamp_opt(epoch, 0)
        .single()
        .expect("chrono epoch→UTC is total")
        .format("%Y%m%dT%H%M%SZ")
        .to_string()
}

/// COPPER_V1 D2:HTTP-date(RFC 1123)UTC 形态,如 `Wed, 21 Oct 2015 07:28:00 GMT`
/// (HMAC-SHA1 account 腿的 `Date` 头字面;客户端 `toUTCString()` 同形)。
pub fn format_rfc1123_utc(epoch: i64) -> String {
    Utc.timestamp_opt(epoch, 0)
        .single()
        .expect("chrono epoch→UTC is total")
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string()
}

/// UTC 日切下界(TERRA_V1 D5,V2 单源收口):epoch 秒 → 当日 UTC 零点秒。
/// 纯整数算术(`rem_euclid` 对负 epoch 同样正确),零 chrono 调用 —— 日界
/// 只有一种算法,就不该有第二个实现点(旧形态在 account 里手搓
/// `Utc::now().date_naive()…expect(...)`,是 V2「时间单源」的漏项)。
pub fn utc_day_start(epoch: i64) -> i64 {
    epoch - epoch.rem_euclid(86_400)
}

/// 当前时间(RFC3339 秒精度,UTC,`Z` 后缀)。
///
/// **AP4 治理注记**:仅供出参序列化兼容路径(如测试断言辅助)使用;
/// 存储写入一律 [`now_epoch`],SQL 中禁出现时间字符串比较。
pub fn now_ts() -> String {
    format_epoch(now_epoch())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_ts_is_rfc3339_utc_seconds() {
        let s = now_ts();
        assert_eq!(s.len(), 20, "seconds precision `YYYY-MM-DDTHH:MM:SSZ`: {s}");
        assert!(s.ends_with('Z'), "must end with Z: {s}");
        let parsed = chrono::DateTime::parse_from_rfc3339(&s).expect("must parse as RFC3339");
        assert_eq!(parsed.to_rfc3339_opts(chrono::SecondsFormat::Secs, true), s);
    }

    #[test]
    fn now_ts_parses_with_legacy_millis_reader() {
        // 与网关侧历史毫秒串输入的双精度兼容契约:秒形态必须可解析
        let s = now_ts();
        assert!(chrono::DateTime::parse_from_rfc3339(&s).is_ok());
    }

    #[test]
    fn epoch_format_roundtrip() {
        for e in [0i64, 1_727_000_000, 2_500_000_000, 946_684_800] {
            let s = format_epoch(e);
            assert_eq!(epoch_of_rfc3339(&s), Some(e), "{e} → {s}");
            assert_eq!(s.len(), 20, "seconds precision: {s}");
        }
        // 当前时刻单调兼容
        let e = now_epoch();
        assert!((e - Utc::now().timestamp()).abs() <= 1);
    }

    #[test]
    fn utc_day_start_is_pure_integer_utc_floor() {
        // 日切点自身不动;窗内任意秒回到同一零点
        let day = 1_789_430_400i64; // 2026-09-15T00:00:00Z
        assert_eq!(utc_day_start(day), day);
        for off in [1, 3_600, 86_399] {
            assert_eq!(utc_day_start(day + off), day, "offset {off}");
        }
        assert_eq!(utc_day_start(day + 86_400), day + 86_400, "次日零点");
        // 负 epoch(1970 前)向**下**取整,不是向零截断
        assert_eq!(utc_day_start(-1), -86_400);
        assert_eq!(utc_day_start(-86_400), -86_400);
        // 与 chrono 现算等值(收口前的两条轨必须同值,否则本函数是错的那条)
        for e in [0i64, 1_727_000_000, day, day + 86_399, -1, -90_000] {
            let via_chrono = Utc
                .timestamp_opt(e, 0)
                .single()
                .unwrap()
                .date_naive()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp();
            assert_eq!(utc_day_start(e), via_chrono, "chrono 对照 {e}");
        }
    }

    #[test]
    fn epoch_parser_accepts_legacy_millis_precision() {
        // 历史 account 域 %fZ 毫秒串:解析宽容、截断至秒(仅输入侧)
        assert_eq!(
            epoch_of_rfc3339("2026-09-15T00:00:00.123Z"),
            Some(1_789_430_400)
        );
        assert_eq!(
            epoch_of_rfc3339("2026-09-15T00:00:00Z"),
            Some(1_789_430_400)
        );
        assert_eq!(
            epoch_of_rfc3339(" 2026-09-15T00:00:00Z "),
            Some(1_789_430_400)
        );
        assert_eq!(epoch_of_rfc3339("2026-13-45"), None);
    }

    #[test]
    fn epoch_millis_conversion_is_floor_for_negatives() {
        // 唯一换算点:正值截断、负值向下取整(div_euclid 与日切同律)
        assert_eq!(epoch_millis_to_secs(1_789_430_400_123), 1_789_430_400);
        assert_eq!(epoch_millis_to_secs(999), 0);
        assert_eq!(epoch_millis_to_secs(-1), -1);
        assert_eq!(epoch_millis_to_secs(-1000), -1);
        assert_eq!(epoch_millis_to_secs(-1001), -2);
    }

    #[test]
    fn now_epoch_millis_tracks_seconds_clock() {
        // 双单源同律:毫秒钟与秒钟差 ≤1s(跨秒边界取证窗)
        let ms = now_epoch_millis();
        let s = now_epoch();
        assert!((ms / 1000 - s).abs() <= 1, "ms {ms} vs s {s}");
    }

    #[test]
    fn utc_year_is_utc_not_local() {
        // 1970 纪元 / 1969 负值(向下) / 闰日 / 当前年:全 UTC 口径
        assert_eq!(utc_year(0), 1970);
        assert_eq!(utc_year(-1), 1969);
        assert_eq!(utc_year(1_789_430_400), 2026); // 2026-09-15T00:00:00Z
        assert_eq!(utc_year(951_782_400), 2000); // 2000-02-29T00:00:00Z
        assert_eq!(utc_year(now_epoch()), utc_year(now_epoch() + 1));
    }
}
