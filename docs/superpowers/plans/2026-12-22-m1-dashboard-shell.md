# M1 App Core + Dashboard Shell Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the placeholder window with a sidebar dashboard in the Paper style, driven by a testable app core that loads a local model, supervises the engine, and never leaves it running after the app is gone.

**Architecture:** One core thread owns all state. It receives `Command`s over a channel, polls the engine on a timer tick, and publishes immutable `Arc<Snapshot>`s. The gpui UI holds the latest snapshot, re-renders on each new one, and only ever sends commands. The engine sits behind `Engine` / `EngineFactory` traits so the core is tested with a fake.

**Tech Stack:** Rust 2024, gpui 0.3.0, gpui_platform 0.3.0, gpui-component 1.1.0, serde + serde_json, dirs, std threads and channels (`futures::channel::mpsc` for core → UI), tempfile (tests).

**Spec:** `docs/superpowers/specs/2026-12-22-ui-remake-design.md`. Read it, `PLAN.md` and `AGENTS.md` before starting. Where the spec and `PLAN.md` differ on M1, the spec wins.

**Builder:** Claude Opus 5.6 (`claude-opus-5-6`). Dispatch implementer and reviewer subagents on that model. You have not seen the conversation that produced these documents; what is not written in them is not decided.

## Global Constraints

- UI is gpui only, widgets from `gpui-component`. No webview, no other toolkit.
- `gpui-component = "1.1.0"` pins `gpui = "=0.3.0"`. Do not change the gpui version. Look up `gpui` and `gpui-component` APIs in the crate sources under `~/.cargo/registry/src/*/` or current docs, never from memory.
- Views perform no I/O, spawn no processes, and never block the UI thread. The only exception is the native folder/file picker, opened by the view, whose result is sent in a command.
- No placeholder or sample data. No control that does nothing.
- Colours, radii and font sizes come from `src/ui/theme.rs` only. No colour literal in any other `ui` file.
- Copy: sentence case, no exclamation marks, verbs on buttons. Status is a dot plus a word, never colour alone.
- Window: default 960 × 640, minimum 760 × 520, title `LLM Mesh`. Sidebar fixed 200 px. Content padding 24 px.
- The app runs unprivileged. Do not wire `src/tunnel.rs` into anything.
- Built and verified on Windows. Keep code portable: OS-specific code behind `cfg`. Linux build-and-look is a later checkpoint, not part of this plan.
- `cargo check` shows zero `warning:` lines at the end of every task. `cargo test` passes at the end of every task.
- Follow `AGENTS.md`: keep `TODO.md` current, commit at each verified task, small messages.

## Review Focus

Conditions the spec implies but does not spell out, most likely first. Each has a test in the task named.

1. **Config file is corrupt or unreadable at launch** → the app opens in first run, the bad file is kept as `config.json.bad`, nothing panics. (Task 2)
2. **The remembered model file was moved or deleted** → the engine starts Stopped; no error, no retry loop. A model deleted after it was listed fails the load with "Model file not found". (Task 6)
3. **The engine process dies after reaching Ready** → state becomes Failed with "Engine stopped unexpectedly", the proxy answers 503, the footer follows. (Tasks 6, 7)
4. **Load is requested for model B while model A is still Starting** → A is stopped, B proceeds; two engines never run at once. (Task 6)
5. **The model folder holds other things**: subfolders, non-GGUF files, `.GGUF` in capitals, a missing folder → only regular `.gguf` files are listed, case-insensitively, and the scan never fails. (Task 3)

## File Structure

| File | Responsibility |
|---|---|
| `src/main.rs` | Wiring only: read env, load config, bind proxy, spawn core, open window. |
| `src/config.rs` | `Config`, load/save, per-OS directories, defaults. |
| `src/core/state.rs` | `Snapshot`, `Command`, and the state enums. No logic. |
| `src/core/scan.rs` | Scan a folder for GGUF files. |
| `src/core/supervisor.rs` | Engine state machine: start, poll, stop, restart. |
| `src/core/mod.rs` | Core thread loop, `CoreDeps`, `CoreHandle`, settings validation. |
| `src/engine.rs` | `Engine` / `EngineFactory` traits, llama.cpp implementation, `free_port`. |
| `src/process.rs` | `ChildGuard`: children die with the app (Job Object / parent-death signal). |
| `src/proxy.rs` | Existing pass-through; `bind` + `serve`, 503 when no engine. |
| `src/ui/theme.rs`, `src/ui/paper.json` | Paper theme, status colours, sizes. |
| `src/ui/present.rs` | Pure functions from snapshot to display strings. |
| `src/ui/mod.rs` | `AppView`: snapshot subscription, page switch, window open/close. |
| `src/ui/shell.rs` | Title bar, sidebar, footer. |
| `src/ui/pages/{machine,models,settings,first_run}.rs` | One page each. |

Parked and untouched except for the dead-code allowance in Task 0: `daemon.rs`, `identity.rs`, `node.rs`, `presence.rs`, `router.rs`, `tunnel.rs`, `models.rs`.

---

### Task 0: Housekeeping (R0)

**Files:**
- Modify: `installer/llm-mesh.nsi`, `.gitignore`, `src/main.rs`, any file with a warning
- Delete: `.tmp/xmas-tree.svg`

