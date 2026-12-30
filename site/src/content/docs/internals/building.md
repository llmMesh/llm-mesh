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

The program is `target/release/llm_mesh.exe` on Windows, `target/release/llm_mesh` on Linux. It needs nothing else beside it. The first build takes a few minutes and several gigabytes of disk space.

## Tests

```sh
cargo check --workspace --all-targets
cargo test --workspace
```

No test uses the internet or an engine of yours. Tests that need `llama-server` are skipped unless you ask for them.

## Linux

On Ubuntu, install these first:

```sh
sudo apt install gcc pkg-config libfontconfig-dev libxkbcommon-dev libxkbcommon-x11-dev
```

Ubuntu 22.04 needs `g++` as well.

The window has been tried with Ubuntu 26.10 on Wayland and X11, and with Ubuntu 22.04 on Wayland. Known gap: on a French keyboard the page shortcuts need Shift.

The tests open many files at once: run `ulimit -n 8192` first.

A program built on one Ubuntu does not start on an older one, so the download is built on 22.04. `tools/linux-archive.sh <version>` makes the archive after a release build.

## The server

The server has no window and builds without the graphical libraries:

```sh
cargo build --release -p llm_mesh --no-default-features --bin llm-mesh-server
```

It is `target/release/llm-mesh-server.exe` on Windows, `target/release/llm-mesh-server` on Linux. On Linux it does not need `libfontconfig-dev`, `libxkbcommon-dev` or `libxkbcommon-x11-dev`; `gcc` and `libc6-dev` are enough.

A program built on one Ubuntu does not start on an older one, so its release is built on 22.04 too. `tools/server-archive.sh <version>` makes the archive after a release build; `<version>` is the version in the release tag, with its leading `v`, as in `v0.3.0`. `tools/licenses.py --no-default-features <file> [target]` writes the licenses of the server's build.

## Where things are

| Folder | |
| --- | --- |
| `src/ui` | The window |
| `src/server` | The server program: arguments, commands, stopping, updating at the start, the Windows service |
| `src/core` | The app's state, and what the window's buttons do |
| `src/engines` | Finding engines and following what they have loaded |
| `src/proxy` | The endpoint, and picking a machine |
| `src/network` | Networks, friends and invitations, as the app stores them |
| `crates/mesh-net` | The network layer, usable without the app |
| `crates/mesh-probe` | Runs the network layer from the command line, for checks |
| `site` | This documentation |

To work on the documentation: `npm install` and `npm run dev` in `site`.
