//! Integer pricing arithmetic for normalized token usage and per-request rates.
//!
//! Rates are micro-USD per million tokens; per-request prices are micro-USD per call.
//! Canonical prompt usage includes cached and cache-write tokens. Counts and rates
//! are clamped to nonnegative values, with uncached usage clamped independently.
//! Intermediate products use i128; final results round half up and saturate to i64.

use serde::{Deserialize, Serialize};

/// 一百万 tokens(计价分母,唯一字面量位;R9 口径)
pub const TOKENS_PER_M: i128 = 1_000_000;

/// Token-based or fixed per-request pricing.
///
/// * [`PricingMode::PerToken`](缺省):按量三价 × Token(本模块公式)。
/// * [`PricingMode::PerRequest`]:应付恒 = `price_per_request_micros`
///   (按次单价,与 Token 无关 —— Token 仍落账,仅作观测)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PricingMode {
    #[default]
    PerToken,
    PerRequest,
}

impl PricingMode {
    /// Stable snake_case wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PerToken => "per_token",
            Self::PerRequest => "per_request",
        }
    }

    /// 反解析(非法值 = None,不猜;写路径闭集校验与前端直出共用)。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "per_token" => Some(Self::PerToken),
            "per_request" => Some(Self::PerRequest),
            _ => None,
        }
    }
}

/// 计价率快照(三价 micro-USD/1M + 15D D02 双计价模式)。
///
/// A value snapshot, independent of its source or persistence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingRates {
    /// 未命中缓存的输入单价(micro-USD / 1M prompt tokens)
    pub input_per_mtok: i64,
    /// 输出单价(micro-USD / 1M completion tokens)
    pub output_per_mtok: i64,
    /// 缓存命中单价(micro-USD / 1M cached tokens;0 = 缓存免费)
    pub cache_per_mtok: i64,
    /// 缓存写入单价(micro-USD / 1M cache-write tokens;0 = 回落输入价 = 存量语义)
    #[serde(default)]
    pub cache_write_per_mtok: i64,
    /// 15D D02:计价模式(per_token 缺省)
    #[serde(default)]
    pub pricing_mode: PricingMode,
    /// 15D D02:按次单价(micro-USD / call;`PerRequest` 模式下为应付恒值)
    #[serde(default)]
    pub price_per_request_micros: i64,
}

impl BillingRates {
    /// 免费档(三价 0):错误行/断连零用量行的计费锚。
    pub const FREE: BillingRates = BillingRates {
        input_per_mtok: 0,
        output_per_mtok: 0,
        cache_per_mtok: 0,
        cache_write_per_mtok: 0,
        pricing_mode: PricingMode::PerToken,
        price_per_request_micros: 0,
    };
}

/// canonical token 计量(prompt ⊇ cached 口径;落账边界先 [`Self::normalized`])。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TokenMetering {
    /// canonical 输入总量(**包含** cached 与 cache_write)
    pub prompt: i64,
    pub completion: i64,
    /// 缓存命中(cache read)
    pub cached: i64,
    /// 缓存写入总量(PLATINUM_V2 D6)
    pub cache_write: i64,
    /// 缓存写入中按 1 小时 TTL 计费的子集(Anthropic;其余协议 = 0)
    pub cache_write_1h: i64,
}

impl TokenMetering {
    /// 零计量(上游无 usage / 未达上游的错误行)。
    pub fn zero() -> Self {
        Self::default()
    }

    /// 口径钳制:各计数非负下钳 0(异常上游负值防护)。
    /// **不将 cached 钳到 prompt** —— cached > prompt 的异常上游,`cost_micros`
    /// 的 uncached 项以 saturating_sub 钳 0、cached 项按 cache_price 全量计费,
    /// 与 CALIBER_V1 D3 / PRISM_V1 D1 旧 `billing_cost` 语义逐字节一致。
    pub fn normalized(&self) -> Self {
        Self {
            prompt: self.prompt.max(0),
            completion: self.completion.max(0),
            cached: self.cached.max(0),
            cache_write: self.cache_write.max(0),
            cache_write_1h: self.cache_write_1h.max(0),
        }
    }
}

