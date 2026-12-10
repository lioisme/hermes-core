//! 时间/状态新类型(APOGEE_V1 D1.1/D1.2):存储列 = INTEGER(epoch 秒 / 0-1),
//! 线上契约 = RFC3339 字符串 / `"success"|"error"` 字符串 —— 转换收敛于本模块的
//! serde 边界,消费方类型即终态类型(不变量 V2;AP4:SQL 内零时间字符串运算)。
//!
//! sqlx 侧经 `#[sqlx(transparent)]` 以 BIGINT/INTEGER 编解码(sqlite 动态类型下
//! INTEGER 列与 i64/bool 双向兼容);serde 侧字符串形态保证 API 零变化。

use serde::de::{self, Deserializer, Visitor};
use serde::ser::Serializer;
use std::fmt;

/// unix epoch 秒(RFC3339 序列化)。NULL 不存在(全列 NOT NULL;未知语义
/// 由各表自行用 0 哨兵或可空 Option 表达)。
#[derive(sqlx::Type, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[sqlx(transparent)]
pub struct TimeStamp(pub i64);

impl TimeStamp {
    /// epoch 0(迁移坏串 fail-closed / 「永不过期」反向哨兵等既有语义平移)。
    pub const ZERO: TimeStamp = TimeStamp(0);

    /// 全程序唯一取时钟点。
    pub fn now() -> Self {
        Self(hermes_core_primitives::time::now_epoch())
    }

    pub fn epoch(self) -> i64 {
        self.0
    }

    pub fn to_rfc3339(self) -> String {
        hermes_core_primitives::time::format_epoch(self.0)
    }

    /// 输入侧宽容解析(RFC3339 秒/毫秒精度);失败 None(调用方 400/fail-closed)。
    pub fn from_rfc3339(value: &str) -> Option<Self> {
        hermes_core_primitives::time::epoch_of_rfc3339(value).map(Self)
    }

    /// 本地日界辅助(V4/D2.1 消费):epoch → 偏移后 day 序号。
    pub fn day_bucket(self, tz_offset_minutes: i64) -> i64 {
        (self.0 + tz_offset_minutes * 60).div_euclid(hermes_core_primitives::time::DAY_SECS)
    }
}

impl fmt::Display for TimeStamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_rfc3339())
    }
}

impl serde::Serialize for TimeStamp {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_rfc3339())
    }
}

struct TsVisitor;

impl<'de> Visitor<'de> for TsVisitor {
    type Value = TimeStamp;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("RFC3339 string or unix epoch integer")
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<TimeStamp, E> {
        Ok(TimeStamp(v))
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<TimeStamp, E> {
        i64::try_from(v).map(TimeStamp).map_err(de::Error::custom)
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<TimeStamp, E> {
        TimeStamp::from_rfc3339(v)
            .ok_or_else(|| de::Error::invalid_value(de::Unexpected::Str(v), &self))
    }
}

impl<'de> serde::Deserialize<'de> for TimeStamp {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<TimeStamp, D::Error> {
        d.deserialize_any(TsVisitor)
    }
}

/// 结果语义原语(PLATINUM_V1 D16:原业务词命名更名 `Outcome` ——
/// success|error 二值成败语义属通用原语,宿主调用记录 是其消费方而非定义方;
/// 存储 INTEGER 0|1,契约字符串 `success`/`error`,APOGEE_V1 D1.2)。
#[derive(sqlx::Type, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[sqlx(transparent)]
pub struct Outcome(pub bool);

impl Outcome {
    pub const SUCCESS: Outcome = Outcome(true);
    pub const ERROR: Outcome = Outcome(false);

    pub fn as_str(self) -> &'static str {
        if self.0 {
            "success"
        } else {
            "error"
        }
    }

    /// 闭集解析(查询参 status 用);未知值 None。
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "success" => Some(Self::SUCCESS),
            "error" => Some(Self::ERROR),
            _ => None,
        }
    }

    /// SQL 字面量(聚合片段常量拼接用;bool→0/1 无注入面)。
    pub fn as_i64(self) -> i64 {
        self.0 as i64
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl serde::Serialize for Outcome {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

struct StatusVisitor;

impl<'de> Visitor<'de> for StatusVisitor {
    type Value = Outcome;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("`success`/`error`, bool, or 0/1")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Outcome, E> {
        Ok(Outcome(v))
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Outcome, E> {
        match v {
            0 => Ok(Outcome::ERROR),
            1 => Ok(Outcome::SUCCESS),
            other => Err(de::Error::custom(format!("invalid status int {other}"))),
        }
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Outcome, E> {
        self.visit_i64(i64::try_from(v).unwrap_or(-1))
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<Outcome, E> {
        Outcome::parse(v).ok_or_else(|| de::Error::invalid_value(de::Unexpected::Str(v), &self))
    }
}

impl<'de> serde::Deserialize<'de> for Outcome {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Outcome, D::Error> {
        d.deserialize_any(StatusVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_serde_string_shape() {
        let t = TimeStamp::from_rfc3339("2026-09-15T00:00:00Z").unwrap();
        assert_eq!(t.epoch(), 1_789_430_400);
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(json, "\"2026-09-15T00:00:00Z\"");
        let back: TimeStamp = serde_json::from_str(&json).unwrap();
        assert_eq!(back, t);
        // 整数输入亦接受(epoch 直给)
        let via_int: TimeStamp = serde_json::from_str("1789430400").unwrap();
        assert_eq!(via_int, t);
        let bad: Result<TimeStamp, _> = serde_json::from_str("\"nope\"");
        assert!(bad.is_err());
    }

    #[test]
    fn option_timestamp_null_passthrough() {
        let v: Option<TimeStamp> = None;
        assert_eq!(serde_json::to_string(&v).unwrap(), "null");
        let back: Option<TimeStamp> = serde_json::from_str("null").unwrap();
        assert!(back.is_none());
    }

    #[test]
    fn log_status_serde_closed_set() {
        assert_eq!(
            serde_json::to_string(&Outcome::SUCCESS).unwrap(),
            "\"success\""
        );
        assert_eq!(serde_json::to_string(&Outcome::ERROR).unwrap(), "\"error\"");
        let s: Outcome = serde_json::from_str("\"error\"").unwrap();
        assert_eq!(s, Outcome::ERROR);
        let i: Outcome = serde_json::from_str("1").unwrap();
        assert_eq!(i, Outcome::SUCCESS);
        let bad: Result<Outcome, _> = serde_json::from_str("\"weird\"");
        assert!(bad.is_err());
        assert_eq!(Outcome::parse("pending"), None);
        assert_eq!(Outcome::SUCCESS.as_i64(), 1);
    }

    #[test]
    fn day_bucket_tz_aware() {
        // UTC 当日 23:30 = 东八区次日
        let t = TimeStamp(1_789_430_400 + 23 * 3600 + 30 * 60);
        assert_ne!(t.day_bucket(0), t.day_bucket(480));
        assert_eq!(t.day_bucket(480), t.day_bucket(0) + 1);
    }
}