- [ ] **Step 1:** Run `cargo check 2>&1 | grep -c "^warning"` and note the count (expected: 33, i.e. 32 warnings plus the summary line).
- [ ] **Step 2:** In `installer/llm-mesh.nsi` delete everything after the first `SectionEnd` (the stray `</parameter>` line and the duplicated script). The file must end at line 14.
- [ ] **Step 3:** `git rm .tmp/xmas-tree.svg`; add `/.tmp` to `.gitignore`.
- [ ] **Step 4:** In `src/main.rs`, put `#[allow(dead_code)]` with a comment naming the reviving milestone on the `mod` lines of parked modules: `daemon` and `tunnel` (parked, no milestone), `identity`, `node`, `presence` (M4), `router` (M6), `models` (M2). Fix every remaining warning at its source (unused imports, unneeded parentheses, unused results). Do not use a crate-wide `allow`.
- [ ] **Step 5:** Run `cargo check 2>&1 | grep -c "^warning"`. Expected: `0`.
- [ ] **Step 6:** Run `cargo test`. Expected: `12 passed`.
- [ ] **Step 7:** Tick the R0 items in `TODO.md`. Commit: `R0: housekeeping - valid installer script, quiet warnings`.

### Task 1: Widget library gate and Paper theme

This is a stop-and-report gate. If `gpui-component` does not build, or the window does not open on Windows, stop and report what failed. Do not work around it.

**Files:**
- Modify: `Cargo.toml`, `src/main.rs`
- Create: `src/ui/mod.rs`, `src/ui/theme.rs`, `src/ui/paper.json`

**Interfaces:**
- Produces: `ui::theme::install(cx: &mut gpui::App)`; `ui::theme::StatusKind { Ok, Busy, Offline, Danger }`; `ui::theme::status_color(kind: StatusKind, cx: &gpui::App) -> gpui::Hsla`; consts `SIDEBAR_WIDTH: f32 = 200.0`, `CONTENT_PADDING: f32 = 24.0`, `TEXT_BODY: f32 = 13.0`, `TEXT_SECONDARY: f32 = 12.0`, `TEXT_TITLE: f32 = 15.0`, `TEXT_STAT: f32 = 20.0`.

- [ ] **Step 1:** `cargo add gpui-component@1.1.0`. Read the crate's `README.md`, `src/lib.rs` (`init`), `src/root.rs`, `src/title_bar.rs`, `src/theme/registry.rs` (`load_themes_from_str`), `src/theme/schema.rs` (`ThemeConfig`, `apply_config`) and `src/theme/default-theme.json`. Check whether icons need `gpui-kit-assets` with its `bundled` feature and add it if so.
- [ ] **Step 2:** Write `src/ui/paper.json` as a single light theme named `Paper` in the crate's theme schema, mapping the spec's token table: background `#fbfaf7`, sidebar `#f3f1ec`, surface `#ffffff`, border `#e4e1d9`, selected `#e9e6de`, foreground `#1f1e1b`, muted `#77736a`, accent `#2b4fd6`, on-accent `#ffffff`, ok `#2f9e63`, busy `#c9801a`, danger `#c2412d`; radius 8, large radius 12, shadows off, font size 13. Map ok / busy / danger to the schema's success / warning / danger keys.
- [ ] **Step 3:** Implement `ui::theme::install`: call `gpui_component::init(cx)`, load `paper.json` with `include_str!`, apply it as the active theme. `status_color` returns the theme's success / warning / danger colours, and `#c3bfb5` for `Offline` (the one literal, defined here).
- [ ] **Step 4:** Replace `Shell` in `main.rs` with a temporary view: the library's root wrapper, its title bar, and one primary button labelled `Paper`, in a window sized per Global Constraints. Keep the existing engine/proxy startup lines for now.
- [ ] **Step 5:** Run `cargo check`. Expected: builds, zero warnings. (First build of the widget library is slow.)
- [ ] **Step 6:** Run `cargo run`. Look at the window: warm off-white background, sidebar-coloured title bar, ink-blue button with white text, 8 px corners. Close it.
- [ ] **Step 7:** Commit: `ui: gpui-component + Paper theme`.

### Task 2: Config

**Files:**
- Create: `src/config.rs`
- Modify: `Cargo.toml` (`serde` with `derive`, `serde_json`, `dirs`; dev-dependency `tempfile`), `src/main.rs` (`mod config;`)

**Interfaces:**
- Produces:
  ```rust
  #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
  pub struct Config {
      pub display_name: String,
      pub port: u16,
      pub model_dir: PathBuf,
      pub engine_bin: Option<PathBuf>,
      pub last_model: Option<PathBuf>,
  }
  pub fn config_dir() -> PathBuf;   // $LLM_MESH_CONFIG_DIR, else %APPDATA%\LLM Mesh, else $XDG_CONFIG_HOME/llm-mesh or ~/.config/llm-mesh
  pub fn data_dir() -> PathBuf;     // $LLM_MESH_CONFIG_DIR, else %APPDATA%\LLM Mesh, else $XDG_DATA_HOME/llm-mesh or ~/.local/share/llm-mesh
  pub fn config_path() -> PathBuf;  // config_dir()/config.json
  impl Config {
      pub fn defaults() -> Config;  // display_name = $USERNAME or $USER or "", port 4010, model_dir = data_dir()/models, None, None
      pub fn load_from(path: &Path) -> Option<Config>;
      pub fn save_to(&self, path: &Path) -> std::io::Result<()>;
  }
  ```