/// 唯一 cost 计算点:**整数 micro-USD 终值**(半进位远离零,与 money 轨一致)。
///
/// 前置约定:入参应经 [`TokenMetering::normalized`];本函数内再钳一次
/// (纯函数纵深防御,调用序错误不可产生负成本)。
///
/// **15D D02 双计价**:模式分派在本函数单点 ——
/// `per_request` → 应付恒 = `price_per_request_micros`(Token 仍由调用方落账,
/// 仅作观测);`per_token` → 下方三价公式(缺省,存量零漂移)。
///
/// **FERRUM_V1 D5(令④)**:权益倍率随订阅域退役,公式回到单轨:
///
/// ```text
/// cost = round_half_up( Σ(tokenᵢ × rateᵢ) / 1_000_000 )
/// per_request: cost = max(price_per_request_micros, 0)
/// ```
pub fn cost_micros(m: &TokenMetering, r: &BillingRates) -> i64 {
    // 按次模式:与 Token 计量无关;负价在写入口 400 封堵,此处防御性下钳
    if r.pricing_mode == PricingMode::PerRequest {
        return r.price_per_request_micros.max(0);
    }
    let m = m.normalized();
    // 率非负钳制(负价在写入口 400 封堵,此处防御性下钳)
    let input = r.input_per_mtok.max(0) as i128;
    let output = r.output_per_mtok.max(0) as i128;
    let cache = r.cache_per_mtok.max(0) as i128;
    // 0 = 回落输入价(存量行零漂移;cache-write 语义新增于 PLATINUM_V2 D6)
    let declared_write = r.cache_write_per_mtok.max(0) as i128;
    let write_rate = if declared_write > 0 {
        declared_write
    } else {
        input
    };
    // Anthropic 1h 缓存写入 = 5m 价 × 1.6(ADR-PT-06;整数 micros 内先取整)
    let write_1h_rate = div_round_half_up(write_rate * 16, 10) as i128;
    let write_1h = m.cache_write_1h.min(m.cache_write) as i128;
    let write_5m = (m.cache_write as i128 - write_1h).max(0);

    let uncached = (m.prompt - m.cached - m.cache_write).max(0) as i128;
    let raw = uncached * input
        + (m.completion as i128) * output
        + (m.cached as i128) * cache
        + write_5m * write_rate
        + write_1h * write_1h_rate;
    div_round_half_up(raw, TOKENS_PER_M)
}

/// 倍率分母(LAWRENCIUM_V1 D5):1_000_000 ppm = 1.0×。
/// 整数轨道,禁浮点进入金额;界面十进制只在 API 边界换算。
pub const MULTIPLIER_PPM_ONE: i64 = 1_000_000;

/// ppm 倍率 → 十进制比值(1.0 = 1×)。TG05/D3(M5)**唯一换算点**(出参展示面):
/// 禁调用点就地 `as f64 / MULTIPLIER_PPM_ONE` 展开 —— 两处手搓即两处漂移。
pub fn ppm_to_ratio(ppm: i64) -> f64 {
    ppm as f64 / MULTIPLIER_PPM_ONE as f64
}

/// 十进制比值 → ppm(半进位)。TG05/D3(M5)**唯一换算点**(入参编辑面):
/// 入参值域([0,1000] 有限)由调用方 400 校验,本函数只做确定性换算。
pub fn ratio_to_ppm(ratio: f64) -> i64 {
    (ratio * MULTIPLIER_PPM_ONE as f64).round() as i64
}

/// 基准金额 × 倍率(ppm),半进位远离零;负值防御性下钳 0。
pub fn apply_multiplier(base_micros: i64, multiplier_ppm: i64) -> i64 {
    let base = base_micros.max(0) as i128;
    let ppm = multiplier_ppm.max(0) as i128;
    div_round_half_up(base * ppm, MULTIPLIER_PPM_ONE as i128)
}

/// Scale each rate independently; rounding can differ from scaling a total cost.
pub fn scale_rates(rates: &BillingRates, multiplier_ppm: i64) -> BillingRates {
    BillingRates {
        input_per_mtok: apply_multiplier(rates.input_per_mtok, multiplier_ppm),
        output_per_mtok: apply_multiplier(rates.output_per_mtok, multiplier_ppm),
        cache_per_mtok: apply_multiplier(rates.cache_per_mtok, multiplier_ppm),
        cache_write_per_mtok: apply_multiplier(rates.cache_write_per_mtok, multiplier_ppm),
        pricing_mode: rates.pricing_mode,
        price_per_request_micros: apply_multiplier(rates.price_per_request_micros, multiplier_ppm),
    }
}

