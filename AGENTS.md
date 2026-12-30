# AGENTS.md

## What this is

P2P "hamachi for local LLMs": two Rust programs from one package, the app with a window and
`llm-mesh-server` without one, that share the local model engines their user runs (llama.cpp,
Ollama, LM Studio, PolyStrata…; they bundle, start and download none) + peer coordination over
the public IPFS DHT through libp2p (no servers we run) + GPUI UI for the window. Peers
exchange LLM requests only, over libp2p streams; there is no virtual LAN. Windows and Linux.
Full plan and build order: PLAN.md — update it when a milestone lands.
The network layer is `crates/mesh-net` (no UI); `crates/mesh-probe` runs it from the command
line for checks between machines and is never shipped.

## Ground rules

- Read PLAN.md before starting; check its milestone checkboxes before assuming state.
- Maintain a TODO list for every task (todo tool): init before multi-step work, mark done
  immediately, never yield with a plan item outstanding.
- Track work to be done in `TODO.md` at the repo root; keep it current as tasks start and finish.
- Use git: commit at each verified milestone (never unverified work), small messages,
  and check `git status` before starting work to see any uncommitted state left behind.
- Work on a branch, never straight on `main`. A finished branch goes through a pull request; a
  maintainer decides on the merge.
- This repository is public, every commit of it. No key, password or token, and nothing personal:
  no private e-mail address (use GitHub's noreply one), no home folder, no name or address of
  your own machines, no real invitation or network code, no picture that shows one. Check what
  you push, commit by commit: removing it in a later commit does not unpublish it.
- UI = gpui only (widgets from `gpui-component`). No webview, no Tauri/Electron, no stencil.
- The UI renders snapshots from the app core and sends it commands; no I/O or business
  logic in view code.
- The app runs unprivileged: no network adapter, no driver, no elevation.
- The tunnel is parked. Keep the `Tunnel` trait boundary and keep tunnel specifics in
  `src/tunnel.rs`, but do not wire it into the request path. If a virtual-LAN mode is
  revived: boringtun in-process, never shell out to `wg`/kernel module, elevate once in
  the launcher.

## Verify

- `cargo nextest` is optional and faster; its settings are in `.config/nextest.toml`. Without it,
  use `cargo test`.
- While working: only the crate you changed, with a filter (`cargo test -p <crate> <filter>`).
  All the fast tests: `cargo fast`, or `cargo nextest run --workspace --profile fast`. They leave out
  `node::tests`, `whole_machines`, `tests/` and modules named `slow`: a new test that takes
  seconds goes into one of these.
- Unit tests are fast: no real wait and no real network where a simulated clock, a shorter
  delay or a fake proves the same. What only real nodes can prove stays a real test.
- Once at the end, before calling anything done and before any merge into `main`, everything, the
  real network tests included, on both Windows and Linux since both are shipped; again if a fix
  follows: `cargo check --workspace --all-targets`, and `cargo test --workspace --no-fail-fast`
  or `cargo nextest run --workspace --no-fail-fast`. A pull request runs the tests on both
  systems on GitHub: say in it which system you could not try yourself.
- No warning in either check. Clippy and `cargo fmt` are not part of this: never reformat the
  whole tree.
- Run the app only when a change has a visible surface worth eyeballing.
- P2P code: two instances must interoperate; a one-sided smoke test is not evidence.
