# M2 Model downloads — design

Date: 2026-12-22. Status: approved by the owner.
Amended 2026-12-22 after the build where marked (as built).

"The app" below is the P2P desktop app in this repository. Its name is **not** PolyStrata
(owner, 2026-12-22); PolyStrata is the engine it will bundle later. The owner has not chosen a
name yet; M2 uses a working title, see "The app's name".

## Intent

Today a model reaches the app only if the user finds a GGUF file somewhere and copies it into
a folder. M2 lets a new user get a working model from inside the app: pick one of three on the
Models page, watch it download, and load it. The owner is testing, so the list is short and
fixed; what matters is that a download can be watched, paused, resumed and trusted.

## Goals

- A catalog of three models on the Models page, each downloadable with live progress.
- A download can be paused and resumed, including after the app was closed or the connection
  dropped, without starting again from zero.
- A file is offered for loading only after its SHA-256 matches the catalog's.
- Models live in a `models` folder beside the executable by default.
- The M1 follow-ups listed as "M2 entry conditions" in `TODO.md` are done first.
- The app stops calling itself PolyStrata (working title until the owner picks a name).

## Non-goals

- Downloading from a pasted link, or any model outside the catalog.
- A catalog fetched from the network; it is compiled in.
- Several downloads at once, a queue, automatic retry, automatic resume at launch.
- Checking free disk space before starting (a full disk is reported when it happens).
- Re-verifying a model file that is already in the folder, or deleting models from the UI.
- Linux. M2 is built and checked on Windows only; the Linux checkpoint stays before M4.

## Anti-goals

- A partial or corrupted file that can be loaded, or that shows up in the local list.
- A download that freezes the window, delays engine start/stop, or blocks quitting.
- Losing a multi-gigabyte partial download because the app was closed or crashed.
- Writing anywhere but the model folder, or to a file name that came from the network.
- A request to any host other than the catalog's URLs and the redirects they return.

## Constraints

- `AGENTS.md`: gpui + `gpui-component` only; views render snapshots and send commands, with no
  I/O or business logic; the app runs unprivileged; `cargo check` clean before "done".
- The M1 design (`2026-12-22-ui-remake-design.md`) stays in force: Paper tokens, no text below
  12 px, colours and sizes only from `theme.rs`, at most one accent button per page.
- Tests never touch the internet, the user's real settings folder, or `E:\polystrata\models`.
- No new heavy dependencies: `ureq` 2 (blocking HTTP with TLS) and `sha2` are already in.

## Approaches considered

1. **A worker thread per download, blocking HTTP, `.part` file, range resume, one SHA-256
   pass at the end (chosen).** Uses what the project already has. The core stays a plain
   thread that receives progress as messages. Resume is a `Range` request from the partial
   file's length. Cost: verifying a 5.7 GB file takes a visible moment after the last byte.
2. **Async stack (`reqwest` + a tokio runtime in the core).** Natural for many parallel
   transfers. Rejected: one download at a time gains nothing from it, and it adds a second
   HTTP client and reshapes the core for M2 alone.
3. **Shell out to `curl`.** Resume for free. Rejected: not guaranteed present, progress has to
   be parsed from text, and project rules steer away from shelling out.

The owner left the how to the builder; approach 1 is the builder's pick.

## Design

### Where models live

- Default model folder: `models` beside the executable (`current_exe()`'s folder; the working
  directory if that cannot be read). The core creates it when missing, as it does today for
  its default folder.
- `Config.model_dir` becomes optional (`#[serde(default)]`): unset means the default above. A
  folder saved in Settings is used as it is. In Settings the field may be left empty, and then
  shows the default path as its placeholder, the way the engine path does.
