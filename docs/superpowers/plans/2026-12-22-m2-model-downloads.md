# M2 Model Downloads Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A new user gets a working model from inside the app: three catalog models on the Models page, downloadable with progress, pause, resume and checksum verification, stored in a `models` folder beside the executable.

**Architecture:** The app core stays one thread that owns all state. Everything slow moves off it and reports back as messages on the core's own inbox: the engine health watcher, the engine `--version` probe, and a download worker. A downloader boundary (like the engine boundary) lets core tests use a fake. Views keep rendering snapshots and sending commands.

**Tech Stack:** Rust 2024, gpui 0.3.0 + gpui-component 1.1.0, `ureq` 2 (blocking HTTP, already a dependency), `sha2` (already a dependency), `serde`. No new heavy dependencies.

**Spec:** `docs/superpowers/specs/2026-12-22-m2-model-downloads-design.md`. The M1 design `docs/superpowers/specs/2026-12-22-ui-remake-design.md` stays in force for everything visual.

**Who builds it:** Opus 5.6 agents (owner's choice for implementation), one task at a time, each reviewed before the next.

## Global Constraints

- The app is **not** named PolyStrata. Working title: display `LLM Mesh`; per-user folder `LLM Mesh` (Windows) / `llm-mesh` (Linux); crate and executable `llm_mesh`; override variable `LLM_MESH_CONFIG_DIR`. "PolyStrata" is correct only for the engine.
- UI is gpui + `gpui-component` only. Views render snapshots and send commands: no I/O, no business logic. Presentation decisions that need no gpui go in `src/ui/present.rs` with unit tests.
- Paper tokens only: every colour, radius and size comes from `src/ui/theme.rs` / `paper.json`. No text below 12 px. At most one accent button per page; the Models page has none.
- The app runs unprivileged and never elevates.
- `cargo check` shows zero warnings and `cargo test` is green at the end of every task.
- Tests never use the internet, the user's real settings folder, or `E:\polystrata\models`. Manual runs set `LLM_MESH_CONFIG_DIR` (before Task 1 lands: `POLYSTRATA_CONFIG_DIR`) to a fresh scratch folder.
- The engine never outlives the app; two engines never run at once; a model file is listed or loadable only when complete and verified.
- A file name written to disk always comes from the catalog, never from the network. Only `https` URLs are requested by the shipped app.
- The app creates only its own default model folder; it never creates a folder the user chose.
- Windows only. Code for other systems stays compiling by reading, and is not run.
- Exact UI strings in this plan are used verbatim.

## Review Focus

Inputs the spec implies and that are most likely to bite, each pinned by a test in the task named:

1. The server ignores `Range` and answers `200` on a resume: the file must restart from zero, never be appended to (Task 7).
2. A `.part` file as long as, or longer than, the catalog size: verified as it is, or deleted and restarted; never appended to (Task 7).
3. Pausing or quitting during "Verifying": the file is neither deleted nor renamed half-way; the next start verifies again (Tasks 7 and 8).
4. The model folder disappears during a download: the row pauses with `Can't write to the model folder`, nothing is created elsewhere, and a loaded model can still be unloaded (Tasks 5 and 8).
5. The final file already exists when a download finishes: it is left untouched, the `.part` is removed, and the entry reads Downloaded (Task 7).

---

### Task 1: Working title and test file move

Mechanical. Two commits.

**Files:**
- Create: `src/app_name.rs`, `src/ui/tests.rs`
- Modify: `Cargo.toml`, `Cargo.lock`, `src/main.rs`, `src/config.rs`, `src/ui/app.rs`, `src/ui/widgets.rs`, `src/ui/mod.rs`, `AGENTS.md`, `PLAN.md`, `TODO.md`, both files under `docs/superpowers/specs/` dated before this plan, `docs/superpowers/plans/2026-12-22-m1-dashboard-shell.md`
- Rename: `installer/polystrata.nsi` → `installer/llm-mesh.nsi`

**Interfaces:**
- Produces: `app_name::{DISPLAY, DIR_WINDOWS, DIR_UNIX, CONFIG_DIR_ENV}` = `"LLM Mesh"`, `"LLM Mesh"`, `"llm-mesh"`, `"LLM_MESH_CONFIG_DIR"`. Every other use of the name in code reads these.

- [ ] **Step 1:** Add `src/app_name.rs` with the four constants. Use them for the window title, the sidebar brand, `config::app_dir`, and the override variable. Rename the package to `llm_mesh` and the gpui action namespace to `llm_mesh`.
- [ ] **Step 2:** Rename the name in the installer script and in every tracked document where it means the app. Keep "PolyStrata" where it means the engine. Add to `PLAN.md` "Decisions": the working title; models live in `models` beside the executable; the catalog is three fixed models; M8 must install per user and its uninstaller must not delete models without asking.
- [ ] **Step 3:** Run `git grep -n -i polystrata`. Expected: only lines about the engine, and the repository's own path `E:\polystrata\...`. Run `cargo check` (0 warnings) and `cargo test` (121 passed).
- [ ] **Step 4:** Commit: `rename the app to its working title`.
- [ ] **Step 5:** Move every gpui test and its harness out of `src/ui/app.rs` into `src/ui/tests.rs` (`#[cfg(test)] mod tests;` in `src/ui/mod.rs`), widening visibility with `pub(super)` only where the move needs it. No test changes. `cargo test`: 121 passed.
- [ ] **Step 6:** Commit: `ui: tests in their own file`.

---

### Task 2: The core loop never waits on the engine

**Files:**
- Modify: `src/core/mod.rs`, `src/core/supervisor.rs`, `src/core/tests.rs`, `src/engine.rs`

**Interfaces:**
- Produces: a private `enum Msg { Command(Command), .. }` as the type of the core's inbox; `CoreHandle::send(Command)` keeps its signature and wraps. The core keeps a `Sender<Msg>` to hand to workers in later tasks. The loop still ends on `Command::Shutdown` (the handle's `Drop` always sends it).
- Changes: `Engine::is_ready` is documented and implemented as never blocking.

