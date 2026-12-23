# Hermes Core domain and functional inventory

This is the public-capability inventory of the current 14-crate workspace: thirteen implementation crates and one facade. It describes source responsibilities, not successful execution, exhaustive vendor compatibility or a performance certification. Current status: **verified on 2026-12-24** for this tree.

Paths below are relative to the repository root. Rust source remains authoritative for exact signatures, defaults and error behavior. [ARCHITECTURE.md](ARCHITECTURE.md) defines ownership; [INTEGRATION.md](INTEGRATION.md) defines imports and consumer obligations.

## Foundation primitives — `hermes-core-primitives`

Source root: `rust/foundation/primitives/src/`.

| Public module | Public capabilities |
|---|---|
| `auth_epoch` | `bump`, `current`: process-local atomic invalidation generation |
| `crockford` | Random code `generate`, `normalize`, `format_groups` |
| `crypto` | AEAD `seal`/`open`/`rotate`, external GCM opening, RSA-SHA256 signing/verification, SHA-256 digest, key redaction and typed errors; associated data is caller-supplied |
| `message_template` | Generic `{name}` placeholder rendering/escaping (`render_message_template`) |
| `money` | USD/major-unit/micro-unit conversion and decimal-string formatting |
| `net` | IP canonicalization, CIDR parsing/matching, forwarded-header facts and trusted-peer client-IP resolution |
| `rate_governor` | `RateGovernor`, bounded RPM-window waiting and cleanup; exported at crate root |
| `ratelimit` | Generic keyed `RateLimiter`, cap/overflow policies, window checks, overflow observations and sweeping |
| `time` | UTC epoch seconds/milliseconds/nanoseconds, RFC3339/RFC1123 and compact formatting/parsing, year/day boundaries and unit conversion |
| `vless` | VLESS proxy-link parsing/formatting (`parse_vless_link`, `format_vless_link`) and request/response header codecs (TLS, REALITY, Vision flows) |

These helpers do not load application settings or own identity records, credential storage or an encryption-domain namespace. (UNHEXQUADIUM_V1 TH-WP-06: the AI/client vocabularies moved to `hermes-core-ai-lexicon` below; this crate is now AI-free and directly reusable by any project.)

## AI lexicon — `hermes-core-ai-lexicon`

Source root: `rust/foundation/ai-lexicon/src/`.

| Public module | Public capabilities |
|---|---|
| `client` | `ClientKey`, rule/match modes, built-in patterns/display names, `builtin_names`, `builtin_rules`, `classify`, `classify_with` |
| `modelidentity` | Model family/variant/identity types, `resolve`, `resolve_with_canonical`, `unknown`, `match_keys` |
| `modelvendor` | Model-author vocabulary and display/parse operations; normalization, built-in pattern rows and classification |
| `message_template` | `openai_error_envelope` construction (OpenAI four-field wire shape) |

## Generic data — `hermes-core-data`

Sources: `rust/foundation/data/src/lib.rs`, `epoch.rs`.

| Module/surface | Public capabilities |
|---|---|
| `epoch` | `TimeStamp`: epoch/RFC3339 conversion, day buckets and scalar codec; `Outcome`: parse/string/integer status representation |
| Crate root pagination | `PageQuery`, `PageWindow`, `PageMeta`, `Page<T>`, `MAX_PAGE_DEPTH`, `clamp_page_depth`; bounded page/window resolution |
| Crate root filters | `Bind`, `BindOne`, `Filter`: optional, multi-bind and IN conditions, SQL predicate text and ordered value collection |
| Crate root arguments | `PagedArgs`: caller-supplied count/list SQL, filters and window; execution belongs to the consumer's SQL adapter |

This package is dialect-neutral. It owns neither SQL identifiers nor table relationships. A consumer controls trusted SQL, value validation, access rules and transactions. Empty `cond_in` does not create a false predicate; short-circuit empty-result semantics in the caller.

## Pricing arithmetic — `hermes-core-pricing`

Source: `rust/foundation/pricing/src/lib.rs`.

- `PricingMode` parse/string conversion; `BillingRates` snapshots and `TokenMetering` normalization/zero metering.
- `cost_micros`: integer per-token/per-request arithmetic, including cache-read/write and source-defined cache TTL handling.
- `apply_multiplier`, `scale_rates`, `ppm_to_ratio`, `ratio_to_ppm`, `div_round_half_up` and unit constants.

No sale/purchase price book, consumer charge, producer receivable or settlement policy is defined here. Twenty arithmetic test definitions remain in this package; that is an inventory count, not a run result.

