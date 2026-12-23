# AGENTS.md — Hermes Core contributor instructions

Hermes Core is an independent library workspace for any AI or token gateway. Its public capability inventory is [docs/DOMAIN_INVENTORY.md](docs/DOMAIN_INVENTORY.md); responsibility boundaries and acceptance criteria are [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md); consumer guidance is [docs/INTEGRATION.md](docs/INTEGRATION.md).

## Ownership rules

- Keep application schemas, identity and permission policy, durable request lifecycle records, settlement, price-book policy and database model projections in the consuming application. An injected trait or a SQL string builder can still encode application business knowledge.
- `data` provides dialect-neutral query primitives (filters, binds, paging) and scalar types. Callers supply their own SQL executor, SQL and row types; it must not introduce application table names, migrations or entity relationships.
- `usage` contains generic token/outcome/duration summaries and uses only the standard library. It is not an application log repository or analytics access-control layer.
- `modelcatalog` exposes typed source facts and parsers. Storage encodings, row derives, persistent merge/override policy and embedded application snapshots belong to consumers.
- `pricing` owns generic arithmetic. Sale/purchase price books, payer/payee decisions and settlement do not belong here.
- `routing` owns algorithms and process-local technical state. Application record/inflight types and application billing ports do not belong here. Opaque candidate/credential identifiers are technical inputs; their existence and ownership are checked by the consumer.
- Upstream credential, authorization, balance and wire-protocol concepts may occur in driver contracts. They do not grant the core ownership of a consumer's credential database or financial accounts.

## Dependency and change discipline

- Root `Cargo.toml` owns dependency versions and internal paths. Member manifests inherit them. This workspace has its own version policy and never requires a consuming application to synchronize dependency versions or commits.
- `tools/boundary/edges.toml` owns allowed internal edges. Update rules and callers together when intentionally changing a public boundary. Do not weaken a gate to hide a dependency or schema leak.
- Keep all core source and build helpers inside this repository. Independent builds must work without sibling repositories, a frontend distribution or production configuration.
- Keep errors, validation and tests when relocating code. Distinguish a source-test inventory from a successful test run; record the command, revision, environment and result for verification claims.
- Do not change ciphertext domain strings, production data or external repository identities as part of a library rename. Those are consumer-owned compatibility contracts.
- Do not include secrets in source, examples or logs. Test doubles do not establish live upstream compatibility.

## Checks

Toolchain: Rust **1.96.0** (`rust-toolchain.toml`). Run from this repository root:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -j 2 -- -D warnings
cargo test --workspace -j 2
node tools/boundary/check.mjs .
node --test tools/boundary/check.test.mjs
```

`-j 2` is a memory limit. `check.mjs` uses Cargo metadata, checks normal/dev edges in both directions, rejects host dependencies and local paths outside the repository, and verifies local build guards. Its source scan additionally rejects concrete host identity, application-schema SQL and settlement fields in crate `.rs` source, including comments. `check.test.mjs` has six controls, including schema/settlement/identity injections behind a clean graph. A passing allowlist scan does not replace source review of new contracts. Do not invoke a nonexistent `check_metadata.mjs`.

## Git and reporting

- Commit identity is the owner's and nobody else's: `user.name` must be `lioisme` and `user.email` `lioisme@users.noreply.github.com` (global Git config). Never pass `-c user.name`/`-c user.email` or `--author`, never set `GIT_AUTHOR_*`/`GIT_COMMITTER_*`, never write repository-level identity config. If `git config user.email` is not the owner's, stop and ask.
- Enable the hooks once per clone: `git config core.hooksPath .githooks`. `.githooks/commit-msg` rejects any commit whose author or committer is not the owner; the CI `identity` job rejects the same on every push.
- Work on `dev`. `main` receives merges from `dev` only after the `dev` CI run is fully green and only when the owner asks for the merge. Nobody commits to or pushes `main` directly.
- Stage only named files when committing is requested. Never use `git add -A`, `--no-verify`, `reset --hard` or force-push.
- The workspace version changes only in a release commit the owner asked for. Publishing, tags and deployment require the owner's explicit authorization. A consumer may pin a core commit for reproducibility; that does not impose lockstep releases on this project.

Current separation status: **verified** (2026-12-24): `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -j 2 -- -D warnings`, `cargo test --workspace -j 2` (472 passed, 0 failed, 2 ignored) and both boundary gates pass on this tree. Documentation is not evidence of a passing build, test suite, neutrality gate or performance target.