- [ ] **Step 1: Failing tests** (`src/core/tests.rs`)
  - `the_engine_is_polled_while_commands_keep_arriving`: a thread sends `RescanModels` continuously for 2 s; a model loaded at the start still reaches `Ready` within 1 s (fake engine ready after 2 polls, tick 20 ms).
  - `a_start_that_never_gets_ready_fails_on_time_under_load`: same flood, engine never ready, start timeout 300 ms → `Failed { reason: "Model took too long to start" }` within 1 s.
- [ ] **Step 2:** Run them; expected: both fail (the loop polls only on an idle timeout).
- [ ] **Step 3:** Poll by deadline: the loop keeps `next_poll: Instant`, waits `recv_timeout(next_poll - now)`, and polls whenever `now >= next_poll`, whatever woke it. Remove `READY_POLL_TICKS`.
- [ ] **Step 4: Failing test** (`src/engine.rs`): `is_ready_returns_at_once_when_nothing_answers`: an engine built on a child that stays open (the `ping`/`sleep` pattern already in this file) and a port nobody listens on; 20 calls to `is_ready` take under 100 ms in total and return `Ok(false)`.
- [ ] **Step 5:** `LlamaEngine` gets a watcher thread, started with the engine: it probes `/health` every 200 ms until one probe succeeds or the engine is stopped, then ends. `is_ready` is `try_wait` (an exit is still `Err(exit_reason(..))`) plus reading the watcher's flag. `stop` and `Drop` tell the watcher to end and do not wait for a probe in flight.
- [ ] **Step 6:** All tests pass, including `real_engine_becomes_ready_then_stops`. That test now prints `skipped: LLAMA_SERVER and LLAMA_TEST_MODEL are not set` to stderr when it skips.
- [ ] **Step 7:** Commit: `core: poll the engine by deadline; readiness checks never block`.

---

### Task 3: The engine program is checked off the core thread

**Files:**
- Modify: `src/core/mod.rs`, `src/core/supervisor.rs`, `src/core/state.rs`, `src/core/tests.rs`

**Interfaces:**
- Produces: `Msg::Probed { bin: PathBuf, available: bool }`; the check (`EngineFactory::available`) runs on a short-lived thread and answers with that message. A result for a program that is no longer the one awaited is ignored.

