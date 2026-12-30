# LLM Mesh on a server — implementation plan

> **For agentic workers:** the code of tasks 1 to 10 is written by `omp`, one task per run, with a brief made from that task,
> "Global constraints" and "Review focus" (skill `omp-delegate`). Claude Opus reads each diff, runs the checks and commits.
> Task 11 is Claude's, with a fresh Opus reviewer over the whole branch. Steps use checkboxes.

**Goal:** `llm-mesh-server`, a second program without anything graphical, that runs on Linux and Windows servers, is steered
by commands, updates itself when it starts and can listen on the LAN with a key.

**Architecture:** the package becomes a library with two thin programs; the feature `window` holds all that is graphical.
`src/server/` runs `machine::start`, sends `Command`s and reads `Snapshot`s like the window does, and gives the text that a
client prints. The endpoint learns to listen on the LAN; `src/update/` learns which program it is for.

**Tech stack:** Rust 1.100.0, edition 2024. New: `windows-service` 0.8, `rpassword` 7, `tar` 0.4, tokio's `signal`.

**Spec:** `docs/superpowers/specs/2026-12-29-server-cli-design.md`. Its texts, numbers and rules hold where this plan is
silent. Read both.

## Global constraints

- Read `AGENTS.md` first. Do not change it. View code draws snapshots and sends commands, no I/O and no logic.
- English everywhere, plain and short. The spec's texts word for word.
- No invitation, network code, key, prompt, answer or friend's address in a log, an error, a `Debug` output or a test's
  output. Nothing that travels between machines holds the app's name, and the protocols do not change.
- Without the feature `window` nothing graphical is built in.
- The window's program behaves as before but for what a task says. `--self-check`, `--updated-from`, `--update-failed`
  keep working.
- `CARGO_TARGET_DIR=E:/LLMMesh/target/cli-mode`, `cargo +1.100.0`, `-j 6`, below-normal priority, one cargo at a time.
  Never `cargo fmt`.
- Each task ends with these four, without a warning or a failure (`TODO.md` names tests that fail now and then):
  `cargo +1.100.0 check -j 6 --workspace --all-targets`,
  `cargo +1.100.0 check -j 6 -p llm_mesh --no-default-features --lib --bins`,
  `cargo +1.100.0 test -j 6 --workspace`, and the task's own tests.
- Tests use temporary settings folders, free ports, `127.0.0.1` and no other network. Never `%APPDATA%\LLM Mesh`, port 4010
  or port 1234. No service, firewall rule or registry key is made on this PC: such tests are `#[ignore]`d with the reason.
- No warning, no `unwrap` outside tests where it can fail, comments in the style of the file around them.
- Tests first: written, seen to fail, then made to pass.

## Review focus

1. Somebody pastes an invitation as an argument, in the wrong place, or with a typo in the command: refused, never repeated
   (task 4).
2. An invitation with blanks, quotes, a line break or a Windows line end, pasted or from a file with a byte order mark:
   accepted as in the window (task 6).
3. The output goes into a pipe that is closed early (`status | head -1`): the client ends quietly, the server does not
   notice (task 6).
4. A copy that crashed left `control.sock` or `control.json`: a client says that no server runs, at once (task 5).
5. A LAN client keeps its connection open over `lan off` or `new-key`: no further answer (task 2).

---

### Task 1: a library, two programs

**Files:** create `src/lib.rs`, `src/window.rs`, `src/clock.rs`, `src/server/mod.rs`, `src/bin/llm-mesh-server.rs`,
`package/server.rc`; modify `src/main.rs`, `Cargo.toml`, `Cargo.lock`, `build.rs`.

**Produces:**
```rust
// lib.rs: all modules private; `ui` and `window` only with the feature `window`
#[cfg(feature = "window")] pub fn run_window();
pub fn run_server() -> std::process::ExitCode;
// clock.rs
pub fn local_time() -> TimeOfDay;
```

