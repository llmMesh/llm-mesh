# Updates from within the app — implementation plan

> **For agentic workers:** the code of tasks 1 to 9 is written by `omp`, one task per run, with the brief made from that
> task, "Global constraints" and "Review focus" (skill `omp-delegate`). Claude reads each diff, runs the checks, and has a
> fresh Opus 5.6 agent review it before it is committed. Task 10 is Claude's. Steps use checkboxes.

**Goal:** the app finds a newer release, installs it on one click without cutting an answer off, and shows a friend whose
version does not fit.

**Architecture:** `src/update/` does the work on a thread of its own and tells the core through an inbox sink. The core owns
the state and decides; the UI draws it. The proxy has a gate that closes only when nothing is in progress. `main` starts the
new program once the old one has let everything go.

**Tech stack:** Rust 1.100.0, edition 2024; new: `ureq` 3.6, `zip` 9.10; present: `sha2` 0.11, `flate2`, `rustls` with `ring`.

**Spec:** `docs/superpowers/specs/2026-12-28-auto-update-design.md`. Its texts, numbers and rules hold where this plan is
silent. Read both.

## Global constraints

- Read `AGENTS.md` first. Do not change it. gpui only; view code draws snapshots and sends commands, no I/O and no logic.
- Everything of the app in English, plain and short. The texts of the spec's tables word for word.
- What travels between machines does not change, and never holds the app's name. `/mesh-net/member/3` and
  `/mesh-net/http/1` keep their numbers.
- No release is made for Linux: there the whole of updating is off, and the code still compiles.
- Windows only in `src/update/replace.rs` and `src/update/restart.rs`, as far as it is special to Windows.
- Never build or run the app on this PC. `WIN_VM_DIR=llm-mesh-update bash tools/win-vm.sh
  check | test [filter]`, run from this worktree, does it on the machine the Windows VM. One run at a time. No other use of that
  machine, and no system setting there.
- No network in tests but `127.0.0.1`. No key, code or invitation in a log or a test's output.
- No warning, no `unwrap` outside tests where it can fail, comments in the style of the file around them.
- Tests first: each task's tests are written, seen to fail, then made to pass.

## Review focus

What the spec does not spell out and is most likely to bite. The test is in the task named.

1. The network answers with a login page or GitHub with 403 or 429: no new version, no panic, "GitHub couldn't be reached."
   for *Check now* (task 3).
2. The program is called something else, or its folder has blanks and accents: `.new`, `.old` and the restart follow its real
   name (task 2).
3. *Update* pressed twice, or *Cancel* just as the download ends: one download, and news of a cancelled one counts for
   nothing (task 5).
4. The PC sleeps while the app waits or between two checks: it asks once after it wakes, not once for each day missed (task 5).
5. The settings are saved in the middle of an update: the update goes on, and the sharing switch is not changed by it (task 5).

---

### Task 1: which release counts, and is the file the right one

**Files:** create `src/update/mod.rs`, `src/update/release.rs`, `src/update/package.rs`; modify `src/main.rs` (`mod update;`),
`Cargo.toml`, `Cargo.lock`.

**Produces:**
```rust
// mod.rs
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version { pub major: u32, pub minor: u32, pub patch: u32 }  // Display "0.3.0"; FromStr takes only that form
impl Version { pub fn running() -> Self }                               // from CARGO_PKG_VERSION
// release.rs
#[derive(Clone, Debug, PartialEq)]
pub struct Release { pub version: Version, pub size: u64, pub sha256: [u8; 32] }
pub fn newer(json: &[u8], running: Version) -> Option<Release>;
pub fn asset_name(version: Version) -> String;                          // "llm-mesh-v0.3.0-windows-x64.zip"
pub const IS_OFFERED: bool;                                             // true only for Windows on x86-64
// package.rs
pub struct Package { pub program: Vec<u8>, pub licenses: Option<Vec<u8>> }
pub struct BadPackage;
pub fn open(zip: &[u8], release: &Release) -> Result<Package, BadPackage>;
```