- The snapshot carries the folder actually in use, so views never work it out.
- Settings (the config file) stay per user in the OS config folder. Only models move.
- Consequences the owner accepted or should know:
  - With `cargo run` the default is `target\debug\models` or `target\release\models`. The two
    do not share downloads, and `cargo clean` deletes them.
  - A folder beside an executable in Program Files is not writable without elevation, and the
    app never elevates. M8's installer must therefore install per user (recorded in `PLAN.md`),
    and its uninstaller must not delete models without asking.
  - An AppImage's executable sits in a read-only mount; the Linux checkpoint decides what
    "beside the executable" means there.

### The catalog

Compiled in (`src/catalog.rs`): three entries, each pinned to an exact repository revision so
the bytes cannot change under the checksum. All are Apache-2.0 and not gated (checked
2026-12-22).

| Name | File | Size (bytes) | SHA-256 |
|---|---|---|---|
| Qwen3.5 2B | `Qwen3.5-2B-Q4_K_M.gguf` | 1280835840 | `aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223` |
| Qwen3.5 4B | `Qwen3.5-4B-Q4_K_M.gguf` | 2740937888 | `00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4` |
| Qwen3.5 9B | `Qwen3.5-9B-Q4_K_M.gguf` | 5680522464 | `03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8` |

URL: `https://huggingface.co/unsloth/<repo>/resolve/<revision>/<file>` with

| Repo | Revision |
|---|---|
| `Qwen3.5-2B-GGUF` | `f6d5376be1edb4d416d56da11e5397a961aca8ae` |
| `Qwen3.5-4B-GGUF` | `e87f176479d0855a907a41277aca2f8ee7a09523` |
| `Qwen3.5-9B-GGUF` | `3885219b6810b007914f3a7950a8d1b469d598a5` |

The host answers with a redirect to a CDN and honours `Range` there (checked with a one-byte
request, which returned `206` and `Content-Range: bytes 0-0/1280835840`).

### What a download does

One download runs at a time. It is independent of the engine: a model can be loaded and
serving while another downloads.

1. **Start or resume.** The target is `<model folder>/<file>.part`. If it exists and is shorter
   than the catalog size, request `Range: bytes=<its length>-`. `206` from that offset →
   append. `200` → the server ignored the range: start the file again from zero. A `206` from
   another offset, or a `200` that states another length, is refused and the `.part` is kept
   (as built). A `.part` as long as the catalog
   size is flushed to disk and goes straight to step 3 (as built); a longer one is deleted and started again.
2. **Transfer.** Bytes are written as they arrive. Progress (bytes so far, bytes per second)
   reaches the snapshot at most once per core tick. A connection that sends nothing for 30 s
   counts as lost.
3. **Verify.** When the file has the catalog size, hash the whole file. The row says
   "Verifying" meanwhile.
4. **Finish.** Hash matches → give the `.part` its final `.gguf` name by a hard link, which
   cannot replace an existing file, and delete the `.part`; only on a disk without hard links,
   look for an existing file and rename (as built). Then rescan; the model appears in
   the local list. Hash differs → delete the file; the row says the file was
   damaged and has been removed (as built).

- **Pause** stops the transfer and keeps the `.part`. **Resume** is step 1 again.
  **Discard** deletes the `.part`.
- Closing the app, a crash, or a lost connection leaves the `.part` in place. At the next
  launch a `.part` belonging to a catalog entry shows as paused at its size; nothing resumes
  by itself.
- Failures the row names in plain words, each leaving the partial file resumable where one
  exists: connection lost, the server refused (with the status code, if there is one), not
  enough disk space, cannot write to the model folder, the file was damaged and has been removed
  (as built).
- The file name always comes from the catalog, never from a response header. Only `https`
  URLs are followed.
- Changing the model folder in Settings while a download is running is refused with a message
  on that field ("A download is running. Pause it first.", or, while a paused one is still
  ending, "A download is still stopping. Try again in a moment.") (as built).
  Paused partials stay in the folder they were started in.
- Quitting signals the worker to stop and does not wait for the network.

### Models page