- [x] `Cargo.toml`: `default-run = "llm_mesh"`; `[lib] name = "llm_mesh_app"`; `[[bin]] llm_mesh` (`src/main.rs`,
      `required-features = ["window"]`) and `llm-mesh-server`; `default = ["window"]`; `window` turns on `gpui`, `gpui_platform`,
      `gpui-component`, `gpui-kit-assets`, `notify-rust`, `raw-window-handle`, `wayland-client`, `wayland-protocols`, all optional.
- [x] `main.rs` keeps the `windows_subsystem` line and calls `run_window()`; its body moves to `window.rs` unchanged.
- [x] The server program knows `--self-check` and `version`, both printing `Version::running()`; anything else ends with 2.
- [x] `build.rs` gives each program its own resource (`embed_resource::compile_for`): `server.rc` says "LLM Mesh server" and
      `llm-mesh-server.exe`, same icon. The C++ runtime check stays.
- [x] What only the window uses is dead code without it: put it behind the feature, or `allow(dead_code)` on that item with
      `cfg_attr(not(feature = "window"), …)`. Never on a whole module. *(For now one line in `lib.rs` for all, because nothing
      of the server reaches the core yet; task 6 takes it away.)*
- [x] Test `tests/server_program.rs`: `the_server_says_its_version` runs `env!("CARGO_BIN_EXE_llm-mesh-server")` with each;
      code 0 and `CARGO_PKG_VERSION` on standard output. `an_unknown_argument_is_not_repeated`: `xyzzy-secret` gives code 2, and
      neither output has it.
- [x] `cargo tree -p llm_mesh --no-default-features -e normal` names no `gpui`, `wayland`, `xkbcommon`, `x11`.
- [x] Commit "A library and two programs, one without a window".

### Task 2: the endpoint on the LAN

**Files:** create `src/proxy/lan.rs`, `src/proxy/tests/lan.rs`; modify `src/proxy/{contract,server,origin,mod}.rs`,
`src/machine.rs`, the `Endpoint` fakes in tests.

**Produces:**
```rust
// lan.rs
#[derive(Clone, PartialEq, Eq)] pub struct LanKey(..);     // Debug writes "…"
impl LanKey { pub fn new() -> io::Result<Self>; pub fn parse(text: &str) -> Option<Self>; pub fn reveal(&self) -> &str }
#[derive(Clone, Default)] pub struct LanCell(..);          // shared by core and proxy
impl LanCell { pub fn set(&self, key: Option<LanKey>); pub fn lets_in(&self, headers: &HeaderMap) -> bool }
// contract.rs, in trait Endpoint, beside open(port), which stays as it is
fn open_lan(&self, port: u16) -> Result<(), PortProblem>;  // returns once it listens, or once all is as before
fn close_lan(&self);                                       // returns once only 127.0.0.1 listens
// server.rs
Wiring { .., lan: LanCell }   Limits { .., lan_connections: 48 }
```

- [x] `LanKey`: `sk-` and 64 lower-case hex digits from `getrandom`. `lets_in`: `None` in the cell lets nobody in;
      `Authorization: Bearer <key>` (scheme in any case) or `x-api-key`; each at most once; compared by SHA-256 of both
      sides without an early end.
- [x] Linux: `open_lan` closes the narrow listener, waits for the proxy's word, binds `0.0.0.0`, and binds the narrow one
      again if that fails. Windows: the narrow one stays, a second listener on `0.0.0.0` comes beside it. The proxy accepts
      from both. A later `open(port)` for another port replaces all; the core calls `open_lan` again.
- [x] A connection is the LAN's if its other end's address is not a loopback one (an IPv4 one written as IPv6 counts as
      IPv4). It goes into the request's extensions. `who_may_call` asks `LanCell` for each such request, before anything of
      its body is read: 401, `WWW-Authenticate: Bearer`, error code `invalid_api_key`, "This endpoint needs its key.",
      connection closed. `OPTIONS` passes. With the key any `Host` and `Origin`; the origin is echoed.
