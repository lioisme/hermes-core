# Changelog

## Unreleased — 0.1.0 separation work

Status: **partial, pending final verification**. The entries below describe source changes and retained test definitions, not a published release or successful test results.

### PHOSPHORUS_V1 (2026-12-05)

- Anthropic SSE: cache creation (and 1h subset) tokens now land in `StreamUsage`
  (previously only folded into prompt tokens, so stream billing under-counted);
  parallel `tool_use` blocks keep distinct OpenAI `tool_calls[].index` slots.
- Gemini cross-dialect streams: an upstream `error` frame is no longer reported
  as a normal terminal; streaming legs no longer carry the 600s total request
  timeout (idle-only, nginx semantics).
- Driver JSON/error bodies on Anthropic/Responses/Gemini now use the capped-body
  reader (16 MiB) instead of unbounded `resp.json()/bytes()`.
- Cross-dialect streams echo the platform model name instead of the upstream
  physical model (`StreamHandle` translators gained an `echo_model` slot).
- Gemini accepts audio input (`inlineData audio/*`): the previous explicit 422
  contradicted the wire builder and is removed.
- `wire::request_for_egress` clears `raw_body` when `ingress != egress`, so a
  host that forgets to clear it cannot send one dialect's bytes to another.
- New standalone fixture `driver-support/tests/protocol_conformance.rs`:
  four ingress × four egress non-stream/stream matrices, same-dialect byte
  fidelity, audio modality; `protocol_load.rs` adds an ignored 10/100/1000/10000
  ladder. Workspace fmt/clippy/test and the boundary gates pass on this
  revision; target-machine 10k numbers remain pending.

### PHOSPHORUS_V1 conversion completeness (2026-12-05)

- Thinking signatures round-trip: Anthropic `thinking`/`redacted_thinking`
  blocks are carried in the OpenAI-ecosystem `reasoning_details` array and
  rebuilt with their signatures on the way back to Anthropic; Chat egress
  preserves `reasoning_details` as well.
- Unrepresentable semantic fields are explicitly rejected instead of silently
  dropped: Anthropic `response_format`/`n>1`/`logprobs`/`logit_bias`, Responses
  `n>1`/`logprobs`/`logit_bias`/`prediction`/audio output, Gemini
  `parallel_tool_calls=false`/audio output/`prediction`; Gemini `logprobs`
  maps to `responseLogprobs`/`logprobs`.
- Forced hosted-tool `tool_choice` on the Chat egress is rejected rather than
  silently relaxed to `None`.
- The Gemini pass-through stream now enforces the same 1 MiB line ceiling as
  the translated path; images over the Responses egress are rejected so the
  media wire has a single owning leg.
- `foreign_unknown_fields_do_not_leak_cross_dialect` locks the rule that an
  ingress dialect's private keys never reach another dialect's upstream body.

### Licensing

- Relicensed to **AGPL-3.0-only** (`LICENSE`, `NOTICE`). Versions previously
  published under `MIT OR Apache-2.0` remain available under those terms.

### Library surface

- Independent workspace with 14 capability crates plus the `hermes-core-kit` facade, whose reexports expose those capabilities through one import facade.
- Routing algorithms, capacity, health, planning, resilience and rematch decisions remain reusable technical infrastructure.
- `usage` now provides standard-library-only `UsageSample` and `UsageSummary` statistics. Three tests cover empty, mixed-outcome and saturating aggregates.
- `pricing` retains generic metering, integer costs, rounding and scaling. Twenty arithmetic test definitions remain in core.
- `modelcatalog` retains typed facts, identity helpers and external source parsers, with no application database row or persistent merge model.
- The kit includes a candidate-ordering and statistics example checked by doctests when Cargo tests run.

### Boundary corrections

- Application request records, lifecycle vocabulary and billing ports are no longer part of the routing package.
- Application usage query specifications, schema-specific SQL generation and execution, call logs, attribution/FK repair and error vocabulary belong to the consuming application. The existing application usage suite retains 49 test definitions.
- Sale/purchase price books and quote policy belong to the consuming application; their four test definitions remain with that policy. Generic arithmetic is shared rather than copied.
- Catalog database rows and merge/override policy belong to the consuming application. The parser/helper and application catalog suites retain 23 test definitions in total.
- Earlier descriptions that called SQL generators, financial records or SQL row models neutral were incorrect. Moving query execution alone did not remove application schema knowledge.

### Verification tooling and documentation

- `tools/boundary/check.mjs` combines exact metadata normal/dev edge validation, host/path rejection and local-build-guard checks with source scanning for host identity, schema SQL and settlement fields. Six controls exercise graph and source failures.
- Architecture, integration and domain inventories define source ownership, supported inputs and compatibility limits. Final isolated build/test verification and reproducible source revisions remain acceptance requirements.
- Dependency versions are owned independently by this workspace. Consumers select and pin compatible revisions; no application checkout or coordinated release cycle is required to build core.

### Working-tree verification reported on 2026-11-17

The workspace test log records **387 passed, 0 failed, 1 ignored**, including the kit doctest; the ignored item is the data documentation example. The implementation owner reports all-target clippy with warnings denied and the combined boundary/source-neutrality gate passing. A final revision and isolated clean-checkout verification remain pending. No third-party certification, production readiness or performance result is asserted.