- [x] Add `zip = { version = "9.10", default-features = false, features = ["deflate-flate2"] }` and
      `flate2 = { version = "1.1", default-features = false, features = ["rust_backend"] }`.
- [x] Tests for `Version`: `"0.10.0" > "0.9.9"`; `"v0.1.0"`, `"0.1"`, `"0.1.0-rc1"`, `"0.01.0"`, `"0.1.0 "` are refused.
- [x] Tests for `newer`, with the real answer of GitHub for v0.1.0 cut down to what is read, as `src/update/testdata/release.json`:
      running 0.0.9 gives 0.1.0 with size 15245937 and the digest `4253a541…6ea3e`; running 0.1.0 and 0.2.0 give `None`. `None` too for:
      `draft` or `prerelease` true, no asset of that name, `digest` missing, `sha512:…`, 63 or 65 digits, size 0, size over
      100 MB (100 * 1024 * 1024), `[]`, HTML, an empty answer.
- [x] Implement `Version` and `newer`.
- [x] Tests for `open`, on zips made in the test: the good one gives both files; without `licenses.txt` that is `None`; `BadPackage` for one changed
      byte, one byte less, a digest of another file, no `llm_mesh.exe` at the top, `x/llm_mesh.exe` or `..\llm_mesh.exe`
      only, an unpacked program over 200 MB (the limit an argument of an inner function, so that the test needs no 200 MB),
      also if the zip's own figure says less.
- [x] Implement `open`: size, then SHA-256 over all of it, then unpack in memory with the limit counted while reading.
- [x] `check`, `test update::`; commit "Updates: which release counts, and what is in its zip".

### Task 2: replacing the program, and starting the new one

**Files:** create `src/update/replace.rs`, `src/update/restart.rs`; modify `src/main.rs`.

**Consumes:** `Version`, `Package`.

**Produces:**
```rust
// mod.rs
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UpdateProblem { NoConnection, BadDownload, FolderNotWritable, DiskFull, SelfCheck, OldInTheWay, ReplaceRefused,
                         Busy, DidNotStart { back_to: Version } }
// replace.rs
#[derive(Clone, Debug)]
pub struct Place { /* the program's path, and beside it <stem>.new.exe and <stem>.old.exe */ }
impl Place {
    pub fn of(program: PathBuf) -> Self;
    pub fn can_write(&self) -> Result<(), UpdateProblem>;               // makes an empty .new
    pub fn write_new(&self, package: &Package) -> Result<(), UpdateProblem>;  // flushed with sync_all
    pub fn swap(&self) -> Result<(), UpdateProblem>;
    pub fn swap_back(&self) -> io::Result<()>;                          // .old over the program
    pub fn drop_new(&self);
    pub fn drop_old(&self) -> bool;                                     // true: there is none any more
}
// restart.rs
pub enum Asked { SelfCheck, Run(Option<After>) }
pub enum After { UpdatedFrom(Version), UpdateFailed(Version) }
pub fn asked(args: impl Iterator<Item = OsString>) -> Asked;            // what it does not know it ignores
pub fn self_check(new: &Path, expected: Version, within: Duration) -> Result<(), UpdateProblem>;
pub struct Started(/* */); impl Started { pub fn say(self) }            // the word "started\n"; errors are ignored
pub struct Restart { pub place: Place, pub from: Version, pub to: Version, pub ended_well: bool }
impl Restart { pub fn go(self) }                                        // starts the new one, watches, goes back
```

- [x] Tests for `Place`, in a temp folder called `Mes amis é` with a program called `mesh ami.exe`: names of `.new` and
      `.old`; `swap` leaves new bytes under the name and the old ones in `.old`; `swap` with a stale `.old` replaces it;
      with an `.old` that is a folder it is `OldInTheWay` and the program is untouched; `swap_back` restores; `licenses.txt`
      is replaced if there is one and not made if there is none; no folder there gives `FolderNotWritable`.
- [x] Test `there_is_a_whole_program_after_each_step`: the steps of `swap` are a list that a test can run up to the n-th;
      after each one, on the way with the hard link, the file under the program's name is byte for byte the old or the new
      one; on the way with two renames, that file or `.old` is.
