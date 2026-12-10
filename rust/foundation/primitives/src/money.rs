//! 金额单位单源(AURUM_V1 D1):金额(amount)持久化一律整数 **micro-USD**
//! (1 USD = 1_000_000;6 位小数精度,杜绝浮点累加漂移)。
//! 线上 API 入参/出参与前端展示一律 USD 十进制:写路径经 [`usd_to_micros`]
//! 换算、读路径除回(聚合 SQL `SUM(cost_micros) / 1e6` 或 [`micros_to_usd`])。
//!
//! **TG05/D3 表征矩阵**(三种十进制表征均为显式契约,零隐式转换):
//! * 存储/算术 = 整数 micro(本模块;模型三价/倍率自 070/双倍率迁移起同为
//!   INTEGER 轨,计价算术住 `pricing` crate 唯一取整点);
//! * 网关 API 金额出参 = USD 十进制 JSON number([`micros_to_usd`]);
//! * 上游余额面 = 美分取整十进制**字符串**([`micros_to_decimal_string`],
//!   DriverBalance 契约形态)。
//!
//! 非 USD 币种(CNY 充值通道的通道侧应收额/汇率)恒以相邻 `currency` 字段
//! 显式承载,数值换算走 [`micros_to_major_units`](micro = 1e-6 主单位的
//! 币种无关语义),禁借 USD 名出线(M1 教训)。

/// micro-USD 每美元(1 USD = 1e6 micros)
pub const MICROS_PER_USD: i64 = 1_000_000;

/// USD 十进制 → 整数 micro-USD(半 away-from-zero 取整)。
/// 输入必须有限且非负:负数/NaN 属调用方校验缺口(400 `invalid_price` /
/// `invalid_amount`),此处防御性断言拦截而非静默钳制。
pub fn usd_to_micros(usd: f64) -> i64 {
    debug_assert!(
        usd.is_finite() && usd >= 0.0,
        "usd_to_micros requires a finite non-negative USD amount"
    );
    (usd * MICROS_PER_USD as f64).round() as i64
}

/// 整数 micro-USD → USD 十进制(除回;结果与同值十进制字面量落在同一 double)
pub fn micros_to_usd(micros: i64) -> f64 {
    micros as f64 / MICROS_PER_USD as f64
}

/// 任意币种 micro(1e-6 **主单位**)→ 主单位十进制(f64)。
/// TG05/D3(M1):USD 专用恒走 [`micros_to_usd`];非 USD(CNY 充值通道)用本
/// 函数令「micro = 1e-6 主单位」币种无关语义显式化 —— 数值算法与
/// [`micros_to_usd`] 同式,币种由调用点相邻 `currency` 字段显式承载。
pub fn micros_to_major_units(micros: i64) -> f64 {
    micros as f64 / MICROS_PER_USD as f64
}

/// 整数 micro → 美分取整十进制字符串(`"123.45"`;厘位半 away-from-zero,
/// 纯整数算术零浮点)。TG05/D3(M2):上游余额面唯一格式化点 —— DriverBalance
/// 契约形态 = 美分两位小数字符串,禁调用点 `format!("{:.2}")` 就地展开。
pub fn micros_to_decimal_string(micros: i64) -> String {
    let cents = if micros >= 0 {
        (micros + 5_000) / 10_000
    } else {
        -(((-micros) + 5_000) / 10_000)
    };
    let neg = cents < 0;
    let whole = cents.abs() / 100;
    let frac = cents.abs() % 100;
    let sign = if neg { "-" } else { "" };
    format!("{sign}{whole}.{frac:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_decimal_usd() {
        for usd in [0.0, 0.01, 0.1, 1.0, 9.9, 19.99, 123.456789, 1_000_000.0] {
            let micros = usd_to_micros(usd);
            assert!((micros_to_usd(micros) - usd).abs() < 1e-9, "usd {usd}");
        }
    }

    #[test]
    fn rounds_half_away_from_zero() {
        assert_eq!(usd_to_micros(0.0000005), 1); // 0.5 micro → 1
        assert_eq!(usd_to_micros(0.0000015), 2);
        assert_eq!(usd_to_micros(0.0000014), 1);
    }

    #[test]
    fn sub_micro_precision_rounds_to_nearest() {
        // 19.9999996 USD → 19_999_999.6 micros → 20_000_000
        assert_eq!(usd_to_micros(19.999_999_6), 20_000_000);
    }

    #[test]
    fn decimal_string_is_cent_rounded_half_away() {
        // 厘位半 away-from-zero;负值对称;零负形(("-0.00") 禁)
        assert_eq!(micros_to_decimal_string(0), "0.00");
        assert_eq!(micros_to_decimal_string(1_234_567), "1.23");
        assert_eq!(micros_to_decimal_string(1_236_567), "1.24");
        assert_eq!(micros_to_decimal_string(5_000), "0.01");
        assert_eq!(micros_to_decimal_string(4_999), "0.00");
        assert_eq!(micros_to_decimal_string(-5_000), "-0.01");
        assert_eq!(micros_to_decimal_string(-4_999), "0.00");
        assert_eq!(micros_to_decimal_string(123_456_789_012), "123456.79");
    }

    #[test]
    fn major_units_is_currency_neutral() {
        // micro = 1e-6 主单位:与 micros_to_usd 同式,币种由调用点承载
        assert_eq!(micros_to_major_units(1_234_567), 1.234567);
        assert_eq!(micros_to_major_units(-250_000), -0.25);
    }

    #[test]
    fn concurrent_micro_conversions_are_consistent() {
        // TG05 判据「批量转换/并发压力」:多线程同输入恒同输出,零漂移零竞态
        let handles: Vec<_> = (0..8)
            .map(|t| {
                std::thread::spawn(move || {
                    for i in 0..25_000i64 {
                        let m = i * 137 + t;
                        // 字符串面:解析回浮点 ×100 == 美分整数(唯一真值)
                        let s = micros_to_decimal_string(m);
                        let cents = if m >= 0 {
                            (m + 5_000) / 10_000
                        } else {
                            -((-m + 5_000) / 10_000)
                        };
                        assert_eq!(
                            (s.parse::<f64>().unwrap() * 100.0).round() as i64,
                            cents,
                            "micros {m} → {s}"
                        );
                        // number 面:除回再乘回 == 原值(同值 double 往返)
                        let back = (micros_to_usd(m) * MICROS_PER_USD as f64).round() as i64;
                        assert_eq!(back, m, "micros {m} 往返");
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().expect("stress thread must not panic");
        }
    }
}
