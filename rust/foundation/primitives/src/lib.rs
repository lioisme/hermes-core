//! Hermes Core 平台原语单源(PLATINUM_V1 D3 终态):时间/金额/加密/网络/
//! 限流/消息模板与计价数学(计价自 D4 起迁 commerce)。OpenAI 线格式与
//! 统一请求/响应等**业务域协议契约**已迁 `hermes-core-drivers::wire`
//! —— 本 crate 零业务词,可被任意项目独立复用。
//!
//! (UNHEXQUADIUM_V1 TH-WP-06:A1 终局落地 —— AI 语义四模块已物理迁出
//! `hermes-core-ai-lexicon`(client/modelidentity/modelvendor + message_template
//! 的 openai_error_envelope);本 crate 八模块均为零 AI 语义纯原语。)

pub mod auth_epoch;
pub mod crockford;
pub mod crypto;
pub mod message_template;
pub mod money;
pub mod net;
pub mod rate_governor;
pub mod ratelimit;
pub use rate_governor::RateGovernor;
pub mod time;
pub mod vless;