- [x] Windows test `a_running_program_is_replaced`: copy a small program, start it, `swap`, the program under the name is the new
      one, the old one still runs, `drop_old` is false while it does and true after. The program is this test binary itself,
      started with an environment variable that has one test sleep.
- [x] Implement: `fs::hard_link`, then `fs::rename`; if refused, two renames, and back if the second fails. Comment why not
      `MoveFileExW` (Windows 10 refuses it, tried 2026-12-28).
- [x] Tests for `asked` (each argument; a bad version is as if it were not there) and, with stand-ins as above, for
      `self_check`: right version; another version; nothing printed, code 0; code 1; does not end within the time and is
      killed then; not a program.
- [x] Tests for `go` with stand-ins: says the word → nothing goes back; ends without it with code 0, and with code 1 → `.old` is back
      under the name and was started with `--update-failed <to>`; cannot be started → the same; still runs without a word after the
      time (an argument inside) → left alone; `ended_well: false` → does not watch.
- [x] Implement. In `main`, before anything else: `--self-check` prints the version and ends with 0, without reading or making the
      settings folder. `Start::Shown` says the word too. No console window appears for the children (`CREATE_NO_WINDOW`).
- [x] `check`, `test update::`; commit "Updates: the program takes the place of the running one".

### Task 3: asking GitHub, and the thread that works

**Files:** create `src/update/fetch.rs`, `src/update/work.rs`; modify `src/update/mod.rs`, `Cargo.toml`.

**Consumes:** all of the above.

**Produces:**
```rust
pub type FetchId = u64;
#[derive(Clone, Debug, PartialEq)]
pub enum UpdateNews { Checked(Result<Option<Release>, CouldNotAsk>), Progress { fetch: FetchId, percent: u8 },
                      Ready { fetch: FetchId }, Failed { fetch: FetchId, why: UpdateProblem } }
#[derive(Clone, Copy, Debug, PartialEq)] pub struct CouldNotAsk;
pub type UpdateSink = Arc<dyn Fn(UpdateNews) + Send + Sync>;
pub trait UpdateControl: Send + Sync {
    fn check(&self);                                                    // returns at once, as the next two
    fn fetch(&self, fetch: FetchId, release: Release);                  // folder, download, check, write, self-check
    fn cancel(&self);                                                   // also deletes .new
    fn swap(&self) -> Result<(), UpdateProblem>;                        // at once, on the caller's thread
    fn drop_old(&self) -> bool;
}
pub fn start(place: Place, news: UpdateSink) -> io::Result<impl UpdateControl>;
```

- [x] Add `ureq = { version = "3.6", default-features = false, features = ["rustls-no-provider", "platform-verifier",
      "win-system-proxy"] }` with the `ring` provider of the `rustls` in the lock file. `cargo tree` shows no `aws-lc-rs` and no second `rustls`.
- [x] Tests against a small server on `127.0.0.1` in the test: the path asked and the `User-Agent` `llm-mesh`, and no other header
      that tells something; 200 with a release; 200 with HTML, 403, 404, 429, 500, an answer over 1 MB, a closed port → `CouldNotAsk`.
      A release that is not newer is `Ok(None)`.
- [x] Tests for `fetch`: percent rises to 100, never two of the same; more bytes than announced → `BadDownload` without
      reading on; broken off, and silent for longer than the limit (an argument) → `NoConnection`; `cancel` ends it within a
      second, `.new` is gone, no news of it follows; a folder that cannot be written to is told before any request is made.
- [x] Test `only_https_unless_the_address_was_built_in`: the addresses are `https://api.github.com` and `https://github.com`,
      or `option_env!("LLM_MESH_UPDATE_URL")` for both, which counts only if it begins with `http://127.0.0.1:`.
- [x] Implement: a thread `update`, dropped with the control without waiting for a download. `start` deletes a `.new` left behind. `DiskFull` from
      `ErrorKind::StorageFull`.
- [x] `check`, `test update::`; commit "Updates: the release is asked for and fetched".

### Task 4: the gate, so that no answer is cut off