## Routing infrastructure — `hermes-core-routing`

Source root: `rust/core/routing/src/`. Identifiers are supplied by the caller and do not imply a persistent schema.

| Public module | Public capabilities |
|---|---|
| `strategy` | `RouteLeg`, `RotationState`, `select_order`, rotation charging; ordered/weighted candidate ordering helpers |
| `policy` | `RoutePolicyKind` (`ordered` | `weighted`), `PolicyCtx`, `RoutePolicy`, `OrderedPolicy` and `WeightedPolicy`; retired names parse as migration aliases; `InflightCounters`; `route_policy` selection |
| `planning` | `EndpointSlot`, `AttemptSlot`, `KeyRotation`, `plan_attempts`; `AttemptPolicyKind`/`AttemptPolicy` (`rotate` | `ordered` | `weighted`) and credential-major/endpoint-major ordering; retired names collapse to `rotate` |
| `capacity` | `CapacityLimits`, `CapacityState`, provider snapshots/rejections, generation/availability notification, limit updates, model admission and waiters, `ModelCapacityPermit`, `CapacityWaitGuard`, `CapacityPermit`, attachment/release/cooldown |
| `health` | `LegKey`, opaque account keys, `AccountWindowKey`, `BreakerState`, `LegHealth` and snapshots; cooldown/demotion, success/error-rate recording, block seeding/reset and counters; `demote_key_for` |
| `resilience` | `ErrorRateWindow`, `ResilienceParams`, `RetryBudget`: rolling error decisions, backoff/cooldown, route/channel/same-leg/time budgets and tail-wait bounds |
| `rematch` | `rematch_after`: classified failure/HTTP status to technical rematch eligibility |

There is no application record, lifecycle or billing module in this package. Capacity, rotation, blocks and limiters are process-local; durable configuration and distributed coordination remain consumer responsibilities.

## Generic statistics — `hermes-core-usage`

Source: `rust/core/usage/src/lib.rs`; standard-library-only implementation.

| Surface | Behavior |
|---|---|
| `UsageSample` | Input/output token counts, success flag and optional `Duration` |
| `UsageSummary::record` | Saturating operation/success/token/duration accumulation; failed operations still contribute tokens |
| Summary queries | `failure_count`, `total_tokens`, `success_rate`, `mean_duration`; zero empty success rate and absent mean when no timings are available |

Three tests cover empty statistics, mixed outcomes/missing timings and saturation. The package does not provide SQL, logs, rollups, access scopes, application error exclusions or financial reports.

## External model facts — `hermes-core-modelcatalog`

Source root: `rust/core/modelcatalog/src/`.

| Public module | Public capabilities |
|---|---|
| `record` | Typed `CatalogRecord`, `from_identity`, `field_count`, `endpoint_key`, `family_key`, `is_text_model`; root reexports for those helpers |
| `modelsdev` | `ModelsDevPrice`, `parse_prices`, `parse_metadata` for the supported external source format |
| `preset` | `parse` of caller-supplied JSON/source metadata; no application-owned embedded snapshot |
| `provider` | `parse` of supported provider catalog payloads into typed normalized facts |

Optional arrays remain typed vectors and optional booleans remain booleans. SQL rows, JSON-as-column encodings, persistent merge/override policy and storage timestamps are application concerns. Parser/helper tests form part of the preserved catalog suite; their presence does not verify a live source.

## Driver contracts — `hermes-core-drivers`

Source root: `rust/drivers/core/src/`.