- [x] Tests, playing the LAN over an address of this computer that is not loopback, or by an inner function that takes the
      peer's address where there is none: no key, wrong key, key of another length, twice → 401 on `/health`, `/v1/models`,
      `/v1/chat/completions`; right key in both headers → 200; foreign `Host` and `Origin` with it → 200; `OPTIONS` without →
      204; `127.0.0.1` without a key as before, with a foreign `Host` 403 as before; neither header reaches an engine or a
      member; 48 LAN connections open and one from `127.0.0.1` still answered; **an open connection gets 401 after the cell
      is set to `None` and to a new key, while an answer that runs arrives whole**; port taken → error, and `127.0.0.1` answers.
- [x] Commit "The endpoint can listen on the LAN, with a key".

### Task 3: the core's part

**Files:** create `src/core/lan.rs`, `src/core/tests/lan.rs`; modify `src/config.rs`, `src/core/{mod,state}.rs`,
`src/core/network.rs` if needed, `src/proxy/gate.rs`, `src/machine.rs`, tests that build `Config`, `CoreDeps`, `Snapshot`.

**Consumes:** `LanKey`, `LanCell`, `Endpoint::{open_lan, close_lan}`.

**Produces:**
```rust
// config.rs
Config { .., #[serde(default)] pub lan: bool }
// state.rs
pub struct LanView { pub on: bool, pub key: Option<Hidden>, pub problem: Option<LanProblem> }  // Snapshot.lan
pub enum LanProblem { Port(PortProblem), KeyNotSaved }
Command::SetLan(bool), Command::NewLanKey, Command::FinishUp
// core/mod.rs
impl CoreHandle { pub fn ask(&self, cmd: Command) -> Arc<Snapshot> }   // the snapshot once cmd has been dealt with
// gate.rs
impl Gate { pub fn close(&self); pub fn in_progress(&self) -> usize }
// machine.rs
Outside { .., pub gate: Gate }
```

- [x] `lan-key.json` (`{"key":"sk-…"}`) through `private_file::{Contents, Store}`. The first `SetLan(true)` makes the key;
      saved first, then the cell, then the port, then `config.lan`. Not saved: the LAN stays closed, `KeyNotSaved`.
- [x] At the start with `lan` on: the same, and a failure leaves `127.0.0.1` listening and `problem` set; `config.lan` stays on.
- [x] A change of the port with the LAN on opens the LAN at the new one.
- [x] `on` is true only while the LAN is really open. `SetLan(false)` keeps the key, empties the cell, closes the LAN.
- [x] `FinishUp`: `own.set_leaving(true)` and `gate.close()`; an update that waits is cancelled first and does not open the
      gate again.
- [x] `ask` uses a message of its own behind the command, not a field of `Command`. If the core has ended it returns the
      last snapshot.
- [x] Tests: old `config.json` without `lan` reads as off; each order above with the fakes; the key is the same after off and
      on and after a new start; `NewLanKey` changes it and the file; the key is in no `Debug` of `Snapshot` or `Command`; during
      first run nothing happens; `ask(JoinNetwork)` with a wrong code has `join_error` in what it returns.
- [x] Commit "The core opens the LAN, keeps its key and finishes up".

### Task 4: arguments, settings folder, one at a time

**Files:** create `src/server/args.rs`, `src/server/folder.rs`; modify `src/server/mod.rs`, `src/instance.rs`,
`src/window.rs`, `src/ui/no_window.rs`, `Cargo.toml` (`windows-sys` features).

**Produces:**
```rust
// args.rs
pub struct Asked { pub config_dir: Option<PathBuf>, pub what: What }
pub enum What { Run, ServiceRun { user: Option<String> }, Install, Remove, Version, SelfCheck, Help, Tell(Order) }
pub enum Order { Status, Stop, Networks, Create { name }, Join { name: Option<String>, file: Option<PathBuf> }, Leave { name },
    Invite { name }, Engines, AddEngine { address, key: KeyFrom }, RemoveEngine { address }, EngineKey { address, key: KeyFrom },
    SetName(..), SetPort(u16), SetSwitch(Switch, bool), Lan(bool), LanKey, NewLanKey }
pub enum KeyFrom { None, Asked, File(PathBuf) }      pub enum Switch { Sharing, RouterPort, Overflow, Updates }
pub fn parse(args: impl Iterator<Item = OsString>) -> Result<Asked, Wrong>;   // Wrong: a &'static str, so it can repeat nothing
// folder.rs
pub fn of(asked: Option<PathBuf>, program: &Path) -> PathBuf;
pub fn make_ready(dir: &Path) -> Result<(), String>;    // made private, written to once, each settings file readable and sound
// instance.rs
pub enum Holder { Window, Server }
pub fn start_server(dir: &Path, wait: Duration) -> Result<Instance, Holder>;
Start::ServerRuns                                      // new, for the window
```

