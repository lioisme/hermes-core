//! OpenAI 兼容系余额查询公共辅助(THORIUM_V1 D9;第八十九次业主令⑪)。
//!
//! 「官方或社区主流相同格式」= **OpenAI-compatible community billing endpoints**
//! (OpenAI 官方 billing 面已退役,社区兼容格式即主流):
//!   * `GET {base}/dashboard/billing/subscription` →
//!     `{ "hard_limit_usd": 96.0, "system_hard_limit_usd": … }`
//!   * `GET {base}/dashboard/billing/credit_grants` →
//!     `{ "data": [ { "total_available": 95.5, "total_used": 0.5, … } ] }`
//!
//! 归一 = [`DriverBalance`]:
//!   * `credit_grants` 首条 `total_available` 优先(社区主流口径 = 授予−已用);
//!   * 缺 credit_grants 时回退 `hard_limit_usd − subscription.usage`(若 usage 可得);
//!   * 两端点全缺 = 诚实 [`DriverError::Unsupported`](V192:禁伪装支持/禁造 0 值)。
//!
//! 币种恒 `usd`(该生态报价轴)。

use hermes_core_drivers::{DriverBalance, DriverError, OutboundPolicy};

use std::time::Duration;

fn transport(message: &str) -> DriverError {
    DriverError::Upstream {
        status: 0,
        message: message.to_string(),
        error_type: "gateway_transport_error".into(),
        param: None,
        code: None,
        raw_error: None,
        request_id: None,
        retry_after: None,
    }
}

async fn get_json(
    client: &reqwest::Client,
    url: &str,
    key: &str,
    timeout: Duration,
) -> Result<(u16, serde_json::Value), DriverError> {
    let resp = client
        .get(url)
        .timeout(timeout)
        .bearer_auth(key)
        .send()
        .await
        .map_err(|e| transport(&e.to_string()))?;
    let status = resp.status().as_u16();
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|_| transport(&format!("{url} response is not valid JSON")))?;
    Ok((status, body))
}

/// 数值字段宽容读取(int/float/string 均收;社区实现三形并存)。
fn as_f64(v: &serde_json::Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())
}

/// 社区主流双端点余额查询(OpenAI 兼容系厂商 opt-in 复用)。
pub async fn query_openai_billing_balance(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    policy: &OutboundPolicy,
) -> Result<DriverBalance, DriverError> {
    if api_key.is_empty() {
        return Err(DriverError::Unsupported(
            "balance query requires an API key".into(),
        ));
    }
    let base = base_url.trim_end_matches('/');
    let timeout = policy.list;

    // 端点 2:credit_grants(社区主流口径,优先)
    let grants = get_json(
        client,
        &format!("{base}/dashboard/billing/credit_grants"),
        api_key,
        timeout,
    )
    .await;
    if let Ok((status, body)) = &grants {
        if (200..300).contains(status) {
            let available = body.pointer("/data/0/total_available").and_then(as_f64);
            let used = body.pointer("/data/0/total_used").and_then(as_f64);
            // UNTRIOCTIUM T3:总额度 = total_granted(在位才报;诚实纪律宁缺毋造)
            let total = body.pointer("/data/0/total_granted").and_then(as_f64);
            if let Some(avail) = available {
                // TG05/D3(M2):余额面纯整数算术 + decimal string 单点格式化,
                // 禁 `{:.2}` 浮点展示漂移;上游计费面板恒非负,负值属上游异常
                // 钳 0 展示(与下方 balance 的 max(0) 同律)
                let to_str = |v: f64| {
                    hermes_core_primitives::money::micros_to_decimal_string(
                        hermes_core_primitives::money::usd_to_micros(v.max(0.0)),
                    )
                };
                return Ok(DriverBalance {
                    currency: "usd".into(),
                    balance: to_str(avail),
                    total_used: used.map(to_str),
                    total: total.map(to_str),
                });
            }
        }
    }

    // 端点 1:subscription(hard_limit − usage 回退;usage 可得才算)
    let sub = get_json(
        client,
        &format!("{base}/dashboard/billing/subscription"),
        api_key,
        timeout,
    )
    .await;
    if let Ok((status, body)) = &sub {
        if (200..300).contains(status) {
            let hard = body.pointer("/hard_limit_usd").and_then(as_f64);
            let used = body.pointer("/total_usage").and_then(as_f64);
            if let Some(hard) = hard {
                let used = used.unwrap_or(0.0);
                // TG05/D3(M2):hard−used 差额纯整数算术(f64 相减漂移面清零);
                // 上游计费面板恒非负,负值属上游异常钳 0 展示
                let hard_m = hermes_core_primitives::money::usd_to_micros(hard.max(0.0));
                let used_m = hermes_core_primitives::money::usd_to_micros(used.max(0.0));
                return Ok(DriverBalance {
                    currency: "usd".into(),
                    balance: hermes_core_primitives::money::micros_to_decimal_string(
                        hard_m - used_m,
                    ),
                    total_used: Some(hermes_core_primitives::money::micros_to_decimal_string(
                        used_m,
                    )),
                    // UNTRIOCTIUM T3:hard_limit 即总额度(进度条分母)
                    total: Some(hermes_core_primitives::money::micros_to_decimal_string(
                        hard_m,
                    )),
                });
            }
        }
    }

    // 两腿皆不可用 = 诚实 Unsupported(归一错误;禁造 0 值)
    Err(DriverError::Unsupported(
        "upstream does not expose a community-standard billing endpoint".into(),
    ))
}
