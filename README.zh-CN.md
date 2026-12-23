# Hermes Core

可复用的 AI / Token 网关 Rust 基础设施：路由算法、驱动契约、协议转换、模型元数据解析、
整数计价算术与通用统计。集成发生在编译期；本库不运行网关服务，也不要求特定应用的
数据库、身份系统或商业策略。

工作区包含 **14 个 crate** —— 13 个能力 crate 与 `hermes-core-kit` 门面。
[领域清册](docs/DOMAIN_INVENTORY.md) 列出每个公共模块的能力；
[架构](docs/ARCHITECTURE.md) 定义所有权与验收标准；
[集成](docs/INTEGRATION.md) 描述支持的导入路径与兼容边界。

## 包

| 包 | 职责 |
|---|---|
| `hermes-core-primitives` | 时间、金额换算、密码学、网络身份、限流、VLESS 代理链接解析/编解码与代理辅助 |
| `hermes-core-ai-lexicon` | 共享 AI 术语与模型家族词表 |
| `hermes-core-data` | 面向调用方 SQL 的方言中立查询原语（过滤、绑定、分页）；epoch 与结果标量类型 |
| `hermes-core-pricing` | Token 计量、整数成本、取整与通用倍率换算 |
| `hermes-core-routing` | 候选排序、尝试计划、容量、健康、重试与重匹配决策 |
| `hermes-core-usage` | 仅依赖标准库的 token / 结果 / 时长汇总 |
| `hermes-core-modelcatalog` | 类型化的外部模型事实与来源解析器 |
| `hermes-core-drivers` | 驱动与授权契约、规范 wire 类型、传输策略与 SSE 解析 |
| `hermes-core-protocol-openai-completions` | OpenAI Chat Completions 适配器 |
| `hermes-core-protocol-openai-responses` | OpenAI Responses 适配器与入口转换 |
| `hermes-core-protocol-anthropic-messages` | Anthropic Messages 适配器与入口转换 |
| `hermes-core-protocol-gemini` | Gemini 公开 `generateContent` 转换 |
| `hermes-core-driver-support` | 可复用厂商脚手架、上游授权与上游余额查询 |
| `hermes-core-kit` | 能力 crate 的再导出门面；不含额外编排 |

## 编译期集成

本地检出时在消费方清单中声明门面：

```toml
[dependencies]
hermes-core-kit = { path = "../hermes-core/rust/kit" }
```

使用 `hermes_core_kit::{routing, usage}`，或直接依赖单个能力 crate。门面的
[源码示例](rust/kit/src/lib.rs) 演示候选排序与统计，并由 Cargo doctest 校验。

path 依赖要求指定位置存在源码检出，不隐含 registry 发布。候选数据、HTTP 客户端、
内存凭据、持久化、授权与应用策略由消费方提供；应用请求生命周期记录、结算记录、
特定 schema 的 SQL 与目录数据库行属于该应用。

## 开发与验证

`rust-toolchain.toml` 固定 Rust **1.96.0**。Node.js 仅用于边界工具。无需相邻应用
检出或前端构建。

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -j 2 -- -D warnings
cargo test --workspace -j 2
node tools/boundary/check.mjs .
node --test tools/boundary/check.test.mjs
```

## 文档

- [架构](docs/ARCHITECTURE.md)
- [领域清册](docs/DOMAIN_INVENTORY.md)
- [集成](docs/INTEGRATION.md)

## 许可

**AGPL-3.0-only**。见 [LICENSE](LICENSE)。网络用户可在项目仓库获取对应源码；此变更前发布的版本仍按 MIT OR Apache-2.0 提供。