```
Models                                          [Refresh] [Open folder]

Available to download
┌──────────────────────────────────────────────────────────────────────┐
│ Qwen3.5 2B        ▓▓▓▓▓▓░░░░░░  412 MB of 1.3 GB · 8.2 MB/s  [Pause]  │
│ Qwen3.5 4B                                    2.7 GB       [Download] │
│ Qwen3.5 9B                                    5.7 GB       Downloaded │
└──────────────────────────────────────────────────────────────────────┘

On this machine
┌──────────────────────────────────────────────────────────────────────┐
│ Qwen3.5-9B-Q4_K_M                             5.7 GB           [Load] │
└──────────────────────────────────────────────────────────────────────┘
```

Catalog row, by state:

| State | Row shows | Controls |
|---|---|---|
| Available | size | `Download` |
| Downloading | bar, "x of y", speed | `Pause` |
| Paused | bar, "Paused · x of y"; if it stopped by itself, the reason in place of "Paused" (as built) | `Discard`, `Resume`, in that order (as built) |
| Verifying | spinner, "Verifying" | none |
| Downloaded | "Downloaded" | none |
| Failed (nothing to resume) | the reason | `Download` |

- The three rows are always listed, in catalog order; a downloaded model stays there as
  "Downloaded" and also appears in the local list. An entry counts as downloaded when its
  final file name is in the model folder.
- While one download is running or verifying, `Download` and `Resume` on the other rows are
  unavailable.
- The page has no accent button: row buttons are quiet, and the progress bar carries the
  accent colour. The local list's empty state loses its accent `Open folder` (it becomes quiet)
  and reads: "Download a model above, or put a .gguf file in `<folder>`." (as built)