- [ ] **Step 1: Write the failing tests** in `src/config.rs`:
  ```rust
  #[test] fn defaults_use_port_4010_and_models_subfolder() {
      let c = Config::defaults();
      assert_eq!(c.port, 4010);
      assert!(c.model_dir.ends_with("models"));
      assert_eq!((c.engine_bin, c.last_model), (None, None));
  }
  #[test] fn save_then_load_round_trips() {
      let dir = tempfile::tempdir().unwrap();
      let p = dir.path().join("nested").join("config.json");
      let c = Config { display_name: "Ada".into(), port: 5000, model_dir: dir.path().into(),
                       engine_bin: Some("x".into()), last_model: None };
      c.save_to(&p).unwrap();                       // creates parent folders
      assert_eq!(Config::load_from(&p), Some(c));
  }
  #[test] fn missing_file_is_first_run() {
      assert_eq!(Config::load_from(Path::new("does/not/exist.json")), None);
  }
  #[test] fn corrupt_file_is_first_run_and_is_kept_aside() {
      let dir = tempfile::tempdir().unwrap();
      let p = dir.path().join("config.json");
      std::fs::write(&p, b"{ not json").unwrap();
      assert_eq!(Config::load_from(&p), None);
      assert!(dir.path().join("config.json.bad").exists());
      assert!(!p.exists());
  }
  ```
- [ ] **Step 2:** Run `cargo test config::`. Expected: FAIL, `Config` not found.
- [ ] **Step 3:** Implement the interface. `save_to` writes pretty JSON to a temp file in the same folder, then renames over the target.
- [ ] **Step 4:** Run `cargo test config::`. Expected: 4 passed.
- [ ] **Step 5:** Commit: `config: per-user config file with defaults`.

### Task 3: Core state types and model scan

**Files:**
- Create: `src/core/mod.rs` (module declarations only for now), `src/core/state.rs`, `src/core/scan.rs`
- Modify: `src/main.rs` (`mod core;`)

**Interfaces:**
- Produces, in `core::state` (all `Clone, Debug, PartialEq`):
  ```rust
  pub struct Settings { pub display_name: String, pub port: u16, pub model_dir: PathBuf, pub engine_bin: Option<PathBuf> }
  pub enum EndpointState { Listening { port: u16 }, PortInUse { port: u16 } }
  pub enum EngineState { NotConfigured, Stopped, Starting { model: String }, Ready { model: String }, Failed { reason: String } }
  pub enum ModelStatus { Idle, Starting, Loaded }
  pub struct ModelEntry { pub name: String, pub path: PathBuf, pub size_bytes: u64, pub status: ModelStatus }
  pub enum SettingsField { DisplayName, Port, ModelDir, EngineBin }
  pub struct SettingsError { pub field: SettingsField, pub message: String }
  pub struct Snapshot {
      pub first_run: bool,
      pub endpoint: EndpointState,
      pub engine: EngineState,
      pub models: Vec<ModelEntry>,
      pub settings: Settings,                    // last saved values
      pub pending_port: Option<u16>,             // saved port that differs from the one in use
      pub settings_error: Option<SettingsError>, // from the last rejected save
  }
  pub enum Command {
      CompleteFirstRun { display_name: String },
      LoadModel { path: PathBuf },
      UnloadModel,
      RescanModels,
      OpenModelFolder,
      SaveSettings(Settings),
      RetryEngine,
      Shutdown,
  }
  ```
- Produces, in `core::scan`: `pub fn scan_models(dir: &Path) -> Vec<ModelEntry>` — regular files whose extension is `gguf` in any case; `name` is the file stem; `status` is `Idle`; sorted by lowercase name; missing or unreadable folder returns an empty list.

- [ ] **Step 1: Write the failing tests** in `src/core/scan.rs`:
  ```rust
  #[test] fn lists_only_gguf_files_sorted_by_name() {
      let d = tempfile::tempdir().unwrap();
      std::fs::write(d.path().join("zeta.gguf"), [0u8; 10]).unwrap();
      std::fs::write(d.path().join("Alpha.GGUF"), [0u8; 3]).unwrap();
      std::fs::write(d.path().join("notes.txt"), b"x").unwrap();
      std::fs::create_dir(d.path().join("folder.gguf")).unwrap();
      let m = scan_models(d.path());
      assert_eq!(m.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Alpha", "zeta"]);
      assert_eq!(m[1].size_bytes, 10);
      assert!(m.iter().all(|e| e.status == ModelStatus::Idle));
  }
  #[test] fn missing_folder_is_an_empty_list() {
      assert!(scan_models(Path::new("no/such/folder")).is_empty());
  }
  ```
- [ ] **Step 2:** Run `cargo test core::scan`. Expected: FAIL to compile.
- [ ] **Step 3:** Write `core/state.rs` exactly as above and implement `scan_models`.
- [ ] **Step 4:** Run `cargo test core::scan`. Expected: 2 passed.
- [ ] **Step 5:** Commit: `core: state types and model folder scan`.

### Task 4: Engine boundary

**Files:**
- Modify: `src/engine.rs`

**Interfaces:**
- Produces:
  ```rust
  pub trait Engine: Send {
      fn port(&self) -> u16;
      /// Ok(true) when /health answers 2xx; Ok(false) while still starting;
      /// Err(reason) when the process has exited.
      fn is_ready(&mut self) -> Result<bool, String>;
      fn stop(&mut self);              // kill and reap; safe to call twice
  }
  pub trait EngineFactory: Send + Sync {
      fn available(&self, bin: &Path) -> bool;
      fn start(&self, bin: &Path, model: &Path, port: u16) -> Result<Box<dyn Engine>, String>;
  }
  pub struct LlamaFactory { pub guard: Arc<crate::process::ChildGuard> }   // guard field added in Task 5
  pub fn free_port() -> std::io::Result<u16>;          // bind 127.0.0.1:0, read the port, drop
  pub fn default_bin(env_bin: Option<PathBuf>) -> PathBuf;  // env_bin, else "llama-server"
  ```