| Public module/surface | Public capabilities |
|---|---|
| Crate root protocol/manifest | `Protocol`, driver/account/type/tag vocabularies, `DriverManifest`, capabilities/defaults, field declarations, endpoint templates, embedded defaults and acquisition-flow consistency checks |
| Crate root registration | `DriverRegistration`/`registrations`, upstream authorization registrations and driver i18n registrations; linked implementations supply entries |
| Crate root authorization | `CredentialAcquisition`, `UpstreamFlowStart`/`Outcome`/`Kind`, `UpstreamTokens`, `UpstreamChannelCtx`, `UpstreamOAuthProvider`; protocol flow contracts, not application persistence |
| Crate root outbound identity/signing | `ChannelCredential`, proxy validation, user-agent/header/envelope policy, identity derivation, signing specifications, request auth, HMAC/Huawei/account signature helpers and signed outbound values |
| Crate root catalog/balance | Catalog method/shape/pagination/parser/source/free-criteria declarations, JSON model extraction, bounded catalog page fetching, upstream models and external balance facts |
| Crate root invocation | `Driver`: invoke/stream, optional native token counting, model listing, validation and declared optional capabilities; `OutboundPolicy`, `TransportProfile`, convergence and `DriverError` |
| `facade` | `FacadeDriver`: delegate invocation through a selected manifest view |
| `fault` | `FailureClass`, HTTP-status policy, code/message classification, retry-after parsing, envelope diagnostics and error-signal matching |
| `proxy` | `init`, `init_with_ua`, `gateway_user_agent`, `client_for` (returns `Result`, fail-closed, no direct fallback), `proxy_hint`, `redact_proxy_url`, `cached_len`: configured process-local proxy-client factory/cache |
| `rectify` | Private-parameter filtering, leading-thought separation, tool-argument repair, thinking-signature removal/budget repair and explicit media-to-text degradation |
| `sse` | `SseSideParser`, `SsePayload`: incremental byte/line parsing, finalization and overflow observation |
| `wire` | Canonical message/model/request/response, image/embedding/stream types; content conversion, usage slots, request-id extraction, reasoning normalization and explicit token estimation |
| `wire::openai` | OpenAI request/response/model/error schemas, validation and standard error constructors |
| `wire::compat` | Content/tool compatibility validation, extra-field preservation, token parsing, tool-result encoding and Anthropic metadata projection |

In-memory credentials and upstream authorization/balance protocols are necessary transport concepts. They do not encode a consumer's credential ownership, account balance or settlement rules. Optional operations can return `Unsupported`; manifests and implementation behavior must agree.

## Protocol adapters

| Package and public module | Capabilities |
|---|---|
| `hermes-core-protocol-openai-completions`, root | `OpenAIDriver`, endpoint/body construction, compatible model listing, complete-chat/stream assembly, delta counting and frame/model rewriting |
| `hermes-core-protocol-openai-responses`, root | `ResponsesDriver`, endpoint/body construction, response parsing, `ResponsesSseTranslator` with usage/completion/finalization |
| Responses `ingress` | `decode_responses_request`, `encode_responses_response`, `ResponsesEgressTranslator` |
| `hermes-core-protocol-anthropic-messages`, root | `AnthropicDriver`, auth selection, endpoint/body construction, response parsing, `AnthropicSseTranslator`, message helper |
| Anthropic `ingress` | Request decoding, response/error encoding and `AnthropicEgressTranslator` |
| `hermes-core-protocol-gemini`, root | Reexports the public `generateContent` conversion helpers |
| Gemini `ingress` | Request decoding, body construction, response parsing/encoding, finish-reason mapping and `GeminiEgressTranslator` |

The implementations cover their declared features. This inventory does not promise universal conversion of private extensions or support for every multimodal operation.

## Shared driver scaffolding — `hermes-core-driver-support`

| Module | Capabilities |
|---|---|
| Root | `VendorSpec`, `VendorDriver`, configured driver construction and `fetch_catalog_fact` |
| `oauth` | `OAuthVendorSpec`, `GenericOAuthProvider`, device-code start and shared upstream authorization mechanics |
| `openai_billing` | `query_openai_billing_balance`: external OpenAI-compatible balance observation |

The application supplies clients, credentials and scheduling; implementation vendors remain outside the core workspace.

## Facade — `hermes-core-kit`

Source: `rust/kit/src/lib.rs`. Reexports: `primitives`, `data`, `pricing`, `routing`, `usage`, `modelcatalog`, `drivers`, `chat_completions`, `responses`, `anthropic`, `gemini`, `driver_support`. There is no additional state, orchestration or runtime discovery layer. The source includes a doctest example of routing and statistics.

## Verification inventory and limits

- Core source includes the three generic-statistics tests, twenty pricing arithmetic tests, routing/adapter/primitive tests, and the kit doctest. Application-specific test definitions remain with application implementations rather than being discarded.
- `tools/boundary/check.test.mjs` has six controls: valid/empty graphs, renamed forbidden dependencies, normal/dev edge enforcement, stale edges, host/external-path rejection, and schema SQL/settlement/host-identity injection behind a clean graph.
- `check.mjs` combines metadata validation with crate-source neutrality scanning. Those address different failure modes; finite scan patterns do not replace source review. Independent builds and an actual consumer compile are required for acceptance.
- Test-definition counts and generated coverage inventories are not successful test results. Separately, the 2026-12-24 full workspace run records **472 passed, 0 failed, 2 ignored** (the release-only protocol load test and the data doctest), including the kit doctest; the same run passed clippy and both boundary gates. No performance benchmark or live upstream result is asserted.