**Files:** create `src/proxy/gate.rs`; modify `src/proxy/{mod,contract,generate,members,server,socket}.rs`; tests in
`src/proxy/tests/leaving.rs`.

**Produces:**
```rust
#[derive(Clone, Default)] pub struct Gate(/* one lock: count, closed */);
impl Gate {
    pub fn enter(&self) -> Option<Passing>;      // None once closed
    pub fn close_if_idle(&self) -> bool;         // true: nothing is in progress, and from now on nothing gets in
    pub fn open(&self);
}
pub struct Passing;                              // in progress until dropped
impl OwnStatus { pub fn set_leaving(&self, leaving: bool); pub fn is_leaving(&self) -> bool }
// Wiring gets `pub gate: Gate`
```

- While leaving, members' status lines say `sharing: false` and no models, at once and not with the next one; a new request
  of a member gets the refusal of `not_sharing()`; one that waits already is not withdrawn. The user's switch, which is
  `status.sharing`, keeps withdrawing as today.
- `generate_on` enters the gate first. Closed: 503, code `restarting`, "The app is restarting. Try again in a moment.", with
  `Retry-After`.
- A local request passes until its answer has been flushed to the socket (`Written`), or the connection has ended. A member's
  passes until its stream is over and the member has closed its end; if it has not by the end of `drain`, 30 s more, as long as
  `ACCEPTER_LINGERS` in `mesh-net`.

- [x] Tests, each asserting on what the client got, whole and in order:
      a streamed answer in progress → `close_if_idle` is false until the client has `[DONE]`; a client that reads 1 byte
      every 10 ms of an answer that is ready; an answer not streamed; a request whose body is still coming; one waiting in the queue; an embeddings
      request; a client that leaves frees the gate; a member's answer, with the member slow to read; a member waiting in the queue when
      leaving begins gets its answer; a new member's request then gets 503 `not_sharing`; the status stream alone does not keep the gate open.
- [x] Test `nothing_slips_in`: 50 clients send while another task closes the gate as soon as it can; each gets a whole answer
      or 503 `restarting`, none is cut off; after `open` they are answered again.
- [x] Implement; `check`, `test proxy::`; commit "The endpoint closes only when nobody is owed an answer".

### Task 5: the core decides

**Files:** create `src/core/updates.rs`, `src/core/tests/updates.rs`; modify `src/core/{mod,state}.rs`, `src/config.rs`,
`src/machine.rs`, `src/main.rs`, `src/network/life.rs`.

**Consumes:** `UpdateControl`, `UpdateNews`, `Gate`, `Restart`, `After`.

**Produces** (in `core::state`):
```rust
pub struct UpdateView { pub running: Version, pub known: KnownRelease, pub line: Option<UpdateLine> }
pub enum KnownRelease { NotAsked, Asking, UpToDate, Available(Version), CouldNotAsk }
pub enum UpdateLine { Found { version: Version }, Downloading { version: Version, percent: u8 }, Waiting { version: Version },
                      Restarting, Failed { version: Version, why: UpdateProblem }, Updated { version: Version } }
// Snapshot: `pub update: Option<UpdateView>`, None where IS_OFFERED is false
// Settings and Config: `look_for_updates: bool`, on when a file lacks it. Config: `failed_update: Option<String>`
// Command: CheckForUpdate, InstallUpdate, CancelUpdate, DismissUpdate
pub type RestartCell = Arc<Mutex<Option<Restart>>>;                     // in CoreDeps; main takes it after the window is gone
// NodeControl::stop(&self) -> bool                                     // whether the node ended in time
```

- Times, as fields of `CoreDeps` so that tests can shorten them: first check 30 s after the start or after first run is done; then
  24 h; 1 h after a failure; wait 30 min; `.old` tried every 60 s. They are looked at in the tick, against `Instant`.
- Order when `Ready` comes: `OwnStatus::set_leaving(true)`, line `Waiting`; each tick `gate.close_if_idle()`; when true `swap()`; on success the
  cell is filled with `ended_well: false`, the line is `Restarting`; on failure `gate.open()`, leaving false, `Failed`.
  `shut_down` sets `ended_well` to what `node.stop()` says, after the endpoint has stopped.
