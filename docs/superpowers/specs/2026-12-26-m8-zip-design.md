# M8: the app in a zip — design

Date: 2026-12-26. Status: approved by the owner in chat; points marked *(my call)* were settled while
writing it down.

> **Changed by the owner the same day:** the owner makes the zip. Nothing is built around it: no script, no
> file of licences, no message for a start from inside the zip. What stays is the app's part: it finds the
> engine beside it, runs on a new Windows, has an icon, and runs once. "The zip" below says what belongs in it.

## What and why

The owner wants to hand the app to friends. No installer: "a zip with the exe inside, and that's it".
A friend extracts it, double-clicks, downloads a model in the app and chats. Windows only for now.

**Not in it:** an installer, automatic updates, a paid signature (Windows may warn about an unknown
publisher at the first start), Linux, a second engine for CUDA, and the hardening against hostile machines
that is meant for a public release: this goes to friends.

## Approaches

1. **Zip with the app and a Vulkan build of llama.cpp** (chosen). 30 MB of engine, speeds up NVIDIA, AMD
   and Intel cards, and uses the processor where there is none.
2. The CUDA build: about 625 MB, NVIDIA only.
3. The engine fetched at the first start: smallest zip, more code, nothing works without a network.
4. The exe alone: a friend could only use the models of others.

**Measured on this PC** (RTX 3060 Ti, Qwen3.5-2B-Q4_K_M, 2,106 tokens read, 150 written): Vulkan writes
154 to 175 tokens/s; its own processor mode 16. The engine used so far writes 15: it was built for CUDA 12,
this PC has CUDA 13, so it has run on the processor all along. The very first start of the Vulkan engine
took 21.7 s and its first answer was slow, the second start 2.8 s.

## The zip

`LLM-Mesh-<version>-windows.zip`, with one folder in it:

```
LLM Mesh\
  llm_mesh.exe
  licences.txt        what the app is built from, and its licences (my call: they ask for it)
  engine\             llama-server.exe, the libraries it needs, the licences of the engine
```

- The engine is llama.cpp `b13721`, `llama-b13721-bin-win-vulkan-x64.zip`, SHA-256
  `3f70ff3e095674ff18579206c09eaf1a19f662b59fdea535fca6d7a589bdc2f5`. Only what `llama-server` needs goes in:
  about 58 MB instead of 78 unpacked.
- The engine needs Microsoft's C++ runtime, which a new Windows does not have. Its three files go beside the
  engine. The app itself is built with that runtime inside.
- Models go to `models` beside the exe, as today. Settings, networks and the log stay in `%APPDATA%\LLM Mesh`.
- **A new version** is extracted over the old one, with the app closed: models and settings stay.
- **To remove it,** one deletes the folder, and `%APPDATA%\LLM Mesh` if the settings should go too.

## What changes in the app

- **The engine beside it.** Order: the program chosen in Settings, then `engine\llama-server.exe` beside the
  exe, then `$LLAMA_SERVER`, then `llama-server` on the `PATH`. A copy with its own engine ignores
  `$LLAMA_SERVER` and `$LLAMA_TEST_MODEL`: they are for development *(my call)*.
- **One copy at a time,** for one settings folder. A second start brings the first window to the front and
  ends. A copy that is just closing is waited for, up to 10 s; if there is still no window by then, the
  second starts as it does today *(my call)*.
- **Runs on a new Windows:** a normal `cargo build --release` has the C++ runtime inside.
- **An icon** in the exe, the window and the taskbar: the blue square of the sidebar *(my call)*. The exe's
  properties name the app and its version.

## How it is checked

Tests for the order of engines and the lock. By hand, with the release exe and the Vulkan engine beside it in a
new folder with a space and an accent in its name, without the environment variables and with a bare `PATH`:
load a model and chat; the exe asks for no library that a new Windows lacks; a second start. Not possible here:
a really new Windows. The first friend's PC is that check.