- [x] `parse` as in the spec's table; no argument is `Run`; `--config-dir` anywhere; `help` prints that table.
- [x] Tests of `parse`: every line of the table; a missing, a surplus and an unknown argument for each; port 0, 1023, 65536;
      an invitation after `join`, `network`, nothing and `--name` leaves no trace in what is printed (run the real program too).
      `join <text>` gets the spec's sentence.
- [x] `of`: option, then `LLM_MESH_CONFIG_DIR`, then `config` beside `program`.
- [x] `make_ready`: 0700 on Linux; on Windows a folder that it makes gets a protected list of rights (this user,
      administrators, SYSTEM, inherited by what is in it). Then `config.json`, `networks.json`, `engine-keys.json`,
      `lan-key.json`, `friends.json`, `friend-names.json`: one that is there and cannot be read or understood is named, and stays
      byte for byte. Tests for each, also for a file in place of the folder, and that the rights on Windows are only these three.
- [x] `app.pid` says `<id> server` for a server. A window that finds that ends after the message box or notification "The
      server is using these settings. Stop it first, with: llm-mesh-server stop". Two windows as before; an older window's file
      as before. The server waits 10 s, then ends with 1 and the sentence for that `Holder`.
- [x] Commit "Server: arguments, its settings folder, and one copy at a time".

### Task 5: the way in

**Files:** create `src/server/control.rs`, `src/server/control/{unix,windows}.rs`; modify `Cargo.toml`.

**Consumes:** `Order` of task 4.

**Produces:**
```rust
#[derive(Serialize, Deserialize)] pub enum Request { Status, Stop, Networks, Create { name: Secret }, Join { name: Option<Secret>, text: Secret }, .. }
    // Order with files and typed secrets filled in; `Secret` hides itself in Debug
#[derive(Serialize, Deserialize)] pub struct Reply { pub code: u8, pub out: String, pub err: String }   // Debug: the code only
pub trait Answer: Send + Sync + 'static { fn answer(&self, request: Request) -> Reply; }
pub fn listen(dir: &Path, user: Option<&str>, answer: Arc<dyn Answer>) -> io::Result<Listening>;   // Drop closes and removes
pub fn send(dir: &Path, request: &Request, within: Duration) -> Result<Reply, NotSent>;
pub enum NotSent { NobodyThere, NotAllowed, NoAnswer }
```

- [x] Linux: `control.sock`, 0600, through `/proc/self/fd`, as `src/instance/socket.rs` does. A left-over one is replaced.
- [x] Windows: tokio's named pipe, name `llm-mesh-` and 32 random hex digits in `control.json` (written whole, then
      renamed), `first_pipe_instance`, `reject_remote_clients`, rights by SDDL for SYSTEM, administrators, this user and `user`
      (a SID). The next instance is made before the present one is served.
- [x] One JSON line each way, at most 64 KB; 10 s for the client's; each connection on a thread or task of its own.
- [x] Tests: there and back; a second client during a slow first; one that says nothing, one that sends 65 KB, one that sends
      no JSON, one that leaves: the next is answered; left-over socket or `control.json` → `NobodyThere` in under 2 s; a folder
      with a path of 200 characters; mode 0600; on Windows the rights read back; `Debug` of every `Request` and of `Reply`
      with `sekret` in each field does not have it.
- [x] Commit "Server: a way in for commands, for its own account only".