- `LlamaFactory::start` spawns without waiting. The returned engine's `is_ready` uses `Child::try_wait` to detect exit (reason: `"Engine stopped unexpectedly"`) and the existing `health_ok` probe, with connect and read timeouts of 500 ms. Its `Drop` calls `stop`.
- Remove `LlamaServer`, `wait_ready` and `llama_server_bin`; keep `server_args`, `bin_available` (used by `available`) and `health_ok`.

- [ ] **Step 1: Write the failing tests** (replace the old `spawn_server_when_installed`):
  ```rust
  #[test] fn free_port_is_bindable() {
      let p = free_port().unwrap();
      assert!(std::net::TcpListener::bind(("127.0.0.1", p)).is_ok());
  }
  #[test] fn default_bin_prefers_the_env_value() {
      assert_eq!(default_bin(Some("C:/x/llama-server.exe".into())), PathBuf::from("C:/x/llama-server.exe"));
      assert_eq!(default_bin(None), PathBuf::from("llama-server"));
  }
  #[test] fn missing_binary_is_not_available_and_does_not_start() {
      let f = LlamaFactory::for_tests();
      assert!(!f.available(Path::new("no-such-engine-binary")));
      assert!(f.start(Path::new("no-such-engine-binary"), Path::new("m.gguf"), 1).is_err());
  }
  /// Real server; skips unless $LLAMA_SERVER and $LLAMA_TEST_MODEL point at real files.
  #[test] fn real_engine_becomes_ready_then_stops() {
      let (Some(bin), Some(model)) = (std::env::var_os("LLAMA_SERVER"), std::env::var_os("LLAMA_TEST_MODEL")) else { return };
      let f = LlamaFactory::for_tests();
      let port = free_port().unwrap();
      let mut e = f.start(Path::new(&bin), Path::new(&model), port).unwrap();
      let deadline = Instant::now() + Duration::from_secs(120);
      while !e.is_ready().unwrap() { assert!(Instant::now() < deadline); std::thread::sleep(Duration::from_millis(200)); }
      e.stop();
      assert!(e.is_ready().is_err());
  }
  ```
  `LlamaFactory::for_tests()` is a `#[cfg(test)]` constructor; until Task 5 the struct has no fields.
- [ ] **Step 2:** Run `cargo test engine::`. Expected: FAIL to compile.
- [ ] **Step 3:** Implement. Update `main.rs` just enough to compile (it is rewritten in Task 8).
- [ ] **Step 4:** Run `cargo test engine::`. Expected: 5 passed (`args_carry_model_host_and_port` stays), the real-server test passing in about 10 s on this machine.
- [ ] **Step 5:** Commit: `engine: Engine/EngineFactory boundary, non-blocking start`.

### Task 5: Children die with the app

**Files:**
- Create: `src/process.rs`
- Modify: `Cargo.toml` (Windows: a Job Object binding such as `windows-sys` or `win32job`, target-gated; Linux: `libc`, target-gated), `src/engine.rs`, `src/main.rs` (`mod process;`)

**Interfaces:**
- Produces:
  ```rust
  pub struct ChildGuard { /* Windows: job handle; Linux: nothing */ }
  impl ChildGuard {
      pub fn new() -> std::io::Result<ChildGuard>;
      pub fn prepare(&self, cmd: &mut std::process::Command);         // Linux: parent-death SIGKILL via pre_exec; Windows: no-op
      pub fn adopt(&self, child: &std::process::Child) -> std::io::Result<()>;  // Windows: assign to the job; Linux: no-op
  }
  ```
  On Windows the job is created with kill-on-job-close, so every adopted child dies when the last handle to the job closes, which the OS does when the app exits for any reason.
- `LlamaFactory` gains `pub guard: Arc<ChildGuard>`; `start` calls `prepare` before spawn and `adopt` after. `for_tests()` builds its own guard.

- [ ] **Step 1: Write the failing test** in `src/process.rs`:
  ```rust
  #[test] fn adopted_child_dies_when_the_guard_is_dropped() {
      let guard = ChildGuard::new().unwrap();
      let mut cmd = if cfg!(windows) {
          let mut c = std::process::Command::new("ping"); c.args(["-n", "60", "127.0.0.1"]); c
      } else {
          let mut c = std::process::Command::new("sleep"); c.arg("60"); c
      };
      cmd.stdout(std::process::Stdio::null());
      guard.prepare(&mut cmd);
      let mut child = cmd.spawn().unwrap();
      guard.adopt(&child).unwrap();
      assert!(child.try_wait().unwrap().is_none());
      drop(guard);
      let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
      while child.try_wait().unwrap().is_none() {
          assert!(std::time::Instant::now() < deadline, "child outlived the guard");
          std::thread::sleep(std::time::Duration::from_millis(50));
      }
  }
  ```
  On Linux the guard holds nothing, so gate this test `#[cfg(windows)]`; the Linux path is exercised at the Linux checkpoint.