- When the model folder is unavailable, the catalog and the folder's files give way to one
  message that says so, names the folder, and links to Settings. This is the "folder
  unavailable" state M1 lacked; it is no longer shown as an empty list. A model that is
  starting or loaded keeps its row under the message, so it can still be cancelled or
  unloaded (builder's call after review).
- "Unavailable" means: the default folder cannot be created, or a folder the user chose does
  not exist or cannot be read. The app creates only its own default folder. It never creates
  a folder the user chose: not at launch, not when a download starts, and no longer from
  `Open folder`, which reports that the folder does not exist instead. A drive that is not
  plugged in must not end with gigabytes written somewhere else. Settings keeps refusing to
  save a folder that does not exist (builder's call after review).
- Section labels use the secondary text size and the muted colour. At the minimum window size
  the bar shrinks first, then the speed is dropped; names truncate with a tooltip as in M1.

### App core contract (additions)

- Commands: start or resume a download, pause it, discard its partial file, each naming a
  catalog entry by id; clear a Settings error; and open the log folder (as built).
- Snapshot: the catalog with each entry's state as in the table above; the model folder in
  use, and the default one (as built); why the model folder is unavailable, if it is; which
  folder, the model folder or the log folder, could not be opened, if one could not (as built);
  a notice line for a failed config write (see entry conditions).
- A downloader boundary, like the engine boundary: the core asks it to start a job and gets
  progress and the outcome back as messages on its own inbox. Core tests use a fake one.
  Network, disk and hashing run on the worker thread, never on the core thread.
- The real downloader is tested against a local HTTP server inside the test (ranges, a
  redirect, a connection cut mid-way, wrong bytes, an ignored range).

### M2 entry conditions (from the M1 review; done before the download work)

| Item | What M2 does |
|---|---|
| Engine polled only when idle | Polling runs on a deadline, whatever else arrives. Download progress would otherwise starve it. |
| Probe and health check hold the core | Both run off the core thread and report back as messages. |
| New config fields | Every one carries `#[serde(default)]`; an M1 config file still loads. |
| Folder unavailable vs empty | Distinct state (above). `Open folder` failing is reported on the page, not only logged. |
| Config cannot be written, or was set aside | Two notices, each naming the file and wrapping rather than being cut (as built), neither dismissable (builder's call after review). "Settings could not be saved" shows in the shell while the last write failed and goes when a write succeeds. "Your settings file could not be read and was kept as `<file>.bad`" shows on the first-run card, which is where a set-aside file leads, and then in the shell for the rest of the session. |
| Engine output discarded | Written to `logs/engine.log` in the per-user data folder, replaced at each start; never a pipe. When the engine has failed, the Engine tile offers `Open log folder`. |
| gpui tests live in `app.rs` | Moved to `src/ui/tests.rs`. |
| Double click on Load cancels the load | The second click of a double click on a model row does nothing; nor does it on `Open folder`, `Open log folder` and `Retry` (as built). |
| A loaded model listed twice | Paths are compared the way the file system does (case, relative or absolute). |
| Focus ring clipped on the last list row | Fixed. |
| Cleared engine path shows the old one as placeholder | Shows the default. |
| Text typed during a slow save is lost | Kept. |
| A Settings error stays until the next Save | Cleared when its field is edited. |
| A long path breaks after the drive letter | Breaks at separators. |
| Real-engine test passes silently when unconfigured | Prints that it was skipped. |

### The app's name

- The owner has no name for the app yet (2026-12-22), only that it is not PolyStrata. M2 uses
  the working title **LLM Mesh** (builder's proposal, a description rather than a brand) so the
  wrong name stops spreading. It is a placeholder, expected to change.
- The old name appears in the window title, the sidebar, the per-user folder
  (`%APPDATA%\PolyStrata`), the `POLYSTRATA_CONFIG_DIR` variable, the crate and executable
  (`polystrata_p2p`), the installer script, and the documents.
- M2 renames all of those, as its first task, and keeps the name in one place in the code:

  | Use | Value |
  |---|---|
  | Shown to the user (title, sidebar) | `LLM Mesh` |
  | Per-user folder | `LLM Mesh` on Windows, `llm-mesh` on Linux |
  | Crate and executable | `llm_mesh` |
  | Settings-folder override variable | `LLM_MESH_CONFIG_DIR` |

- "PolyStrata" remains only where it means the engine. The repository's folder on disk is the
  owner's and is not renamed.
- The settings folder changes with the name and the old one is not migrated: the app shows
  first run once more, now and again when the real name arrives. Acceptable while the only
  user is the owner, testing. Giving the real name later is a change to those four values.

## Left to the builder

- The exact shape of the downloader boundary, the message types, and module layout
  (`src/models.rs` is replaced).
- How the speed is smoothed, and the bar's exact width and height (from `theme.rs`).
- Wording of failure reasons, within "plain words, one line, with the status code where there
  is one".
- The order of the entry-condition fixes.

## How it is checked

Automated, at every task: `cargo check` with no warnings; `cargo test` green, with no test
using the network.

By hand, on a Windows release build, with a scratch settings folder and a scratch model
folder:

1. Download Qwen3.5 2B (1.3 GB, from Hugging Face over the owner's connection): the bar, the
   byte count and the speed move; the window and a loaded model stay responsive meanwhile.
2. Pause part-way; quit; relaunch: the row says paused at the same size. Resume: it continues
   from there, not from zero, and completes.
3. After "Verifying" the model appears under "On this machine", loads, and answers a
   completion. Its SHA-256 equals the catalog's.
4. Corruption: start another download, pause, change one byte of the `.part`, resume to the
   end: the file is rejected and deleted, and never listed.
5. Unplug-equivalent: cut the connection mid-download (disable the adapter or block the
   host): the row pauses with a reason within about 30 s; resume works once it is back.
6. Save a scratch model folder in Settings, then rename that folder on disk and press
   Refresh: the page says the folder is unavailable, nothing is created, and a model that was
   loaded from it can still be unloaded.
7. Every catalog row state looked at, at 960 × 640 and 760 × 520, against the Paper tokens.
8. The entry-condition fixes that have a visible surface, each looked at once.

Steps 1 to 5 download between 1.3 and about 3 GB in total.
