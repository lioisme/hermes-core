//! # hermes-core-ai-lexicon —— AI 词汇 crate(UNHEXQUADIUM_V1 TH-WP-06)
//!
//! 自 [`hermes_core_primitives`] 物理迁出的四个 AI 语义模块,单一住址:
//!
//! * [`client`] —— AI 网关客户端身份目录(UA 归一闭集键)
//! * [`modelidentity`] —— LLM 模型家族/身份解析
//! * [`modelvendor`] —— LLM 厂商词表与识别规则
//! * [`message_template`] —— OpenAI wire 错误信封形态
//!
//! ## 为什么要物理分离(而不是 kit 门面过滤)
//!
//! `platform-kit` 的「不 re-export」只是呈现层遮蔽:任何直接依赖 primitives 的
//! 复用方依然被迫携带 AI 语义编译。本 crate 让「纯原语」(primitives 8 模块)与
//! 「AI 词汇」各自独立成 crate,非 AI 业务的项目可只依赖 primitives 而完全不
//! 引入本 crate。判定纪律与迁移取证见内部设计记录。
//!
//! ## 归属判定修正(施工时四问留痕)
//!
//! 原 `message_template` 模块的 [`crate::message_template::openai_error_envelope`]
//! 迁入本 crate(OpenAI wire 语义);`render_message_template` 是零 AI 语义的通用
//! `{name}` 占位渲染(account 邮件模板正当复用),**留** primitives。

pub mod client;
pub mod message_template;
pub mod modelidentity;
pub mod modelvendor;