- [ ] **Step 2:** Run `cargo test process::`. Expected: FAIL to compile.
- [ ] **Step 3:** Implement. Check the chosen crate's current API in its docs before writing calls.
- [ ] **Step 4:** Run `cargo test process:: engine::`. Expected: all pass.
- [ ] **Step 5:** Commit: `process: tie engine child to app lifetime`.

### Task 6: Core loop and engine supervisor

**Files:**
- Create: `src/core/supervisor.rs`
- Modify: `src/core/mod.rs`

**Interfaces:**
- Consumes: `Config` (Task 2); everything in `core::state` and `scan_models` (Task 3); `Engine`, `EngineFactory`, `free_port`, `default_bin` (Task 4).
- Produces:
  ```rust
  pub struct CoreDeps {
      pub config_path: PathBuf,
      pub config: Option<Config>,                  // None = first run
      pub defaults: Config,                        // values shown on first run
      pub factory: Arc<dyn EngineFactory>,
      pub env_engine_bin: Option<PathBuf>,         // $LLAMA_SERVER
      pub startup_model: Option<PathBuf>,          // $LLAMA_TEST_MODEL
      pub endpoint: EndpointState,                 // result of binding the proxy
      pub open_folder: Arc<dyn Fn(&Path) + Send + Sync>,
      pub tick: Duration,                          // 200 ms in the app
      pub start_timeout: Duration,                 // 120 s in the app
  }
  pub struct CoreHandle { /* private */ }
  pub fn spawn(deps: CoreDeps) -> (CoreHandle, futures::channel::mpsc::UnboundedReceiver<Arc<Snapshot>>);
  impl CoreHandle {
      pub fn send(&self, cmd: Command);
      pub fn latest(&self) -> Arc<Snapshot>;
      pub fn backend_port(&self) -> Arc<std::sync::atomic::AtomicU16>;  // engine port while Ready, else 0
      pub fn shutdown(self);                       // sends Shutdown, joins the thread; engine is stopped on return
  }
  ```
- Behaviour the tests pin:
  - The loop is `recv_timeout(tick)`: a command is handled at once; a timeout polls the engine. A new snapshot is published only when it differs from the last.
  - Engine binary = `settings.engine_bin`, else `default_bin(env_engine_bin)`. If `factory.available` is false the state is `NotConfigured` and `LoadModel` / `RetryEngine` change nothing.
  - `LoadModel`: if the file does not exist → `Failed { reason: "Model file not found" }`. Otherwise stop any current engine first, start on `free_port()`, state `Starting { model: <file stem> }`. On `is_ready() == Ok(true)` → `Ready`, `backend_port` set, `last_model` saved to the config file. On `Err(r)` → `Failed { reason: r }`. After `start_timeout` → stop it, `Failed { reason: "Model took too long to start" }`.
  - While `Ready`, a poll returning `Err(r)` → `Failed { reason: r }` and `backend_port` 0.
  - `UnloadModel` → engine stopped, `Stopped`, `backend_port` 0, `last_model` cleared and saved.
  - `RetryEngine` → repeats the last `LoadModel` path, if any.
  - `models[i].status` mirrors the engine: `Starting` / `Loaded` on the matching path, else `Idle`.
  - At spawn: `startup_model`, else `config.last_model`, is loaded if the file exists; otherwise `Stopped`.
  - `CompleteFirstRun`: trimmed name must be non-empty; writes `defaults` with that name to `config_path`; `first_run` becomes false.
  - `SaveSettings` validates in this order and rejects with exactly these messages, leaving saved settings unchanged and setting `settings_error`:
    display name empty after trim → `DisplayName`, `"Enter a display name"`;
    port below 1024 → `Port`, `"Enter a port between 1024 and 65535"`;
    model folder not an existing directory → `ModelDir`, `"That folder doesn't exist"`;
    engine path set but `factory.available` false → `EngineBin`, `"That file isn't a working llama-server"`.
    On success: saved to the config file, `settings_error` cleared, models rescanned if the folder changed, `pending_port = Some(p)` when `p` differs from the port in `endpoint`, and the engine restarted on the same model if the engine path changed while Starting or Ready.
  - `RescanModels` rescans; `OpenModelFolder` creates the folder if missing, calls `open_folder`, then rescans.
  - `Shutdown` stops the engine and ends the loop.

- [ ] **Step 1: Write the test support** in `src/core/mod.rs` under `#[cfg(test)] mod tests`:
  ```rust
  /// Fake engine: ready after `polls_until_ready` polls; `exit` makes is_ready return Err.
  struct FakeFactory { available: AtomicBool, polls_until_ready: AtomicUsize, fail_start: Mutex<Option<String>>,
                       started: AtomicUsize, stopped: Arc<AtomicUsize>, exit: Arc<Mutex<Option<String>>> }
  fn harness(setup: impl FnOnce(&mut CoreDeps, &Path)) -> (CoreHandle, Arc<FakeFactory>, tempfile::TempDir);
  // defaults: config Some(port 4010, model_dir = temp/models with a.gguf and b.gguf), tick 5 ms, start_timeout 2 s,
  // endpoint Listening{4010}, factory available and ready after 2 polls
  fn wait(h: &CoreHandle, what: &str, f: impl Fn(&Snapshot) -> bool);   // polls latest() up to 3 s, panics with `what`
  fn alive(f: &FakeFactory) -> usize { f.started.load(SeqCst) - f.stopped.load(SeqCst) }
  ```
