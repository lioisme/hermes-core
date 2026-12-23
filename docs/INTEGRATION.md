# Integrating Hermes Core

Hermes Core is linked into a consuming Rust executable at compile time. It supplies libraries rather than a service, runtime plugin loader or application framework. Any AI/token gateway can select the capabilities it needs; no particular application checkout, database or frontend is a prerequisite.

## Select a dependency surface

For a local source checkout:

```toml
[dependencies]
hermes-core-kit = { path = "../hermes-core/rust/kit" }
```

Alternatively, depend directly on capability crates, for example:

```toml
[dependencies]
hermes-core-routing = { path = "../hermes-core/rust/core/routing" }
hermes-core-usage = { path = "../hermes-core/rust/core/usage" }
```

Paths are relative to the consuming manifest. Workspace consumers may put these declarations in their own `[workspace.dependencies]` and inherit them from members. A path dependency requires that checkout to exist. For reproducibility, the consumer records the selected source revision and its lockfile; a remote Git dependency is appropriate only when that repository/revision is actually available. This document does not claim registry publication.

The kit reexports all thirteen capability crates and therefore brings their dependency graph into the consumer. Prefer direct crates when a smaller graph matters. Core owns its own dependency versions; consumers do not impose a synchronized release or dependency-version schedule.

## Kit module names

| Import | Reexported package |
|---|---|
| `primitives` | `hermes-core-primitives` |
| `ai_lexicon` | `hermes-core-ai-lexicon` |
| `data` | `hermes-core-data` |
| `pricing` | `hermes-core-pricing` |
| `routing` | `hermes-core-routing` |
| `usage` | `hermes-core-usage` |
| `modelcatalog` | `hermes-core-modelcatalog` |
| `drivers` | `hermes-core-drivers` |
| `chat_completions` | `hermes-core-protocol-openai-completions` |
| `responses` | `hermes-core-protocol-openai-responses` |
| `anthropic` | `hermes-core-protocol-anthropic-messages` |
| `gemini` | `hermes-core-protocol-gemini` |
| `driver_support` | `hermes-core-driver-support` |

The executable Rust example in [rust/kit/src/lib.rs](../rust/kit/src/lib.rs) constructs a route candidate, orders it and records generic usage. Cargo doctests check that example when tests run. Its presence is not a claim that this revision's doctests have passed.

## Application assembly

1. Resolve application permissions and model visibility, then supply eligible `RouteLeg`, endpoint and credential-slot values to routing policies. Apply capacity and health checks using configuration values loaded by the application.
2. Construct HTTP clients with the required TLS, proxy, timeout and user-agent policy. Create protocol/vendor drivers using the core contracts. Pass in-memory `ChannelCredential`, `PhysicalModel`, `UnifiedRequest` and `OutboundPolicy` values to driver operations.
3. Use supported native protocol paths when available. For cross-protocol calls, use the relevant ingress decoder/body builder/response translator and its validation. Preserve streaming completion and usage-slot handling defined by those APIs.
4. Map technical results to the application's HTTP response, observability and durable record. Apply financial policy, settlement and database writes in the application.
5. Parse external metadata into `CatalogRecord`. The application chooses source fetch cadence, merge precedence, manual overrides, storage types and transaction behavior.

Driver implementations can be linked with the existing inventory registrations. The executable must actually link the implementation crates and assemble its registry; core does not discover arbitrary dynamic libraries. Use the same `hermes-core-drivers` source for the executable and every vendor implementation. Mixing path and Git copies of the contracts can create distinct Rust types even when package names match.

## Contracts that belong to the application

An application provides its own request lifecycle, usage sink, billing gate and persistence adapter if it needs them. Those contracts are not kit exports. In particular, `UsageSpec`, `CallLog`, FK-repair masks, application error vocabularies, financial `PriceBook`/`CallQuote`, catalog SQL rows and persistent merge policy are not neutral integration requirements.

`hermes-core-data` is an optional dialect-neutral query-primitive package: filters, binds, paging types and scalar codecs. Callers supply their own SQL executor, SQL, trusted identifiers and row types; values are bound separately. Callers own access checks, transactions, schema/migrations and consistency requirements. A gateway can use routing, protocol, catalog, statistics and pricing crates without adopting this data helper.

## Compatibility limits

| Surface | Consumer obligation / limit |
|---|---|
| Candidate identifiers | Opaque technical identifiers; no database-existence or permission check is performed by core |
| Process state | Rotation, health, capacity, rate limits and proxy caches are local to a process; distributed coordination is application-owned |
| Protocols | Supported features are declared by driver capabilities and validated by adapters; unsupported operations must remain explicit errors |
| Streaming | Observe translator finalization, usage-slot and cancellation behavior; core does not persist or settle a request |
| Statistics | `UsageSummary` includes failed-operation tokens, averages available durations only and saturates totals; it is not an application billing report |
| Pricing | Rates use the documented integer units; validate input ranges and apply commercial policy outside core |
| Model metadata | Parsers produce typed facts, not availability guarantees, application offers or database rows |
| Cryptography | Pass exact caller-owned associated data; changing those bytes invalidates existing ciphertext |
| Public API | Source relocation and the removal of application-specific exports require consumer import changes; no compatibility shim to an application schema is promised |

Optional upstream model listing, validation, token counting and balance queries depend on the driver implementation. A parser or capability declaration is not evidence of successful network access.

## Verification before adoption

From a core-only checkout using Rust 1.96.0:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -j 2 -- -D warnings
cargo test --workspace -j 2
node tools/boundary/check.mjs .
node --test tools/boundary/check.test.mjs
```

`check.mjs` includes both metadata validation and source-neutrality scanning; its six control tests include injected schema SQL, settlement fields and host identity. Also verify an actual consumer build and affected tests. Core CI must not obtain a sibling application to make checks pass. Consumer CI owns fetching its pinned sources and any frontend/database prerequisites belonging to that consumer.

Current status is **verified on 2026-12-24** for this tree: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -j 2 -- -D warnings`, `cargo test --workspace -j 2` and both boundary gates passed. The run recorded 472 passed, 0 failed and 2 ignored (the release-only protocol load test and the data doctest). Record commands, source revisions and environment with results. Performance and live-provider claims require their own measured evidence; [ARCHITECTURE.md](ARCHITECTURE.md) defines the acceptance checklist.