/// 半进位远离零整数除法(d > 0 前置契约);i128 商超 i64 域 → 饱和钳制。
pub fn div_round_half_up(n: i128, d: i128) -> i64 {
    debug_assert!(d > 0, "divisor must be positive");
    let q = (n + d / 2).div_euclid(d);
    i64::try_from(q).unwrap_or(i64::MAX)
}

#[test]
fn money_usd_to_micros_rounding_aligned() {
    // BOHRIUM_V1 D9(RT-D4):计价取整与 money 轨「半进位远离零」交叉验证
    // (billing 头注「边界换算 money::usd_to_micros 同轨」的实算锚)。
    assert_eq!(hermes_core_primitives::money::usd_to_micros(1.5), 1_500_000);
    assert_eq!(hermes_core_primitives::money::usd_to_micros(0.000_000_5), 1); // 半 micro 上进
}
#[cfg(test)]
mod tests {
    use super::*;

    fn rates(i: i64, o: i64, c: i64) -> BillingRates {
        BillingRates {
            input_per_mtok: i,
            output_per_mtok: o,
            cache_per_mtok: c,
            cache_write_per_mtok: 0,
            pricing_mode: PricingMode::PerToken,
            price_per_request_micros: 0,
        }
    }

    /// 15D D02:按次计价快照(单价 micro-USD / call)。
    fn per_request(price: i64) -> BillingRates {
        BillingRates {
            pricing_mode: PricingMode::PerRequest,
            price_per_request_micros: price,
            ..rates(0, 0, 0)
        }
    }

    // ---- golden 向量(整数逐微分对账;与旧 f64 公式等价性由 030 迁移转换断言护持) ----

    #[test]
    fn golden_mixed_tiers() {
        // 1000 uncached in @ $2.50/1M → 2.50 USD/1M = 2_500_000 micro/1M
        // cost = 1000/1e6*2.5 = 0.0025 USD = 2500 micro
        let m = TokenMetering {
            prompt: 1000,
            completion: 500,
            cached: 0,
            cache_write: 0,
            cache_write_1h: 0,
        };
        let r = rates(2_500_000, 5_000_000, 0);
        // in: 2500, out: 500*5/1000=2500 → 5000 micro-USD
        assert_eq!(cost_micros(&m, &r), 5000);
    }

    #[test]
    fn golden_cache_split() {
        // prompt 1200 ⊇ cached 200 → uncached 1000
        let m = TokenMetering {
            prompt: 1200,
            completion: 0,
            cached: 200,
            cache_write: 0,
            cache_write_1h: 0,
        };
        let r = rates(3_000_000, 0, 300_000);
        // 1000*3e6/1e6=3000 + 200*3e5/1e6=60 → 3060
        assert_eq!(cost_micros(&m, &r), 3060);
    }

    /// COBALT_V1 D12(V352):**单轨** —— 公式无倍率;同样的三价与 tokens,
    /// cost 唯一确定(旧形态「定价 × 倍率」的第二轨已物理退役)。
    #[test]
    fn golden_single_track_no_multiplier() {
        let m = TokenMetering {
            prompt: 1_000_000,
            completion: 1_000_000,
            cached: 0,
            cache_write: 0,
            cache_write_1h: 0,
        };
        // $1/1M in + $1/1M out = $2 → 2_000_000 micro(无任何缩放)
        let r = rates(1_000_000, 1_000_000, 0);
        assert_eq!(cost_micros(&m, &r), 2_000_000);
    }

    #[test]
    fn golden_rounding_half_up() {
        // raw = 500_000 tokens × 1 micro/1M = 0.5µ → half-up = 1
        let m = TokenMetering {
            prompt: 500_000,
            completion: 0,
            cached: 0,
            cache_write: 0,
            cache_write_1h: 0,
        };
        let r = rates(1, 0, 0);
        assert_eq!(cost_micros(&m, &r), 1);
        let m2 = TokenMetering {
            prompt: 499_999,
            completion: 0,
            cached: 0,
            cache_write: 0,
            cache_write_1h: 0,
        };
        assert_eq!(cost_micros(&m2, &r), 0);
    }

    #[test]
    fn cached_free_when_cache_price_zero() {
        let m = TokenMetering {
            prompt: 1000,
            completion: 0,
            cached: 1000,
            cache_write: 0,
            cache_write_1h: 0,
        };
        let r = rates(5_000_000, 0, 0);
        assert_eq!(cost_micros(&m, &r), 0);
    }