- [ ] **Step 2: Write the failing tests** (names and the assertions that matter):
  ```rust
  #[test] fn load_goes_starting_then_ready_and_remembers_the_model() {
      // send LoadModel{a.gguf}; wait Starting{model:"a"}; wait Ready{model:"a"}
      // models[0].status == Loaded; backend_port != 0; Config::load_from(path).last_model == Some(a.gguf)
  }
  #[test] fn loading_a_second_model_stops_the_first() {
      // load a → Ready; load b → Ready{model:"b"}; alive == 1; started == 2
  }
  #[test] fn load_during_starting_replaces_the_pending_engine() {
      // polls_until_ready = usize::MAX for a; load a → Starting; set polls 2; load b → Ready{"b"}; alive == 1
  }
  #[test] fn missing_binary_is_not_configured_and_load_is_ignored() {
      // available=false → NotConfigured; LoadModel → still NotConfigured; started == 0
  }
  #[test] fn start_error_is_failed_with_reason_and_retry_repeats_the_load() {
      // fail_start=Some("boom") → Failed{reason:"boom"}; clear it; RetryEngine → Ready{"a"}
  }
  #[test] fn slow_start_times_out() {
      // start_timeout 50 ms, never ready → Failed{reason:"Model took too long to start"}; alive == 0
  }
  #[test] fn engine_dying_after_ready_is_failed() {
      // Ready; exit=Some("Engine stopped unexpectedly") → Failed{that reason}; backend_port == 0
  }
  #[test] fn unload_stops_the_engine_and_forgets_the_model() {
      // Ready; UnloadModel → Stopped; alive == 0; last_model == None on disk
  }
  #[test] fn shutdown_while_starting_stops_the_engine() {
      // never ready; load → Starting; h.shutdown(); alive == 0
  }
  #[test] fn remembered_model_loads_at_startup_and_env_model_wins() {
      // config.last_model=a → Ready{"a"}; with startup_model=b as well → Ready{"b"}
  }
  #[test] fn remembered_model_that_is_gone_starts_stopped() {
      // config.last_model = temp/gone.gguf → engine == Stopped; started == 0
  }
  #[test] fn loading_a_deleted_model_fails_cleanly() {
      // delete a.gguf after spawn; LoadModel{a} → Failed{reason:"Model file not found"}; started == 0
  }
  #[test] fn first_run_completes_and_writes_the_config() {
      // config None → first_run; CompleteFirstRun{"  Ada "} → !first_run, settings.display_name == "Ada", file exists
      // CompleteFirstRun{"   "} on a fresh core → still first_run
  }
  #[test] fn save_settings_rejects_each_bad_field_with_its_message() {
      // four cases, asserting settings_error == Some(SettingsError{field, message}) exactly as listed above,
      // and that snapshot.settings is unchanged
  }
  #[test] fn changed_port_is_saved_and_reported_as_pending() {
      // SaveSettings(port 5000) → settings.port == 5000, pending_port == Some(5000), endpoint still Listening{4010}
  }
  #[test] fn changing_the_engine_path_restarts_a_running_engine() {
      // Ready{"a"}; SaveSettings(engine_bin Some(other)) → started == 2, alive == 1, Ready{"a"}
  }
  #[test] fn rescan_and_open_folder_pick_up_new_files() {
      // write c.gguf; RescanModels → 3 models; OpenModelFolder → open_folder called once with model_dir
  }
  ```
- [ ] **Step 3:** Run `cargo test core::tests`. Expected: FAIL to compile.
- [ ] **Step 4:** Implement `supervisor.rs` (the engine state machine: holds `Option<Box<dyn Engine>>`, the pending model, the start deadline) and the loop in `mod.rs`. The supervisor never sleeps; the loop's tick drives it.
- [ ] **Step 5:** Run `cargo test core::`. Expected: 19 passed (17 here, 2 from Task 3).
- [ ] **Step 6:** Commit: `core: command loop, snapshots, engine supervisor`.

### Task 7: Proxy edges

**Files:**
- Modify: `src/proxy.rs`

**Interfaces:**
- Consumes: `CoreHandle::backend_port()` (Task 6).
- Produces:
  ```rust
  pub fn bind(port: u16) -> std::io::Result<std::net::TcpListener>;                 // 127.0.0.1 only
  pub fn serve(listener: std::net::TcpListener, backend: Arc<AtomicU16>);          // blocks; run on its own thread
  ```
  For each connection, read `backend`. If 0, or the backend cannot be reached, answer and close:
  `HTTP/1.1 503 Service Unavailable`, `Content-Type: application/json`, `Connection: close`, body `{"error":{"message":"No model is loaded","type":"service_unavailable"}}`. Otherwise pipe bytes both ways as today. Remove the `Router` use and `proxy::run`; `router.rs` stays parked.

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn second_bind_on_the_same_port_is_an_error() {
      let l = bind(0).unwrap();
      assert!(bind(l.local_addr().unwrap().port()).is_err());
  }
  #[test] fn no_engine_answers_503() {
      // serve on port 0 with backend AtomicU16(0); connect, send "GET /health HTTP/1.1\r\n\r\n";
      // response starts with "HTTP/1.1 503" and contains "No model is loaded"
  }
  #[test] fn bytes_are_piped_to_the_backend_and_back() {
      // tiny TCP server that replies "pong" to "ping"; backend = its port; client gets "pong"
  }
  #[test] fn unreachable_backend_answers_503() {
      // backend = a free port nobody listens on → "HTTP/1.1 503"
  }
  ```
- [ ] **Step 2:** Run `cargo test proxy::`. Expected: FAIL to compile.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test proxy::`. Expected: 4 passed.
- [ ] **Step 5:** Commit: `proxy: bind result, shared backend port, 503 without engine`.