- `main` takes the cell after gpui's `run` has returned, drops the `Instance`, then calls `go()`.

- [x] Tests with a stand-in for `UpdateControl`: when it is asked (start, each day, after a failure, not in first run, not with the
      switch off, *Check now* with it off, once after a long sleep); silent failure of an automatic check, `CouldNotAsk` after *Check now*;
      the whole way to `Restarting`; a swap that fails opens the gate and shares again; 30 minutes give `Busy` and share again;
      cancel in `Downloading` and in `Waiting`; news of an older `FetchId` counts for nothing; *Update* twice fetches once; saving
      settings in between changes neither the update nor `config.sharing`; switch off takes `Found` away and leaves `Downloading`;
      dismissed: not shown again for that version, shown for a newer one, still in `known`; `SelfCheck` and `DidNotStart` write `failed_update`,
      which keeps `Found` away for that version only; a check does not take `Failed` away; `After` gives `Updated` or `Failed`.
- [x] Tests for `config.rs`: a file of 0.1.0 loads with the switch on; round trip.
- [x] Test in `src/whole_machines.rs`: Anna asks Ben, whose engine answers slowly, Ben's update is ready: Anna has the whole answer before Ben's
      line is `Restarting`.
- [x] Implement; `check`, `test`; commit "Updates: the core looks, waits and restarts".

### Task 6: what the user sees

**Files:** create `src/ui/update.rs`, `src/ui/present/update.rs`, `src/ui/tests/update.rs`; modify `src/ui/{app,shell,mod}.rs`,
`src/ui/pages/settings.rs`, `src/ui/present/mod.rs`, `src/ui/tests/mod.rs`.

- The line goes above the notices, in `shell::main_area`, in the same quiet style. Texts and buttons by the spec's two tables, in
  `present::update::line(&UpdateLine) -> LineText { text: String, buttons: Vec<LineButton> }`,
  `enum LineButton { Update, WhatsNew, NotNow, Cancel, TryAgain, OpenPage, Dismiss }`.
- *What's new*: `https://github.com/llmMesh/llm-mesh/releases/tag/v<version>`. *Open download page*:
  `https://github.com/llmMesh/llm-mesh/releases/latest`. Both through gpui's `open_url`.
- When the line turns to `Restarting`, the window closes the way it does for its user; `stop_core_on_quit` does the rest.
- `Started::say` is called once the window is open and the first snapshot was drawn.
- Settings: the switch **Look for new versions** among the others, saved with them; below *Save* the line with the version and
  *Check now*. Hidden where `update` is `None`.

- [x] Tests: every line's words and buttons, and what each button sends; a double click on *Update* sends one command; Settings in
      each `KnownRelease`; the switch is saved with the rest; `Restarting` closes the window; no line and no switch with `None`; at the
      minimum window size every button can be reached.
- [x] Implement; `check`, `test ui::`; commit "Updates: a line above the page, and a switch in Settings".

### Task 7: the network layer knows a friend of another version

**Files:** modify `crates/mesh-net/src/{status,lib}.rs`, `crates/mesh-net/src/node/{mod,member,streams,networks}.rs`; tests beside
them and in `crates/mesh-net/src/node/tests.rs`.

**Produces:**
```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum OtherVersion { Older, Newer }
// MemberStatus: `pub other_version: Option<OtherVersion>`
fn fits(protocols: &[StreamProtocol]) -> Option<Option<OtherVersion>>;  // None: it says nothing of ours
```

- From `identify::Event::Received`. Of `/mesh-net/member/<n>` first, then `/mesh-net/http/<n>`: ours among them → fits; only others → by the
  highest `n`; what is no number is ignored.
- Kept by peer in `Networks` while the peer is connected or listed in a book. Only whom a book lists is in a status, so no
  stranger is. Everybody in a book was remembered, announced with the code, named by the invitation, or has proved itself.
- A comment at both constants has the spec's rule for later changes.