Behaviour to keep, now asynchronous:
- At launch: the first snapshot is published, then the models, then the check starts. The engine state stays what it was in M1 until the answer; the automatic load of the startup or last model happens when the answer arrives (and only if the endpoint is listening and first run is over).
- `SaveSettings` whose engine program differs from the one in use (or while the state is `NotConfigured`): the other fields are validated at once and rejected at once if wrong. Otherwise the save waits for the check. Answer `false` with a custom engine set → rejected with `That file isn't a working llama-server`, nothing saved. Otherwise saved and applied as in M1. A second `SaveSettings` during the wait replaces the first.
- `SaveSettings` that does not change the engine program never starts a check and never stops a loaded model (M1's rule, kept).

- [ ] **Step 1: Failing tests** (`src/core/tests.rs`; the fake factory gains a gate that holds `available` until released)
  - `commands_are_served_while_the_engine_program_is_checked`: gate closed at launch; `RescanModels` after adding a file is reflected in a snapshot within 500 ms.
  - `the_last_model_loads_once_the_check_answers`: gate closed, `last_model` set → no engine started; open the gate → `Starting` then `Ready`.
  - `a_save_with_a_new_engine_waits_for_the_check`: gate closed → snapshot settings unchanged; gate open with `available = false` → `settings_error` on `EngineBin` with the message above, config file unchanged; with `available = true` → saved.
  - `a_later_save_replaces_one_that_is_waiting`: two saves with different engines while gated → only the second is applied, and the first answer is ignored.
- [ ] **Step 2:** Run them; expected: fail (the core blocks in `can_run`).
- [ ] **Step 3:** Implement. Existing M1 tests about saving and probing keep passing, adapted only where they assumed a synchronous answer.
- [ ] **Step 4:** Commit: `core: check the engine program off the core thread`.

---

### Task 4: Models live beside the executable

**Files:**
- Modify: `src/config.rs`, `src/main.rs`, `src/core/mod.rs`, `src/core/state.rs`, `src/core/scan.rs`, `src/core/supervisor.rs`, `src/core/tests.rs`, `src/ui/present.rs`, `src/ui/pages/settings.rs`, `src/ui/tests.rs`
- Delete: `src/models.rs` (and its `mod` line)

**Interfaces:**
- `Config.model_dir: Option<PathBuf>` with `#[serde(default)]`; `None` = the default folder. `Config.engine_bin` and `last_model` also get `#[serde(default)]`. An M1 config file (a string there) loads as `Some(path)`.
- `Settings.model_dir: Option<PathBuf>`.
- `CoreDeps.default_model_dir: PathBuf` (replaces the use of `defaults.model_dir`). `main.rs` computes it: `<folder of current_exe()>/models`, or `./models` if that cannot be read.
- `Snapshot` gains `model_dir: PathBuf` (the folder in use), `default_model_dir: PathBuf`, `default_engine_program: PathBuf`.
- `scan::same_file(a: &Path, b: &Path) -> bool`: true when both name the same file the way the file system sees it (letter case on Windows, relative against absolute). Used by `add_if_missing` and `Supervisor::model_status`.

- [ ] **Step 1: Failing tests**
  - `config.rs`: `an_m1_config_file_still_loads` (JSON with exactly the five M1 fields, `model_dir` a string → `Some`); `a_config_without_model_dir_uses_the_default` (field absent → `None`); defaults have `model_dir == None`.
  - `core/tests.rs`: `the_default_folder_is_used_and_created_when_none_is_saved`; `a_saved_folder_wins_over_the_default`; `clearing_the_folder_in_settings_returns_to_the_default` (save `model_dir: None` → snapshot `model_dir == default_model_dir`, rescanned).
  - `scan.rs`: `the_same_file_under_another_spelling_is_one_row` (`#[cfg(windows)]`: the loaded path differs from the scanned one only in case → one entry, status `Loaded`); `a_relative_and_an_absolute_path_to_one_file_match`.
  - `present.rs`: `SettingsText::of` gives an empty folder text for `None`; `to_settings` gives `None` for blank text.
  - `ui/tests.rs`: the model folder field's placeholder is `default_model_dir`; the engine field's placeholder is `default_engine_program` even while a custom engine is saved.
- [ ] **Step 2:** Run; expected: fail to compile or fail.
- [ ] **Step 3:** Implement. `save_settings` validates `Some(dir)` as before (`That folder doesn't exist`) and accepts `None`.
- [ ] **Step 4:** Commit: `models live in a folder beside the executable by default`.

---

### Task 5: An unavailable folder, and notices about the settings file

**Files:**
- Modify: `src/config.rs`, `src/main.rs`, `src/core/mod.rs`, `src/core/state.rs`, `src/core/scan.rs`, `src/core/tests.rs`, `src/ui/present.rs`, `src/ui/shell.rs`, `src/ui/widgets.rs`, `src/ui/pages/models.rs`, `src/ui/pages/first_run.rs`, `src/ui/tests.rs`

**Interfaces:**
```rust
// state.rs
pub enum FolderProblem { Missing, Unreadable, CannotCreate }
pub enum FolderState { Ready, Unavailable(FolderProblem) }
pub enum Notice { SettingsNotSaved { path: PathBuf }, SettingsSetAside { kept_as: PathBuf } }
// Snapshot gains:
pub model_folder: FolderState,
pub notices: Vec<Notice>,
pub open_folder_failed: bool,

// config.rs
pub enum Loaded { Config(Config), FirstRun, SetAside { kept_as: PathBuf } }
pub fn load_from(path: &Path) -> Loaded            // replaces the Option
// core
pub config_set_aside: Option<PathBuf>,             // CoreDeps
pub open_folder: Arc<dyn Fn(&Path) -> std::io::Result<()> + Send + Sync>,
// scan.rs
pub fn scan_models(dir: &Path) -> std::io::Result<Vec<ModelEntry>>
```

Rules:
- The default folder is created when missing; failing that → `Unavailable(CannotCreate)`. A chosen folder that does not exist → `Unavailable(Missing)`; one that cannot be listed → `Unavailable(Unreadable)`. A chosen folder is never created: not at launch, not by `OpenModelFolder`.
- While unavailable, `Snapshot.models` holds only the model in use, if any.
- `OpenModelFolder` on an unavailable folder does nothing. When the system's file manager cannot be started, `open_folder_failed` is true until the next `RescanModels` or successful open.
- `SettingsNotSaved` is present while the last write of the config file failed. `SettingsSetAside` is present from launch for the whole session, first run included.

Strings:
- Models page, in place of both lists: title `The model folder isn't available`; the folder path in the mono font; then `It doesn't exist.` / `It can't be read.` / `It couldn't be created.`; a link `Open Settings`.
- `Couldn't open the folder` beside the title-row buttons when `open_folder_failed`.
- Notice lines (shell, above the page content; and under the first-run card): `Settings could not be saved to {path}.` and `Your settings file could not be read and was kept as {path}.` Muted text with the busy-colour dot; no dismiss control.

- [ ] **Step 1: Failing tests**
  - `config.rs`: `load_from` returns `FirstRun` for a missing file and `SetAside { kept_as }` naming the `.bad` file for a corrupt one.
  - `core/tests.rs`: `a_chosen_folder_that_is_gone_is_unavailable_and_not_created` (remove the folder, `RescanModels` → `Unavailable(Missing)`, the folder still does not exist); `open_folder_does_not_create_a_chosen_folder`; `a_loaded_model_keeps_its_row_when_its_folder_is_gone` (then `UnloadModel` works); `a_failed_write_shows_a_notice_until_a_write_succeeds` (config path inside a path that is a file, then fixed); `a_set_aside_file_is_noticed_during_first_run_and_after`; `a_file_manager_that_cannot_start_is_reported`.
  - `present.rs`: the three reason sentences and both notice lines, verbatim.
  - `ui/tests.rs`: with `Unavailable(Missing)` the Models page shows the title, the path and `Open Settings`, which navigates; a loaded model's `Unload` is still there; the notice line shows in the shell and on the first-run card.
- [ ] **Step 2:** Run; expected: fail.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Look at it: run the app with a scratch config whose model folder was renamed away; screenshot the Models page at 960 × 640 and 760 × 520 and compare with the Paper tokens.
- [ ] **Step 5:** Commit: `an unavailable model folder is said, not shown as empty; notices about the settings file`.

---

### Task 6: Engine output goes to a log file

**Files:**
- Modify: `src/engine.rs`, `src/main.rs`, `src/core/mod.rs`, `src/core/state.rs`, `src/core/tests.rs`, `src/ui/pages/machine.rs`, `src/ui/tests.rs`

**Interfaces:**
- `LlamaFactory { guard, log_path: PathBuf }`; `main.rs` passes `<config::data_dir()>/logs/engine.log`.
- `Command::OpenLogFolder`; `CoreDeps.log_dir: PathBuf`. It uses the same `open_folder` function and the same failure reporting.

- [ ] **Step 1: Failing tests**
  - `engine.rs`: `engine_output_is_written_to_the_log` (start a program that prints one line and exits, as the engine; the log file holds that line); `each_start_replaces_the_log`; `a_log_that_cannot_be_created_does_not_stop_the_engine` (log path under a path that is a file → `start` still succeeds).
  - `core/tests.rs`: `open_log_folder_opens_the_log_folder` (the recorded path is `log_dir`).
  - `ui/tests.rs`: with the engine `Failed`, the Engine tile shows a quiet link `Open log folder` that sends `OpenLogFolder`; absent in every other engine state.
- [ ] **Step 2:** Run; expected: fail.
- [ ] **Step 3:** Implement: stdout and stderr both go to the file (created with its folder, truncated at each start); stdin stays null; never a pipe.
- [ ] **Step 4:** Commit: `engine: output goes to a log file the user can open`.

---

### Task 7: The downloader

Standalone module; wired into the app in Task 8 (`#[allow(dead_code)] // wired in Task 8` on its `mod` line until then).

**Files:**
- Create: `src/catalog.rs`, `src/download.rs`
- Modify: `src/main.rs` (two `mod` lines)

**Interfaces:**
```rust
// catalog.rs
pub struct Model { pub id: String, pub name: String, pub file: String, pub url: String,
                   pub size: u64, pub sha256: String /* lowercase hex */ }
pub fn builtin() -> Vec<Model>

// download.rs
pub struct Job { pub url: String, pub part: PathBuf, pub dest: PathBuf, pub size: u64, pub sha256: String }
pub enum Problem { ConnectionLost, Refused { status: u16 }, DiskFull, CannotWrite, ChecksumMismatch }
pub enum Event { Progress { done: u64 }, Verifying, Stopped, Finished, Failed(Problem) }
/// A running transfer. `stop` asks it to end and returns at once.
pub trait Transfer: Send { fn stop(&mut self); }
pub trait Downloader: Send + Sync {
    /// Starts the job on its own thread. `report` is called from that thread; its last call is
    /// exactly one of Stopped, Finished, Failed.
    fn start(&self, job: Job, report: Box<dyn Fn(Event) + Send>) -> Box<dyn Transfer>;
}
pub struct HttpDownloader { pub allow_http: bool }   // false in the app, true in tests
```

`builtin()` returns, in this order (URL = `https://huggingface.co/unsloth/<repo>/resolve/<revision>/<file>`):

| id | name | repo | revision | file | size | sha256 |
|---|---|---|---|---|---|---|
| `qwen3.5-2b` | `Qwen3.5 2B` | `Qwen3.5-2B-GGUF` | `f6d5376be1edb4d416d56da11e5397a961aca8ae` | `Qwen3.5-2B-Q4_K_M.gguf` | 1280835840 | `aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223` |
| `qwen3.5-4b` | `Qwen3.5 4B` | `Qwen3.5-4B-GGUF` | `e87f176479d0855a907a41277aca2f8ee7a09523` | `Qwen3.5-4B-Q4_K_M.gguf` | 2740937888 | `00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4` |
| `qwen3.5-9b` | `Qwen3.5 9B` | `Qwen3.5-9B-GGUF` | `3885219b6810b007914f3a7950a8d1b469d598a5` | `Qwen3.5-9B-Q4_K_M.gguf` | 5680522464 | `03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8` |

What one job does (spec, "What a download does"):
1. `part` shorter than `size` → `GET` with `Range: bytes=<len>-`. `206` → append. `200` → truncate and write from zero. Any other status → `Failed(Refused { status })`. No `part` → plain `GET`. `part` longer than `size` → delete it and start from zero. `part` exactly `size` → step 3.
2. Write as bytes arrive; `Progress` at most every 100 ms and once at the end. Connect timeout 15 s. No byte for 30 s, or the connection ending before `size` → `Failed(ConnectionLost)`, `part` kept. More bytes than `size` offered → stop at `size`.
3. `Verifying`, then SHA-256 of the whole `part`.
4. Match → if `dest` exists, delete `part` and leave `dest` untouched; else rename `part` to `dest`. Then `Finished`. No match → delete `part`, `Failed(ChecksumMismatch)`.
- `stop` → the worker ends at the next chunk (also between hash blocks), keeps `part`, reports `Stopped`.
- Write errors: out of space → `DiskFull`; anything else, including a missing folder → `CannotWrite`. The folder is never created.
- `allow_http == false`: an `http` URL, or a redirect to one, is `Failed(Refused { status: 0 })` without a request body being read. The `User-Agent` is `llm-mesh/<crate version>`.

- [ ] **Step 1:** Before writing code, look up `ureq` 2.12 in Context7: timeouts, redirects (is `Range` kept across a redirect; is there an https-only switch), and reading a body with a stop check. Note what you found in the report.
- [ ] **Step 2: Test server and failing tests** (`download.rs`, a `TcpListener` on `127.0.0.1:0` in a thread that serves a byte vector with a scripted behaviour; `allow_http: true`)
  - `a_fresh_download_is_verified_and_renamed`
  - `a_resume_continues_from_the_part_file` (the server records the `Range` header it got: `bytes=<len>-`; the result is byte-identical)
  - `a_server_that_ignores_the_range_restarts_the_file` (answers `200` with the whole body → the final file is correct, not longer)
  - `a_redirect_is_followed_and_keeps_the_range` (`302` to a second path)
  - `a_cut_connection_keeps_the_part_file` → `Failed(ConnectionLost)`; a second job then completes
  - `wrong_bytes_are_rejected_and_deleted` → `Failed(ChecksumMismatch)`, neither `part` nor `dest` exists
  - `a_full_size_part_is_verified_without_a_request` (the server counts requests: 0)
  - `an_oversized_part_is_deleted_and_started_again`
  - `an_existing_final_file_is_left_alone` (same name, other bytes → untouched; `part` gone; `Finished`)
  - `stop_keeps_the_part_and_reports_stopped` (a server that trickles; `stop` → `Stopped` within 2 s)
  - `stop_during_verifying_keeps_the_part` (a full-size `part` whose hash matches; `stop` as soon as `Verifying` is reported, with the hashing slowed by a test-only hook if needed → `Stopped`, `part` still exists, `dest` does not)
  - `a_missing_folder_is_cannot_write_and_is_not_created`
  - `a_refusal_carries_its_status` (`404` → `Refused { status: 404 }`)
  - `plain_http_is_refused_by_the_app` (`allow_http: false` against the test server → `Refused { status: 0 }`, zero requests)
  - `catalog.rs`: `the_catalog_is_three_pinned_https_files` (ids, order, sizes, 64-hex checksums, URLs start with `https://huggingface.co/unsloth/` and contain the revision).
- [ ] **Step 3:** Run; expected: fail.
- [ ] **Step 4:** Implement `HttpDownloader`.
- [ ] **Step 5:** All tests pass with no network access; the whole suite still takes seconds.
- [ ] **Step 6:** Commit: `download: resumable, verified transfers`.

---

### Task 8: Downloads in the app core

**Files:**
- Modify: `src/core/mod.rs`, `src/core/state.rs`, `src/core/tests.rs`, `src/main.rs`
- Create: `src/core/downloads.rs`

**Interfaces:**
```rust
// state.rs
pub enum DownloadState {
    Available,
    Downloading { done: u64, bytes_per_sec: u64 },
    Paused { done: u64, reason: Option<Problem> },   // download::Problem, re-exported
    Verifying,
    Downloaded,
    Failed { reason: Problem },
}
pub struct CatalogEntry { pub id: String, pub name: String, pub size_bytes: u64, pub state: DownloadState }
// Snapshot gains:
pub catalog: Vec<CatalogEntry>,
// Command gains:
StartDownload { id: String }, PauseDownload { id: String }, DiscardDownload { id: String },
// CoreDeps gains:
pub catalog: Vec<catalog::Model>,
pub downloader: Arc<dyn Downloader>,
```
`main.rs` passes `catalog::builtin()` and `HttpDownloader { allow_http: false }`.

Rules:
- State of an entry, in this order: its final file is in the model folder (same name, the file system's way) → `Downloaded`; a transfer is running → `Downloading` or `Verifying`; `<file>.part` is in the folder → `Paused { done: its length, reason: the last problem of this entry, if any }`; a last problem with no part file → `Failed`; else `Available`. Recomputed at launch and on every rescan. The catalog is empty while the folder is unavailable.
- One transfer at a time. `StartDownload` is ignored while any transfer is running, verifying or still ending, when the entry is `Downloaded`, or when the folder is unavailable. It clears the entry's last problem.
- `PauseDownload` calls `stop`; the entry reads `Paused` at once. Until the worker has reported its end, no transfer starts and no part file is deleted; a `StartDownload` or `DiscardDownload` received meanwhile is applied when the report arrives (the latest request wins).
- `DiscardDownload` deletes the part file and the entry's last problem; ignored for a running transfer.
- `Failed(problem)` from the worker: remembered as the entry's last problem. `Finished`: rescan.
- Speed is the average over about the last 2 s of progress.
- `SaveSettings` that changes the folder in use while a transfer is running, verifying or ending is rejected: `SettingsField::ModelDir`, `A download is running. Pause it first.`
- Shutdown calls `stop` and does not wait for the worker.
- Downloads never touch the engine, and the engine never touches downloads.

- [ ] **Step 1: Failing tests** (`core/tests.rs`, with a fake `Downloader` whose transfers the test drives by sending events, and which records starts and stops)
  - `the_catalog_starts_available`; `a_part_file_at_launch_is_paused_at_its_size`; `a_final_file_at_launch_is_downloaded`
  - `progress_reaches_the_snapshot_with_a_speed`
  - `finishing_lists_the_model_and_marks_it_downloaded` (the fake creates the final file, then reports `Finished`)
  - `only_one_download_runs` (a second `StartDownload` is ignored; the fake saw one start)
  - `pause_then_resume_waits_for_the_worker_to_end` (pause, `StartDownload` → no second start until `Stopped` is reported, then exactly one)
  - `discard_right_after_pause_deletes_once_the_worker_ended`
  - `a_lost_connection_is_paused_with_its_reason`; `a_checksum_mismatch_is_failed_and_can_be_downloaded_again`
  - `the_folder_going_away_pauses_with_cannot_write` (the fake reports `Failed(CannotWrite)`; the folder is not created; an engine that was `Ready` stays `Ready` and can be unloaded)
  - `changing_the_folder_is_refused_while_downloading` (and accepted after pausing and the worker's end; the part file stays in the old folder)
  - `quitting_stops_the_download_without_waiting` (a fake whose worker never reports; shutdown returns within the shutdown timeout and `stop` was called)
  - `a_download_does_not_disturb_a_loaded_model` (engine `Ready` throughout; no engine start or stop caused)
  - `nothing_downloads_into_an_unavailable_folder`
- [ ] **Step 2:** Run; expected: fail.
- [ ] **Step 3:** Implement in `src/core/downloads.rs`, driven from the core loop; worker events arrive as `Msg::Download(..)`.
- [ ] **Step 4:** Commit: `core: catalog and downloads`.

---

### Task 9: The catalog on the Models page

**Files:**
- Modify: `src/ui/pages/models.rs`, `src/ui/present.rs`, `src/ui/widgets.rs`, `src/ui/theme.rs`, `src/ui/tests.rs`

**Interfaces:**
- Consumes: `Snapshot.catalog`, `DownloadState`, the three download commands.
- Produces (in `present.rs`, unit-tested): what a catalog row shows and offers, as data:
  `catalog_row(entry, any_transfer_active: bool) -> CatalogRow { text: String, bar: Option<f32>, spinner: bool, buttons: Vec<(RowButton, bool /* available */)> }` with `RowButton::{Download, Pause, Resume, Discard}`; `problem_text(&Problem) -> String`; `format_speed(bytes_per_sec) -> String`.

Layout (spec, "Models page"): the title row keeps `Refresh` and `Open folder`. A section label `Available to download`, a panel with the catalog rows in catalog order; a section label `On this machine`, the M1 panel with the local rows or the empty state. Section labels: secondary size, muted colour.

Row text and controls:

| State | Text | Bar | Buttons |
|---|---|---|---|
| Available | `1.3 GB` (the size) | no | `Download` |
| Downloading | `412 MB of 1.3 GB · 8.2 MB/s` | yes | `Pause` |
| Paused, no reason | `Paused · 412 MB of 1.3 GB` | yes | `Resume`, `Discard` |
| Paused, reason | `Connection lost · 412 MB of 1.3 GB` | yes | `Resume`, `Discard` |
| Verifying | `Verifying` with the spinner | no | none |
| Downloaded | `Downloaded` | no | none |
| Failed | the reason | no | `Download` |

Reasons: `Connection lost`; `The server refused the download ({status})`; `Not enough disk space`; `Can't write to the model folder`; `The file was damaged and has been removed`.

- `Download` and `Resume` are unavailable on every row while any entry is `Downloading` or `Verifying`.
- All row buttons are quiet. The bar uses the accent colour on the border colour, from `theme.rs`; `gpui-component` has a progress element to build on.
- The empty state of the local list reads `Download a model above, or put a .gguf file in {folder}.` and its `Open folder` button becomes quiet. The Models page has no accent button.
- At the minimum window size the bar shrinks first, then the speed is dropped from the text; names truncate with a tooltip as in M1.
- Each row button has one element id per row and control, so focus stays put when the state changes.

- [ ] **Step 1: Failing tests**
  - `present.rs`: one test per row of the table (text, bar fraction, buttons and their availability), the five reasons verbatim, `format_speed` (`8.2 MB/s`, `640 KB/s`, `0 KB/s`), the new empty-state sentence.
  - `ui/tests.rs`: the page shows both section labels and three catalog rows in order; `Download` sends `StartDownload { id }`; `Pause`, `Resume`, `Discard` send their commands; while one entry downloads the other rows' `Download` is disabled; a `Downloaded` entry has no button; the page has no accent button in any state.
- [ ] **Step 2:** Run; expected: fail.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Look at it: with a scratch config and scratch model folder, bring each row state on screen (a real download of the 2B model, paused part-way, covers Downloading and Paused; do not let it finish in this task) and screenshot at 960 × 640 and 760 × 520. Check tokens, truncation, and that nothing is clipped.
- [ ] **Step 5:** Commit: `ui: the download catalog on the Models page`.

---

### Task 10: M1 follow-ups in the UI

**Files:**
- Modify: `src/ui/pages/models.rs`, `src/ui/pages/settings.rs`, `src/ui/present.rs`, `src/ui/widgets.rs`, `src/ui/tests.rs`, `src/core/mod.rs`, `src/core/state.rs`, `src/core/tests.rs`

One small commit per item, each with its test first:

- [ ] **Double click.** The second click of a double click on a model row's button, local or catalog, does nothing. Test: a click with count 2 on `Load` sends nothing; a single click still sends `LoadModel`.
- [ ] **A Settings error goes when its field is edited.** New `Command::ClearSettingsError`; the form sends it when the text of the field that carries the error changes. Tests: core clears it; the view sends it only for that field.
- [ ] **Text typed during a save is kept.** When the saved settings change, a field is refilled only if its text is still what was last filled or sent. Test: type in one field while a save of another is in flight; the typed text survives the next snapshot.
- [ ] **A long path breaks at separators.** In the empty state and the unavailable message, a path that does not fit breaks after a `\` or `/`, never after the drive letter alone. Test in `present.rs` on the break opportunities; then look at it at 760 × 520.
- [ ] **The focus ring on the last row is not clipped.** Look at it (Tab to the last local row and the last catalog row) before and after; screenshot.
- [ ] Final: `cargo check` 0 warnings, `cargo test` green. Commit messages name the item.

---

### Task 11: Milestone verification

**Files:**
- Modify: `PLAN.md`, `TODO.md`

No product code. A step that cannot be done is reported NOT VERIFIED, never as a pass. Screenshots only with the coordinator's script (it paints the app's own window; never capture the screen). Use a fresh scratch settings folder and a scratch model folder; never write into `E:\polystrata\models`. Stop only processes you started, by process id.

- [ ] **Step 1:** `cargo check` (0 warnings), `cargo test`, `cargo build --release`.
- [ ] **Step 2:** The spec's "How it is checked", steps 1 to 8, on the release build, recording for each the command or action, what was seen, and a screenshot where there is something to see. For step 3, compute the SHA-256 of the downloaded file yourself and compare it with the catalog's. For step 5, cut the connection by blocking the download host for the test process only if that can be done without elevation; otherwise report the step NOT VERIFIED and say what the automated tests cover instead.
- [ ] **Step 3:** M1's guarantees again on this build: no `llama-server` after closing while Ready, while Starting, and after a forced kill by process id; no console window for the app or the engine.
- [ ] **Step 4:** Confirm the log file exists after an engine start and that `Open log folder` appears after a failed load (load a file that is not a model).
- [ ] **Step 5:** Update `PLAN.md` (audit rows for `core/`, `engine.rs`, `config.rs`, the new `download.rs` and `catalog.rs`, `ui/`; M2's status with what was verified by hand and what only by tests; tick M2 only if steps 1 to 4 passed) and `TODO.md` (close the M2 entry conditions that were done; list what is left with its milestone).
- [ ] **Step 6:** Commit: `M2: model downloads` if ticked, else `docs: M2 status`.