### Task 8: Shell — wiring, sidebar, footer

**Files:**
- Create: `src/ui/present.rs`, `src/ui/shell.rs`, `src/ui/pages/mod.rs`
- Modify: `src/ui/mod.rs`, `src/main.rs`

**Interfaces:**
- Consumes: `core::spawn`, `CoreHandle`, `Snapshot`, `Command`; `proxy::bind` / `serve`; `ui::theme`.
- Produces, in `ui::present` (pure, no gpui types):
  ```rust
  pub fn engine_status(e: &EngineState) -> (StatusKind, String);
  // NotConfigured → (Danger, "Engine not found"); Stopped → (Offline, "Stopped"); Starting → (Busy, "Starting");
  // Ready → (Ok, "Ready"); Failed → (Danger, "Failed")
  pub fn endpoint_text(e: &EndpointState) -> String;   // Listening{4010} → "127.0.0.1:4010/v1"; PortInUse{4010} → "Port 4010 is in use"
  pub fn endpoint_url(e: &EndpointState) -> Option<String>;  // Listening{4010} → Some("http://127.0.0.1:4010/v1"); PortInUse → None
  pub fn format_size(bytes: u64) -> String;            // 1_280_835_840 → "1.3 GB"; 512_000_000 → "512 MB"; 900 → "1 MB"
  pub fn loaded_model(s: &Snapshot) -> String;         // Ready/Starting → the model name; otherwise "None"
  ```
- Produces, in `ui`: `pub enum Page { Machine, Models, Settings }`; `pub struct AppView { snapshot: Arc<Snapshot>, page: Page, core: Rc<CoreHandle> /* or equivalent */, .. }`; `pub fn open(cx: &mut gpui::App, core: CoreHandle, updates: UnboundedReceiver<Arc<Snapshot>>)`.
- `main.rs` becomes: read `$LLAMA_SERVER` and `$LLAMA_TEST_MODEL`; `Config::load_from(&config_path())`; `proxy::bind(port)` → `EndpointState`; create `ChildGuard` and `LlamaFactory`; `core::spawn` with tick 200 ms and start timeout 120 s; start `proxy::serve` on a thread when bound; run the gpui app and call `ui::open`. `open_folder` opens the folder in the system file manager (`explorer` / `xdg-open`).

- [ ] **Step 1: Write the failing tests** in `src/ui/present.rs`, one assertion per mapping listed in the interface comments above (5 tests: `engine_status_maps_every_state`, `endpoint_text_for_both_states`, `endpoint_url_only_when_listening`, `format_size_examples`, `loaded_model_or_none`).
- [ ] **Step 2:** Run `cargo test ui::present`. Expected: FAIL to compile.
- [ ] **Step 3:** Implement `present.rs`. Run `cargo test ui::present`. Expected: 5 passed.
- [ ] **Step 4:** Implement `AppView`: a task spawned on the UI context reads `updates`, stores each snapshot and notifies. Rendering reads only `self.snapshot`.
- [ ] **Step 5:** Implement `shell.rs`:
  - Title bar from the library, in the sidebar colour.
  - Sidebar, 200 px: header with app mark and `LLM Mesh`; items `This machine`, `Models`, `Settings`, the current one in the selected colour.
  - Footer: status dot + word from `engine_status`; below it `endpoint_text` in monospace with a copy button that writes `endpoint_url` to the clipboard and shows a `Copied` notification. No copy button when the port is in use; the text links to Settings instead.
  - Main area: title row (page title left, page actions right) that does not scroll; scrolling content with 24 px padding. Pages are empty panels until Tasks 9 and 10.
  - Ctrl+1 / Ctrl+2 / Ctrl+3 switch pages. Every control is reachable by Tab with a visible focus ring.
- [ ] **Step 6:** Closing the window calls `CoreHandle::shutdown()` before the app quits. Use the library's or gpui's window-close hook; confirm in the sources which one fires on the title-bar close button.
- [ ] **Step 7:** Run `cargo check` (zero warnings) and `cargo run` with `LLAMA_TEST_MODEL` set. Look: footer goes `Starting` then `Ready`; copy puts `http://127.0.0.1:4010/v1` on the clipboard; Ctrl+1..3 switch pages. Close the window, then run `tasklist | findstr llama-server`. Expected: no output.
- [ ] **Step 8:** Commit: `ui: shell with sidebar, status footer, core wiring`.

### Task 9: This machine and Models pages

**Files:**
- Create: `src/ui/pages/machine.rs`, `src/ui/pages/models.rs`
- Modify: `src/ui/pages/mod.rs`, `src/ui/shell.rs`

**Interfaces:**
- Consumes: `Snapshot`, `Command`, `present::*`, `theme::*`.