- [x] Tests for `fits`: `[3]`, `[2]`, `[4]`, `[2, 4]`, `[3, 4]`, `[]`, `/mesh-net/member/x`, member fits and http 2, member 2 and http 3.
- [x] Tests with nodes on the private test network, with an `Outsider` or stranger that speaks other numbers: a remembered one is `Newer`
      and stays so after its connection is closed; it comes back with ours → `None` and verified; a stranger that connects by
      itself with other numbers is in no status; one that left is gone.
- [x] Implement; `check`, `test -p mesh-net`; commit "A friend of another version is told from one that is away".

### Task 8: names that last, and the two states on the Network page

**Files:** create `src/network/names_file.rs`; modify `src/network/mod.rs`, `src/core/{machines,network,state,mod}.rs`,
`src/machine.rs`, `src/ui/present/network.rs`; tests beside them, `src/core/tests/network/machines.rs`.

**Produces:** `MachineState::{OlderVersion, NewerVersion}`; the file `friend-names.json`:
`{"version":1,"friends":{"<peer id>":{"name":"Ben","networks":["<network id>"]}}}` through `private_file::Store`.

- A member with `other_version` is listed even if it has not proved itself in this run, and no longer once that is `None` and it has
  not. Its state comes before all others. It offers no models and is not in `Machines::members()`.
- Written when a name or its networks change. At most 64 for each network. A name goes with the friend that leaves or is rejected, and with the last
  network. A file that cannot be read is set aside with a line in the log and no notice. Names pass `made_fit` when read, too.
- Words "Older version", "Newer version"; tooltips from the spec; muted, with a ring.

- [x] Tests: the name of a friend met in an earlier run stands beside "Newer version"; without a name "Unnamed" and its mark; a friend that is merely away
      after a restart is not listed, as today; it proves itself → its own state again; leaving the network empties the file; a broken file; two
      friends of one name are marked; no code is in the file.
- [x] Implement; `check`, `test`; commit "The Network page says whose version does not fit".

### Task 9: releases and documentation

**Files:** modify `.github/workflows/release.yml`, `site/src/content/docs/guides/{settings.mdx,privacy.md,troubleshooting.md}`,
`site/src/content/docs/start/getting-started.mdx`, `README.md` if it speaks of updating, `TODO.md`, `PLAN.md`.

- [x] `release.yml`: before building, fail if the tag is not `v` and the version in `Cargo.toml`. After it, `Start-Process -Wait -PassThru` with
      `-RedirectStandardOutput`, `--self-check`; fail unless the code is 0 and the text is the version.
- [x] Documentation as the spec's "Documentation" says. Privacy: GitHub sees the internet address at the start and once a day, nothing else is
      sent, and the switch stops it. The table of files gets `friend-names.json`: "What your friends' machines are called".
- [x] `TODO.md`: done and open items, "Known limits" of updating, the rule that files of a new version must be readable by the one
      before, and the one on protocol numbers. `PLAN.md`: milestone M11 with its *done when*, the table of modules. Not ticked yet.
- [x] `npm ci && npm run build` in `site/`; commit "Updates: how releases are made, and what users are told".

### Task 10: seen for real (Claude; begun on the Windows VM, ended on the owner's PC at their wish)

- [x] Two programs built there with `LLM_MESH_UPDATE_URL`, one calling itself 0.2.0 and one 0.3.0, a stand-in for GitHub on `127.0.0.1`
      and a stand-in engine that answers slowly. Own settings folders, a port other than 4010, `"port_mapping": false`.
- [x] Each case of the spec's "For real", one after the other, with what was seen; pictures of that machine's screen only, without a code in them.
- [x] The check against the real GitHub with 0.0.9.
- [x] A whole-branch review by a fresh Opus 5.6 agent; its findings fixed.
- [x] `check` without a warning and all tests, once more, after `git merge master`.
- [x] `reports/Update checks.md`: what was run, what was seen, what was not tried. `TODO.md` and `PLAN.md` to match.
- [x] What was put on the Windows VM is deleted, but for the build folder if the owner wants it kept.
- [x] A summary for the owner, and the question whether to merge.
