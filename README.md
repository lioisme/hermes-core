# Hermes Core

Reusable Rust infrastructure for AI and token gateways: routing algorithms, driver
contracts, protocol conversion, model metadata parsers, integer pricing arithmetic
and generic statistics. Integration happens at compile time; this library does not
run a gateway service or require a particular application's database, identity
system or commercial policy.

The workspace contains **14 crates** — 13 capability crates and the
`hermes-core-kit` facade. [Domain inventory](docs/DOMAIN_INVENTORY.md) lists every
public module's capabilities. [Architecture](docs/ARCHITECTURE.md) defines ownership
and acceptance criteria; [Integration](docs/INTEGRATION.md) describes the supported
import paths and compatibility limits.

## Packages

| Package | Responsibility |
|---|---|
| `hermes-core-primitives` | Time, money conversion, cryptography, network identity, rate limiting, VLESS proxy-link parsing/codecs and proxy helpers |
| `hermes-core-ai-lexicon` | Shared AI terminology and model-family vocabularies |
| `hermes-core-data` | Dialect-neutral query primitives (filters, binds, paging) for caller-supplied SQL; epoch and outcome scalar types |
| `hermes-core-pricing` | Token metering, integer costs, rounding and generic rate scaling |
| `hermes-core-routing` | Candidate ordering, attempt planning, capacity, health, retry and rematch decisions |
| `hermes-core-usage` | Standard-library-only token, outcome and duration summaries |
| `hermes-core-modelcatalog` | Typed external model facts and source parsers |
| `hermes-core-drivers` | Driver and authorization contracts, canonical wire types, transport policy and SSE parsing |
| `hermes-core-protocol-openai-completions` | OpenAI Chat Completions adapter |
| `hermes-core-protocol-openai-responses` | OpenAI Responses adapter and ingress conversion |
| `hermes-core-protocol-anthropic-messages` | Anthropic Messages adapter and ingress conversion |
| `hermes-core-protocol-gemini` | Gemini public `generateContent` conversion |
| `hermes-core-driver-support` | Reusable vendor scaffolding, upstream authorization and upstream balance queries |
| `hermes-core-kit` | Re-export facade over the capability crates; no additional orchestration |

## Compile-time integration

Declare the facade in the consuming project's manifest for a local checkout:

```toml
[dependencies]
hermes-core-kit = { path = "../hermes-core/rust/kit" }
```

Use `hermes_core_kit::{routing, usage}` or depend directly on individual capability
crates. The facade's [source example](rust/kit/src/lib.rs) demonstrates candidate
ordering and statistics and is checked by Cargo doctests.

Path dependencies require a source checkout at the specified location; they do not
imply a registry release. The consuming application supplies candidate data,
configured HTTP clients, in-memory credentials, persistence, authorization and
application policy. Application request lifecycle records, settlement records,
schema-specific SQL and catalog database rows belong to that application.

## Development and verification

Rust **1.96.0** is pinned by `rust-toolchain.toml`. Node.js is only needed for the
boundary tooling. No sibling application checkout or frontend build is required.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -j 2 -- -D warnings
cargo test --workspace -j 2
node tools/boundary/check.mjs .
node --test tools/boundary/check.test.mjs
```

## Documentation

- [Architecture](docs/ARCHITECTURE.md)
- [Domain inventory](docs/DOMAIN_INVENTORY.md)
- [Integration](docs/INTEGRATION.md)

## License

Licensed under **AGPL-3.0-only**. See [LICENSE](LICENSE). Network users can obtain the corresponding source at the project repository. Versions published before this change remain available under MIT OR Apache-2.0.