    #[test]
    fn cached_gt_prompt_clamped() {
        // 异常上游:cached > prompt → uncached 钳 0,cached 项按全量 cached 计
        // 价(与 CALIBER/PRISM 旧 billing_cost 语义一致;不做 cached≤prompt 钳制,
        // 避免对可计费用量少计费 —— 宁可多计不丢账)
        let m = TokenMetering {
            prompt: 100,
            completion: 0,
            cached: 900,
            cache_write: 0,
            cache_write_1h: 0,
        };
        let r = rates(10_000_000, 0, 20_000);
        // uncached=0, cached=900 → 900*20000/1e6 = 18 micro
        assert_eq!(cost_micros(&m, &r), 18);
    }

    #[test]
    fn zero_rates_or_zero_tokens_mean_free() {
        let m = TokenMetering {
            prompt: 123,
            completion: 456,
            cached: 78,
            cache_write: 0,
            cache_write_1h: 0,
        };
        assert_eq!(cost_micros(&m, &BillingRates::FREE), 0);
        assert_eq!(
            cost_micros(&TokenMetering::zero(), &rates(9e9 as i64, 0, 0)),
            0
        );
    }

    #[test]
    fn negative_rates_clamp_to_zero_cost() {
        let m = TokenMetering {
            prompt: 1000,
            completion: 1000,
            cached: 0,
            cache_write: 0,
            cache_write_1h: 0,
        };
        assert_eq!(cost_micros(&m, &rates(-5_000_000, -1, 0)), 0);
        assert_eq!(cost_micros(&m, &rates(-1, -1, -1)), 0);
    }

    #[test]
    fn monotonic_in_each_usage_dimension() {
        // property:逐维只增(其余维不变或同向补偿)→ cost 非降
        let r = rates(2_500_000, 7_500_000, 1_000_000);
        let base = TokenMetering {
            prompt: 1000,
            completion: 1000,
            cached: 500,
            cache_write: 0,
            cache_write_1h: 0,
        };
        let b = cost_micros(&base, &r);
        // prompt 增(cached 不变 → uncached 增)
        assert!(
            cost_micros(
                &TokenMetering {
                    prompt: 1500,
                    ..base
                },
                &r
            ) >= b
        );
        // completion 增
        assert!(
            cost_micros(
                &TokenMetering {
                    completion: 1500,
                    ..base
                },
                &r
            ) >= b
        );
        // cached 增(prompt 同向补偿,uncached 持平)
        assert!(
            cost_micros(
                &TokenMetering {
                    prompt: 1500,
                    completion: 1000,
                    cached: 1000,
                    cache_write: 0,
                    cache_write_1h: 0,
                },
                &r
            ) >= b
        );
    }

    #[test]
    fn linearity_within_one_micro() {
        // property:2×tokens 的 cost ∈ {2×cost, 2×cost±1}(取整界)
        let r = rates(3_759_013, 8_221_977, 1_503_605);
        for k in [
            TokenMetering {
                prompt: 1,
                completion: 0,
                cached: 0,
                cache_write: 0,
                cache_write_1h: 0,
            },
            TokenMetering {
                prompt: 912_345,
                completion: 654_321,
                cached: 111_111,
                cache_write: 0,
                cache_write_1h: 0,
            },
        ] {
            let one = cost_micros(&k, &r);
            let double = cost_micros(
                &TokenMetering {
                    prompt: k.prompt * 2,
                    completion: k.completion * 2,
                    cached: k.cached * 2,
                    cache_write: 0,
                    cache_write_1h: 0,
                },
                &r,
            );
            assert!((double - 2 * one).abs() <= 1, "{k:?}");
        }
    }

    #[test]
    fn overflow_extremes_saturate_and_never_wrap() {
        // 病态极值:i128 域内精确或饱和,绝不为负、绝不回绕
        let m = TokenMetering {
            prompt: i64::MAX / 4,
            completion: i64::MAX / 4,
            cached: 0,
            cache_write: 0,
            cache_write_1h: 0,
        };
        let r = rates(1_000_000_000_000, 1_000_000_000_000, 0);
        assert_eq!(cost_micros(&m, &r), i64::MAX);
    }

    // COBALT_V1 D12(V352)「单轨」与 FERRUM_V1 D5「单档」同向:定价即原价,
    // 无第二价格轨、无权益折扣(倍率族随订阅域物理退役)。

