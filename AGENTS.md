# AGENTS.md

Guidance for AI assistants working in this repository.

## Project Overview

Headless core of the osu! toolkit OPP: a pure Rust library plus a local JSON-RPC service, with no UI. Extracted from OPP; extraction is in progress (foundations and the op registry are in place, feature modules migrate in later phases). It must never depend on Tauri or any UI toolkit.

## Development Commands

The three gates from `docs/op-contract.md` §11; CI runs them on windows-latest and ubuntu-22.04.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

## Repository Layout

- `crates/opp-core` — core library: `core.rs`, `events.rs`, `runtime.rs`, `hooks.rs`, `ops.rs`, `rpc/` (`registry.rs`, feature-gated `server.rs`), `infrastructure/` (logging); `domain/`, `features/`, `tools/` arrive in later phases.
- `crates/opp-core-macros` — proc macros `#[op]` and `register_ops!`.
- `docs/op-contract.md` — interface contract; public signatures are normative.

## Architecture Rules

Dependency direction: `rpc/ops → features → domain + infrastructure`. Feature modules follow `models / ports / adapters / service / ops`. Create a port (trait) only when there are multiple implementations or a real external difference. Keep simple features simple; split by responsibility, not by line count.

## Op Contract

See `docs/op-contract.md`. An op's function name and its argument names are the wire contract shared with the desktop frontend — never rename them as part of a refactor. Ops return `CommandResult<T>`; argument keys are derived with `heck` lower camel case by `#[opp_core::op]`. Synchronous ops run on the blocking pool and must never assume they run on a caller thread. The dispatcher adds no per-call logging — keep the existing operation spans inside ops. Every op must be listed in its module's `register_ops!` (a generated test fails otherwise).

## Events

Emit through `opp_core::emit` / `emit_to`; event names are part of the contract. Do not add new process-global channels for UI events.

## Host Hooks

Add a hook only for an unavoidable core-to-shell inversion (windows, tray, main-thread work).

## Logging

Use `infrastructure::logging` (`LogSpan`, `finish_span`, `log_*!`); JSONL under the data dir. Never log credentials.

## Security

The server binds to loopback only; no binary may expose it before authentication and Origin/Host checks are in place. Never expose self-update.

## Stays Out of Core

Windows, tray, global hotkeys, clipboard, system media integration, self-update — these live in the OPP desktop shell.

## Hygiene

Never commit secrets, tokens or app data.
