---
title: Build it yourself
description: From the source to a running program.
---

You need [Rust](https://rustup.rs) 1.100 or newer. On Windows, also install the *Desktop development with C++* workload of the Visual Studio Build Tools.

```sh
git clone https://github.com/llmMesh/llm-mesh
cd llm-mesh
cargo run --release -p llm_mesh
```

The program is `target/release/llm_mesh.exe`. It needs nothing else beside it. The first build takes a few minutes and several gigabytes of disk space.

## Tests

```sh
cargo check --workspace --all-targets
cargo test --workspace
```

No test uses the internet or an engine of yours. Tests that need `llama-server` are skipped unless you ask for them.

## Linux

The code compiles on Linux and all tests but one passed there. Nobody has tried the window yet, so expect rough edges.

## Where things are

| Folder | |
| --- | --- |
| `src/ui` | The window |
| `src/core` | The app's state, and what the window's buttons do |
| `src/engines` | Finding engines and following what they have loaded |
| `src/proxy` | The endpoint, and picking a machine |
| `src/network` | Networks, friends and invitations, as the app stores them |
| `crates/mesh-net` | The network layer, usable without the app |
| `crates/mesh-probe` | Runs the network layer from the command line, for checks |
| `site` | This documentation |

To work on the documentation: `npm install` and `npm run dev` in `site`.