    #[test]
    fn div_half_up_matches_money_round() {
        // 与 money::usd_to_micros 半进位远离零语义对齐(正域)
        assert_eq!(div_round_half_up(1, 2), 1); // 0.5 → 1
        assert_eq!(div_round_half_up(3, 2), 2); // 1.5 → 2
        assert_eq!(div_round_half_up(2, 2), 1);
        assert_eq!(div_round_half_up(0, 7), 0);
    }

    // ─── 15D D02:按量/按次双计价(模式分派单点 = cost_micros)──────────────

    /// 按次价恒定:空计量 / 满计量同价(Token 仅观测,不参与计价)。
    #[test]
    fn golden_per_request_fixed_price_ignores_tokens() {
        let r = per_request(2_500);
        let zero = TokenMetering::zero();
        let big = TokenMetering {
            prompt: 1_000_000,
            completion: 500_000,
            cached: 100_000,
            cache_write: 0,
            cache_write_1h: 0,
        };
        assert_eq!(cost_micros(&zero, &r), 2_500, "零计量按次费照收");
        assert_eq!(cost_micros(&big, &r), 2_500, "满计量不改按次价");
    }

    /// 按次单价 0 = 免费按次(与免费档全零语义同律)。
    #[test]
    fn golden_per_request_zero_price_is_free() {
        let big = TokenMetering {
            prompt: 1_000_000,
            completion: 1_000_000,
            cached: 0,
            cache_write: 0,
            cache_write_1h: 0,
        };
        assert_eq!(cost_micros(&big, &per_request(0)), 0);
    }

    fn write_rates(input: i64, write: i64) -> BillingRates {
        BillingRates {
            input_per_mtok: input,
            output_per_mtok: 0,
            cache_per_mtok: 0,
            cache_write_per_mtok: write,
            pricing_mode: PricingMode::PerToken,
            price_per_request_micros: 0,
        }
    }

    #[test]
    fn cache_write_5m_bills_at_declared_rate() {
        let m = TokenMetering {
            prompt: 1_000_000,
            completion: 0,
            cached: 0,
            cache_write: 1_000_000,
            cache_write_1h: 0,
        };
        assert_eq!(
            cost_micros(&m, &write_rates(1_000_000, 2_000_000)),
            2_000_000
        );
    }

    #[test]
    fn cache_write_1h_bills_at_1_6x_and_not_double_counted() {
        let m = TokenMetering {
            prompt: 1_000_000,
            completion: 0,
            cached: 0,
            cache_write: 1_000_000,
            cache_write_1h: 1_000_000,
        };
        assert_eq!(
            cost_micros(&m, &write_rates(1_000_000, 1_000_000)),
            1_600_000,
            "1h = 5m 价 × 1.6"
        );
    }

    #[test]
    fn cache_write_zero_rate_falls_back_to_input_price() {
        let m = TokenMetering {
            prompt: 1_000_000,
            completion: 0,
            cached: 0,
            cache_write: 1_000_000,
            cache_write_1h: 0,
        };
        assert_eq!(
            cost_micros(&m, &write_rates(3_000_000, 0)),
            3_000_000,
            "存量行 cache_write_price=0 ⇒ 回落输入价(零漂移)"
        );
    }

    #[test]
    fn cache_write_is_not_double_billed_as_fresh_input() {
        let m = TokenMetering {
            prompt: 1_000_000,
            completion: 0,
            cached: 0,
            cache_write: 1_000_000,
            cache_write_1h: 0,
        };
        // uncached = 1M - 0 - 1M = 0;只收 cache-write 项
        assert_eq!(
            cost_micros(&m, &write_rates(9_000_000, 2_000_000)),
            2_000_000
        );
    }

    #[test]
    fn multiplier_identity_rounding_and_bounds() {
        assert_eq!(apply_multiplier(1_000_000, MULTIPLIER_PPM_ONE), 1_000_000);
        assert_eq!(apply_multiplier(1_000_000, 1_500_000), 1_500_000);
        assert_eq!(apply_multiplier(1_000_000, 900_000), 900_000);
        // 半进位:x0.5 → 1;x0.499999 → 0
        assert_eq!(apply_multiplier(1, 500_000), 1);
        assert_eq!(apply_multiplier(1, 499_999), 0);
        // 负值防御性下钳
        assert_eq!(apply_multiplier(-5, 2_000_000), 0);
        assert_eq!(apply_multiplier(1_000_000, 0), 0);
    }
}
