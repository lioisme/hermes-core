# Hermes Core architecture

Hermes Core is a compile-time library for AI and token gateway infrastructure. It owns reusable algorithms and protocol contracts; a consuming application owns its service, persistent schema and business decisions. Current separation status is **verified on 2026-12-24** for this tree. This document specifies the boundary and acceptance criteria and records the local verification evidence.

## Package structure

The workspace has 14 packages: foundation (`primitives`, `ai-lexicon`, `data`, `pricing`), routing/statistics/catalog (`routing`, `usage`, `modelcatalog`), driver contracts (`drivers`), four protocol adapters, `driver-support` and `kit`. The kit reexports the other thirteen crates without implementing orchestration. [DOMAIN_INVENTORY.md](DOMAIN_INVENTORY.md) maps every public module to its capability; `Cargo.toml` is the package membership source.

Allowed internal dependencies are declared in `tools/boundary/edges.toml`. `tools/boundary/check.mjs` obtains Cargo metadata, validates normal and development dependencies in both directions, rejects application dependencies and external local paths, and verifies local build guards. It also scans crate `.rs` source, including comments, for concrete host identities, application-schema SQL and settlement fields. Build-time guards supplement metadata validation. The graph and source checks address distinct failure modes; their finite patterns still require source review of new SQL, record fields and callbacks.

## Responsibility matrix

| Concern | Core owns | Consuming application owns |
|---|---|---|
| Candidate selection | Ordering, weighting, rotation and policy interfaces over supplied candidates | Candidate discovery, visibility, ownership, permissions and authoritative configuration |
| Capacity and health | Process-local limits, queue/permit mechanics, cooldowns, retry windows and counters | Configuration loading, persistent block storage, multi-process coordination and operator APIs |
| Attempts | Ordering credential/endpoint slots and technical rematch decisions | Request orchestration, endpoint admission, durable attempts and lifecycle records |
| Driver invocation | `Driver`, typed inputs/results, capability declarations, error classes and transport policy | Driver selection/registration in the executable, configured clients and request authorization |
| Credential handling | In-memory transport material, signing, authorization protocol contracts | Storage, encryption-domain selection, ownership, disclosure controls and rotation scheduling |
| Protocol conversion | Canonical wire types, explicit compatibility checks and streaming translation | HTTP routes, service error mapping, request/body limits and user-facing access rules |
| Usage | Token/outcome/duration aggregation with saturation and explicit missing timing | Durable logs, query specifications, analytics permissions, error vocabulary and reporting schema |
| Pricing | Integer token/call arithmetic, rounding and generic scaling | Price books, sale/purchase policy, payer/payee selection, balances and settlement |
| Model metadata | Typed normalized facts, identity helpers and parsers | Fetch scheduling, embedded snapshots, storage rows, source precedence, overrides and persistence |
| Data access | Dialect-neutral filters, binds, pagination types and scalar codecs for caller-supplied SQL | SQL execution drivers, table/column names, relationships, migrations, indexes and transactions that encode business operations |
| Presentation/operations | No gateway service or UI | HTTP server, UI, configuration, metrics exposure, deployment, backup and recovery |

There is no core `UsageSpec`, `CallLog`, attribution/FK-repair port, `PriceBook`, `CallQuote`, application `UsageSink`, lifecycle `InflightState` or application billing gate. Upstream balance queries in driver support describe the external provider protocol; they are separate from application balances and settlement.

## Generic SQL is not an application schema

`hermes-core-data` supplies dialect-neutral query primitives (`Filter`, `Bind`, `PageWindow`, `PageQuery`, `Page<T>`); each consuming application supplies its own SQL executor for caller-provided queries and row types. `TimeStamp` and `Outcome` supply scalar codecs. The crate carries no SQLite runtime or backend coupling.

A query that knows an application's users, model relations, credential ownership or financial columns belongs to that application, whether core would execute it or only construct its text. A SQL row derive on an application entity is also a storage projection. Naming an operation a port does not move its domain ownership.

The caller must keep SQL syntax and identifiers trusted, bind untrusted values, validate query limits and select transaction isolation. The helper does not authorize access or guarantee a consistent count/page snapshot without an appropriate caller-owned transaction. `Filter::cond_in` leaves the filter unchanged for an empty list; callers requiring an empty result must short-circuit it.

## State and compatibility limits

- Routing, rate limiting, capacity, proxy clients and health state are process-local. They do not establish distributed fairness, durable reservations or cross-process quotas.
- Candidate and credential identifiers are supplied values. Core does not verify their database existence or ownership.
- `usage` counts every recorded operation, including failed-operation tokens. It averages only available durations, returns zero success rate for no samples, and saturates totals. It does not reproduce an application's protected-error exclusions, rollups or billing reports.
- Pricing uses micro-USD integer units and the source-defined token/cache semantics. Applications validate prices and decide when an invocation is chargeable. Generic helpers do not enforce commercial sale/purchase relationships.
- Protocol support is the explicit implemented subset. Unsupported content, token counting, model listing or other optional operations may return `Unsupported` or validation errors. Four adapters do not promise a lossless conversion of every vendor extension.
- Catalog parsing accepts the supported source shapes; it does not guarantee that an upstream service is reachable or that a parsed model is offered by the consuming application.
- Cryptographic primitives accept caller-supplied associated data. Existing ciphertext depends on those exact bytes; core never selects or migrates application encryption domains.

## Independent integration and versioning

Builds use the pinned Rust 1.96.0 toolchain and this repository's dependency versions. Core has no prerequisite application checkout, frontend distribution, database or production configuration. Consumers choose capability crates or the kit and pin a compatible source revision in their own integration. One integration must resolve a single driver-contract source to avoid incompatible Rust trait identities. See [INTEGRATION.md](INTEGRATION.md).

The current path-based layout is a source integration. Registry publication and standalone source-package installation require their own verification; the presence of package versions is not evidence of publication. Public API changes require caller review and compatibility notes, particularly during the initial 0.1 series.

## Measurable acceptance criteria

| Acceptance area | Required evidence |
|---|---|
| Independent build | A core-only checkout on Rust 1.96.0 passes fmt, clippy with warnings denied, workspace tests and doctests; no sibling checkout is accessible |
| Dependency boundary | Cargo metadata equals declared normal/dev edges; host/path escapes fail; all six combined-gate control cases run successfully |
| Schema neutrality | The source scan in `check.mjs` rejects application SQL/settlement/host identities and scanner errors; injected failures are tested and source review covers SQL strings/exported types beyond the finite pattern set |
| Preservation | Moved public symbols, fixtures and tests are accounted for; no source loss is hidden by untracked files or update-only staging |
| Protocol correctness | Existing adapter/contract fixtures pass, with unsupported capabilities documented; live compatibility claims identify the upstream/model and dated evidence |
| Consumer compatibility | A minimal kit consumer and the kit doctest compile; an application integration uses one contract source and its affected tests pass |
| Operational behavior | Capacity, cancellation, retry, parser and saturation edge tests pass; any throughput/latency/memory claim states workload, environment and observed values |
| Release reproducibility | Relevant files are tracked, revisions/lockfiles are recorded, and consumer checkout/build inputs resolve without implicit local state |

These criteria replace subjective comparisons with named companies. No external certification or unstated performance guarantee is claimed. The 2026-12-24 full workspace run records 472 passed, 0 failed and 2 ignored (the release-only protocol load test and the data doctest), including the kit doctest; the same run passed clippy and both boundary gates. Those results cover this tree's local gates; they do not establish production performance or live-provider compatibility.
