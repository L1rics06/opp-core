# AGENTS.md

Guidance for AI assistants working in this repository.

## Project Overview

Headless core of the osu! toolkit OPP: a pure Rust library plus an optional local HTTP API, with no UI.
It is extracted from OPP; extraction is in progress (foundations are in place, feature modules migrate in later phases).
It must never depend on Tauri or any UI toolkit.

## Development Commands

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo test -p opp-core   # must also build without the `server` feature
```

CI runs the first three on windows-latest and ubuntu-22.04. On Linux the credential store needs `libdbus-1-dev` (same as OPP's release workflow), which CI installs itself.

**Stage gate.** The local gates only prove the host platform. Every push to `main` runs CI, and a stage is finished only when the run for its commit is green on both platforms. Check it before starting the next stage and fix failures first. The repository is public, so the result can be read without credentials:

```bash
curl -s "https://api.github.com/repos/L1rics06/opp-core/actions/runs?per_page=3"   # status and conclusion per run
curl -s "https://api.github.com/repos/L1rics06/opp-core/commits/<sha>/check-runs"  # which job failed
```

Job logs need a token with admin rights to the repository (`gh run view <run-id> --log-failed`). A private item that is used only by platform-conditional code (`#[cfg(windows)]`, `#[cfg(not(windows))]`, `#[cfg(unix)]`, `#[cfg(target_os = "linux")]`) needs the same condition, otherwise clippy fails with `dead_code` on the other platform.

## Repository Layout

`crates/opp-core/src/`:

- `domain/` — models shared across features.
- `features/<x>/` — business logic: `models`, `adapters`, `service`.
- `tools/<x>/` — single-purpose tools without persistent state (archive guard, mania chart tools).
- `infrastructure/` — network, storage, platform, logging, task pools.
- `core.rs` — `Core`, the service container.
- `events.rs`, `runtime.rs`, `hooks.rs`, `error.rs` — host-independent runtime facilities.
- `server/` (cargo feature `server`) — HTTP routes and the WebSocket event stream.
- `crates/opp-core-cli` — the `opp-core` binary (`serve`, `capabilities`).

`docs/architecture.md` is the authoritative description of layers and conventions.

## Architecture Rules

- Business logic lives only in feature service functions: plain functions or methods taking normal Rust types and returning `CommandResult<T>`; take `&Core` when other services are needed.
- Thin wrappers belong to the callers. Tauri commands live in the OPP repository; HTTP handlers live in `server/`. Both only parse input, call a service function and return the result.
- Only `server/` may depend on axum. `features/` and `infrastructure/` contain no axum or Tauri types.
- Everything is hand-written plain code: no proc macros, no code generation, no command registries.
- Keep internals private; make public only what hosts and `server/` use.
- Create a port (trait) only when there are multiple implementations or a real external difference. Keep simple features simple; split by responsibility, not by line count.

## Runtime Facilities

- Events: emit through `opp_core::emit` / `emit_to`; event names are part of the contract. Do not add new process-global channels for UI events.
- Runtime: background tasks use `runtime::spawn` / `runtime::spawn_blocking`, never `tokio::spawn` directly. Hosts call `runtime::install` before first use.
- Host hooks: add a hook only for an unavoidable core-to-shell inversion (windows, tray, main-thread work).
- Logging: use `infrastructure::logging` (`LogSpan`, `finish_span`, `log_*!`); JSONL under the data dir. Never log credentials.

## HTTP API

Follow `docs/architecture.md` section 5: prefix `/v1`, JSON with snake_case field names, errors as "status code + `CommandError` JSON". Every route has a test in its module.

## Security

Anything exposed outside the process must use `Server::with_token`: `/v1` routes require a bearer token, the WebSocket authenticates with its first frame, and `Host`/`Origin` must be loopback. `Server::new` (no token) is for in-process tests only. The server binds to loopback only. Never expose self-update.

## Stays Out of Core

Windows, tray, global hotkeys, clipboard, system media integration, self-update — these live in the OPP desktop shell.

## Hygiene

Never commit secrets, tokens or app data.