### Task 6: the server runs and answers

**Files:** create `src/server/{run,answer,texts,stop,ask}.rs`, `src/server/tests.rs`; modify `src/server/mod.rs`,
`src/whole_machines.rs` (open its helpers to the server's tests), `Cargo.toml` (tokio `signal`, `rpassword`).

**Consumes:** all of tasks 3 to 5, `machine::start`.

**Produces:**
```rust
pub struct Steering { .. }                       // impl Answer; holds what stage it is in, the CoreHandle, a lock for changes
pub enum Stage { Starting(&'static str), Running, Stopping }
pub fn status(snapshot: &Snapshot) -> String;    // texts.rs; pure
pub fn run(asked_dir: Option<PathBuf>, stop: StopSignal) -> Ended;
#[derive(Clone)] pub struct StopSignal;          // ask(), ask_again(), is_asked(), wait(Duration) -> bool
pub enum Ended { Well, Failed, HandOver }        // HandOver: task 8
```

- [x] First run is completed at once with `COMPUTERNAME` or `gethostname`, else `server`.
- [x] Status, for example (columns by the longest name; "none" where a list is empty; no address of a machine):
```
Server     attic, version 0.3.0
Endpoint   http://127.0.0.1:4010/v1, and on the LAN with its key
Network    online, answering for its networks
Networks   Friends (3 machines)
Machines   Ben        ready       qwen3:8b
           Carla      offline
Engines    http://127.0.0.1:11434   Ollama   qwen3:8b (loaded), llama3 (not loaded)
Requests   1 running, 0 waiting
Update     Version 0.4.0 is available. It is installed at the next start.
```
- [x] Each `Request` as in the spec, by `CoreHandle::ask` and then the snapshot, under one lock for those that change
      something. Settings are sent as the latest `Settings` with one field changed. `engine list` looks for engines for 3 s;
      `engine add` waits until `adding_engine` is false, 5 s at most. `create` and `invite` wait up to 20 s for `way`, then
      close the invitation in the core. Each error of the snapshot (`JoinError`, `EngineError`, `SettingsError`, `LanProblem`,
      `Notice` of a file not saved) has a sentence and code 1.
- [x] `lan on` prints the address of the interface that leads out (a UDP socket connected to `192.0.2.1`, nothing sent), the
      key, and "The computer's firewall may have to let port 4010 in."
- [x] The client reads secrets: hidden on a terminal, else standard input to its end, or the file; at most 64 KB; a byte
      order mark, blanks and line ends around it go. A closed output pipe ends it quietly.
- [x] Endpoint not open: `SaveSettings` with the same settings every 30 s. Node `Failed`: `RetryNetwork` every 60 s. Both
      under the same lock.
- [x] Stop: SIGTERM, SIGINT; on Windows Ctrl+C, Ctrl+Break, close, logoff, shutdown. `FinishUp`, then `gate.in_progress()` until 0, 120 s or
      a second signal, then the core's end. The log says how many were cut off. `stop` answers once the core has ended, and
      only then the control channel closes.
- [x] The log lines of the spec, by `update::log`, each only when something changes.
- [x] Tests in-process with fakes of `whole_machines`: each request, well and refused; two networks of one name by `#2`; the
      stop with an answer that streams (arrives whole, a new request gets 503, `status` says 1) and with one that never ends (a
      limit of 1 s in the test); invitations with quotes, blanks, `\r\n`, a byte order mark. Two servers meet over
      `test-net`, one asks the other. All output of the log during them has none of the codes and keys.
- [x] Tests of the real program: start, `status`, `set name`, `set port`, `lan on`, `lan key`, a second `run` (code 1), the client without a server
      (code 3), `status` into a closed pipe, `stop`, SIGTERM on Linux. Never a network.
- [x] The `allow(dead_code)` at the top of `lib.rs` goes; what only the window uses gets its own.
- [x] Commit "Server: runs, answers commands and stops without cutting answers off".

### Task 7: updates for either program

**Files:** modify `src/update/{mod,release,package,replace,work,fetch,restart}.rs`, `src/window.rs`, `Cargo.toml` (`tar`).

**Produces:**
```rust
#[derive(Clone, Copy)] pub enum Program { Window, Server }
impl Program { pub fn is_offered(self) -> bool }              // Window: Windows x64. Server: Windows and Linux x64
pub fn asset_name(program: Program, version: Version) -> String;
pub fn newer(json: &[u8], running: Version, program: Program) -> Option<Release>;
pub fn open(archive: &[u8], release: &Release, program: Program) -> Result<Package, BadPackage>;
impl Place { pub fn go_back(&self) -> io::Result<()>; pub fn clean(&self); }   // .old over the running program; .old, .failed, .new away
```

- [x] Names as in the spec. `.new`, `.old`, `.failed` go before `.exe` on Windows and to the end of the name elsewhere.
- [x] The archive by the target system: zip or `.tar.gz`. In the latter only a plain file at exactly the spec's path, read up
      to 200 MB, the whole unpacked stream at most 400 MB; links, `..` and absolute names are not followed or used.
- [x] `write_new` gives the file the running program's mode before anything runs it.
- [x] `go_back`: `.failed` by a hard link to the running program and a rename of `.old` over it; else two renames, with the first
      undone if the second fails.
- [x] Tests: those of today for both programs; a tar with a link of that name, `../`, a second folder, too large; mode 0755
      kept and `--self-check` run on Linux; `go_back` while the program runs, on both systems (Windows with the sleeping stand-in
      that `replace.rs` has), and stopped after each step: a whole program under its name, or `.old` or `.failed` beside it.
- [x] Commit "Updates: for the server too, and from a Linux archive".

### Task 8: the update at the start

**Files:** create `src/server/update.rs`, `src/server/hand_over.rs`; modify `src/server/run.rs`.

**Consumes:** task 7; `StopSignal`, `Ended::HandOver`, `Stage`.

**Produces:**
```rust
#[derive(Serialize, Deserialize)] pub struct Note { pub from: Version, pub to: Version, pub starts: u32 }   // update.json; versions as "0.4.0"
pub enum Next { Go(Option<After>), HandOver }
pub fn at_start(place: &Place, dir: &Path, looks: bool, failed: Option<Version>, stop: &StopSignal, from: &Source) -> Next;
pub fn confirm(dir: &Path, place: &Place);
pub fn hand_over(place: &Place, how: How) -> ExitCode;    pub enum How { Exec, Child, EndForService }
```

- [x] Order in `run`: `make_ready` is after the note is counted, so that a version that cannot read the settings goes back
      too; the lock before both; the control channel before the update.
- [x] A note whose `to` is the running version: `starts` + 1 is written; at the fourth start `go_back`, `failed_update` in
      `config.json`, note away, `HandOver`. If going back fails: logged, note away, `Go`. A note for another version is
      removed. Without a note `place.clean()`.
- [x] No update with `looks` false, `failed` equal to the new one, debug assertions without `LLM_MESH_UPDATE_URL`, a system
      without an asset, or `stop` asked. 10 s for the answer, 300 s for the download, both ended by `stop` within a second.
- [x] `confirm` after 60 s of `Running` or at an orderly stop; it sets `HasStarted`.
- [x] `Exec`: same arguments and environment, path from before the swap. `Child`: the lock and channel are released before;
      same console; the parent takes Ctrl+C and close without ending, by a handler of its own, not by the inherited "ignore";
      passes on the exit code. `EndForService`: task 9.
- [x] Tests with the stand-in of `fetch.rs`: found and installed; same version; failed one; no answer for 10 s; broken
      archive; a folder that cannot be written to; `update.json` that cannot be written → no swap; `stop` in the middle; starts
      1 to 4; a power cut after each step; settings unchanged. The real program, built with `LLM_MESH_UPDATE_URL` in the release
      check of task 11.
- [x] Commit "Server: updates itself when it starts, and goes back if that fails".

### Task 9: the Windows service

**Files:** create `src/server/service.rs`, `src/server/service/{install,log}.rs`; modify `src/server/mod.rs`, `Cargo.toml`
(`windows-service`, only for Windows).

**Produces:** `pub fn install(dir: Option<PathBuf>) -> ExitCode; pub fn remove() -> ExitCode; pub fn service_run(asked) -> ExitCode;`

- [x] `install`, in this order: elevated; not there yet; the program's folder holds only names of ours (the program and its
      `.new/.old/.failed`, `licenses.txt`, `README*`, `llm-mesh-server-v*`, `config`); no server runs from the settings; the settings folder
      is ready; the service is made (names, account, start and recovery as in the spec, error exits count as failures, 150 s for a
      shutdown), with `service-run --user <SID of who installs> --config-dir <path>`; then the rights, which need the
      service's account to exist; started; waited 30 s for "running". A failure on the way takes the service away again.