- [ ] **Step 1: This machine.** Title `This machine`. Three stat tiles (white surface, 1 px border, 12 px radius; label 12 px muted, value 20 px medium): `Engine` → `engine_status` word; `Model` → `loaded_model`; `Endpoint` → `endpoint_text`. Below, a one-row table: status dot, `You`, the loaded model as a pill when there is one, status word right-aligned. When the engine is `NotConfigured`, the Engine tile shows `Engine not found` and an `Open settings` link that switches page. When `Failed`, the tile shows the reason on one line (truncated, full text in a tooltip) and a `Retry` button sending `RetryEngine`. When the port is in use, the Endpoint tile links to Settings.
- [ ] **Step 2: Models.** Title `Models`; page actions `Refresh` (`RescanModels`) and `Open folder` (`OpenModelFolder`). One row per `ModelEntry`: name, `format_size`, and on the right `Load` (`Idle`), a spinner with `Starting` (`Starting`), or `Unload` (`Loaded`). While any model is `Starting`, or the engine is `NotConfigured`, the other `Load` buttons are unavailable. Long names truncate with a tooltip; rows never wrap. Send `RescanModels` each time the page is opened.
- [ ] **Step 3: Models empty state.** When the list is empty: headline `Add your first model`, body `Put a .gguf file in <model folder path>.` with the path in monospace, and an `Open folder` button.
- [ ] **Step 4:** Run `cargo check` (zero warnings), then `cargo run` without `LLAMA_TEST_MODEL` and with `LLM_MESH_CONFIG_DIR` pointing at a scratch folder whose config names `E:\polystrata\models` as the model folder. Look: the model row shows its size; `Load` → row shows `Starting`, tiles and footer follow, then `Ready` and `Unload`; `Unload` returns to `Stopped`. Point the config at an empty folder and look at the empty state. Resize to 760 × 520: tiles wrap, nothing is cut off.
- [ ] **Step 5:** Commit: `ui: This machine and Models pages`.

### Task 10: Settings page and first run

**Files:**
- Create: `src/ui/pages/settings.rs`, `src/ui/pages/first_run.rs`
- Modify: `src/ui/pages/mod.rs`, `src/ui/mod.rs`

**Interfaces:**
- Consumes: `Snapshot.settings`, `Snapshot.settings_error`, `Snapshot.pending_port`, `Snapshot.first_run`; `Command::SaveSettings`, `Command::CompleteFirstRun`.

- [ ] **Step 1: Settings.** Title `Settings`. Fields, each a label above an input: `Display name`; `Endpoint port`; `Model folder` with a `Browse` button (native folder picker); `Engine path` with a `Browse` button (native file picker), placeholder showing the binary currently in use. One primary `Save` button, sending `SaveSettings` with the port parsed from text (unparseable text is sent as port 0 so the core's port message appears). The field named by `settings_error` shows its message beneath it in the danger colour. When `pending_port` is set, the port field shows `Applies after restart` beneath it in muted text. The form keeps the user's edits while they type; it resets to `snapshot.settings` only after a successful save.
- [ ] **Step 2: First run.** When `snapshot.first_run` is true, `AppView` renders, in place of the shell, a centred card on the background colour: `LLM Mesh` mark, a `Display name` input pre-filled with `snapshot.settings.display_name`, and a primary `Continue` button sending `CompleteFirstRun`. Continue with an empty name shows `Enter a display name` under the field and sends nothing. Enter in the field acts as Continue.
- [ ] **Step 3:** Run `cargo check` (zero warnings), then `cargo run` with `LLM_MESH_CONFIG_DIR` set to a new empty scratch folder. Look: the first-run card appears; Continue opens the dashboard; `config.json` exists in the scratch folder. In Settings: save port `80` → message under the port; save a folder that does not exist → message under the folder; save port `5000` → `Applies after restart`, footer still shows 4010; relaunch → footer shows 5000.
- [ ] **Step 4:** Commit: `ui: Settings page and first run`.

### Task 11: Milestone verification

**Files:**
- Modify: `PLAN.md`, `TODO.md`

- [ ] **Step 1:** Run `cargo check 2>&1 | grep -c "^warning"` → `0`. Run `cargo test` → all pass; record the count.
- [ ] **Step 2: Engine lifetime**, each followed by `tasklist | findstr llama-server` expecting no output: (a) load a model, wait for Ready, close the window; (b) load a model and close the window while it says Starting; (c) load a model, wait for Ready, then `taskkill /F /IM llm_mesh.exe`.
- [ ] **Step 3: Port in use.** Occupy the port (`python -m http.server 4010 --bind 127.0.0.1`), launch the app. Expected: the window opens; footer and Endpoint tile say `Port 4010 is in use` and lead to Settings.
- [ ] **Step 4: Real request.** With a model Ready, run
  `curl -s http://127.0.0.1:4010/v1/chat/completions -H "Content-Type: application/json" -d "{\"messages\":[{\"role\":\"user\",\"content\":\"Say hi\"}]}"`.
  Expected: a JSON completion. Unload the model and repeat. Expected: the 503 body from Task 7.
- [ ] **Step 5: Look at every state** at 960 × 640 and at 760 × 520, against the spec's token table: Stopped, Starting, Ready, Failed (set the engine path to a non-engine executable via config), Engine not found, empty model folder, a model with a very long file name. Fix what does not match and re-run Step 1.
- [ ] **Step 6:** Search `src/ui` for colour literals outside `theme.rs` (`rgb(`, `hsla(`, `#` followed by six hex digits). Expected: none.
- [ ] **Step 7:** Tick M1 in `PLAN.md` and its items in `TODO.md`; update the audit table rows for `engine.rs`, `proxy.rs` and `main.rs`. Commit: `M1: app core + dashboard shell`.
- [ ] **Step 8:** Report to the owner what was verified and how, with screenshots of the three pages, and anything that did not match the spec.