- [x] Rights by `icacls` with its full path under `%SystemRoot%\System32`: on the program's folder inheritance off, full
      control for SYSTEM and administrators, modify for the account and the installing user, inherited by all in it, and what is
      in it reset to that. On another `--config-dir` only modify for the account.
- [x] `service_run`: says at once that it runs; stop, shutdown and preshutdown ask `StopSignal` and report progress with
      hints; `HandOver` and `Failed` end with a service error, `Well` with 0. Started by hand: "This is for Windows. Use
      `service install`." and code 2.
- [x] The log: standard error becomes a pipe, a thread writes each line with `YYYY-MM-DD HH:MM:SS` to `server.log`, moved to
      `server.log.1` at 5 MB. Tests with a small limit.
- [x] `remove`: stops (up to 150 s), deletes, takes the account's rights from both folders.
- [x] Tests without a service: the command line with blanks and quotes in the path, the check of the folder's names, the
      arguments for `icacls`, the log. On Linux both print the spec's sentence, code 1.
- [x] Commit "Server: installs itself as a Windows service".

### Task 10: archives, workflows, documentation

**Files:** create `package/llm-mesh-server.service`, `site/src/content/docs/guides/server.md`, `tools/server-archive.sh`;
modify `.github/workflows/{ci,release}.yml`, `tools/licenses.py`, `site/` (Getting started, Privacy, Building, the sidebar if it
is written by hand), `README.md`, `docs/releases/`.

- [x] `tools/server-archive.sh <version>`: the program, `licenses.txt`, the service file, in a folder
      `llm-mesh-server-<version>-linux-x64`, as `linux-archive.sh` does. It fails if `readelf -d` names a library other than
      `libc.so.6`, `libm.so.6`, `libgcc_s.so.1`, `ld-linux-x86-64.so.2`.
- [x] `licenses.py` takes `--no-default-features` for the server's list.
- [x] The workflows build the server after and apart from the window's program, self-check it, and add its files; the Linux
      job for it installs no graphical `-dev` package, in a job of its own.
- [x] The page: Linux with systemd (the file word for word), Windows, joining a network, engines, LAN with the three warnings
      and the firewall commands, updates and going back, where things are, `--config-dir /etc/llm-mesh` with
      `ReadWritePaths`, that root must not `run` it, what is lost if the console is closed. A test compares the page's file with
      `package/`.
- [x] Commit "Server: archives, workflows and documentation".

### Task 11: seen for real, and the whole branch read (Claude)

- [x] Linux sandbox without graphical libraries: release build, first start, commands, LAN key from another address, update
      from a stand-in, a new version that ends at once and the way back, stop during an answer; under systemd where one is at hand.
- [x] Disposable Windows (in the end the owner's PC, with their consent): install, commands from an ordinary console, two updates in a row, going back, crash, stop during
      an answer, remove, who can read the folder.
- [x] Two servers in a network, one asking the other.
- [x] A fresh Opus reads the whole branch against the spec; faults go to omp.
- [ ] `reports/Server checks.md`, `PLAN.md` (M12), `TODO.md`; wording for `AGENTS.md` proposed to the owner; the folder
      `E:\LLMMesh\target\cli-mode` deleted. The owner decides on the merge.
