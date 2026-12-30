# UI remake — design

Date: 2026-12-22. Status: approved by the owner. Covers the whole dashboard's design and the
part of it built in milestone M1 (see `PLAN.md`); later milestones fill in the rest.

## Intent

The app's window today is two lines of white text on grey. The project is being replanned
around what is really built, and the owner wants the UI remade to be beautiful, on a
foundation that later milestones (models, activity, peers) can plug into without another
rewrite.

"Beautiful" here means: calm, warm, light, consistent across pages, and honest — every
number on screen is real and every control does something.

## Goals

- One window, sidebar dashboard, in the **Paper** style (tokens below).
- UI driven entirely by real state from an app core; no fake or demo data.
- A real loop works end to end in M1: pick a local model → engine starts → status shows
  Ready → endpoint can be copied → closing the app stops the engine.
- Pages for later milestones have a defined place and look, so they are additive.

## Non-goals

- Dark theme. Tokens are semantic so a dark counterpart is a second theme file later.
- System tray, minimise-to-tray, autostart.
- A chat interface. The product surface is the local API; other apps are the clients.
- Mesh/graph view of the network.
- Localisation.

## Anti-goals

These make the work a failure even if it compiles and looks good:

- Placeholder or sample data anywhere in the shipped UI.
- A control that does nothing, or a page that can never show data in the milestone that
  ships it.
- View code that performs I/O, spawns processes, or blocks the UI thread.
- An engine process that survives the app closing.
- Colours, radii or font sizes hard-coded in views instead of read from the theme.

## Constraints

- gpui only (`AGENTS.md`). gpui 0.3.0 and gpui_platform 0.3.0 are already in the lockfile.
- Windows 10+ and Linux. The app runs unprivileged.
- M1 is built and verified on Windows, the only machine available to the builder. Code
  must stay portable (per-OS paths and process handling behind `cfg`), but building and
  looking at it on Linux is a separate checkpoint before M4, not part of M1's done
  criteria. (Builder's call.)
- R0 housekeeping from `PLAN.md` is the first task of this work, so that "no new
  warnings" can be judged against a quiet baseline.
- Where this document and `PLAN.md` differ on M1, this document wins.
- `gpui-component` 1.1.0 pins `gpui = "=0.3.0"`, which matches. It has **not** been
  compiled into this project yet; proving that is the first build step. If it fails to
  build or to open a window on Windows, stop and report rather than work around it.
- `cargo check` before calling anything done; run the app and look at it for every change
  with a visible surface.

## Approaches considered

**Toolkit**

| Option | Trade-off | Outcome |
|---|---|---|
| stencil-ui / stencil-kit (an earlier TODO item) | Themed widgets out of the box, but its own renderer and CSS engine, not gpui; unpublished git dependency. | Rejected by the owner: stay on gpui. |
| gpui with hand-built widgets | No new dependency; every table, sidebar, input and progress bar written and maintained here. | Rejected: most of the effort would go into widgets, not the product. |
| **gpui + `gpui-component`** | Published widget library on the exact gpui version in use (sidebar, title bar, table, progress, inputs, notifications, JSON themes). One more dependency to track. | **Chosen** (builder's call, stated to the owner). |

**Layout** — three were mocked up: a compact Hamachi-style utility window, a sidebar
dashboard, and a mesh map. The owner picked the **sidebar dashboard**: every area in the
plan gets a home in one window and it maps onto ready-made widgets.

**Style** — three were mocked up: Graphite (dark neutral, green accent), Paper (light,
warm, ink-blue accent), Strata (indigo layers, violet accent). The owner picked **Paper**.

**Order** — local first, network first, or both at once against fake data. The owner
picked **local first**: the UI is built on real state from this machine before any
networking.

## Design

### Window and shell

- Default size 960 × 640, minimum 760 × 520, title "LLM Mesh".
- Custom title bar from the widget library, in the sidebar's colour, so the window reads
  as one surface. (Builder's call; fall back to the native title bar if it misbehaves on
  either OS.)
- Left sidebar, fixed 200 px:
  - Header: app mark + "LLM Mesh".
  - Navigation: Network, Models, Activity, Settings. A page appears in the navigation
    in the milestone that gives it real data (Activity arrives in M3).
  - Footer: engine status (dot + word) and the endpoint `127.0.0.1:<port>/v1` in
    monospace with a copy button. Copying shows a brief "Copied" notification.
- Main area: page title row (title left, page actions right), then content with 24 px
  padding. Content scrolls; the title row does not.
- Keyboard: every control reachable by Tab with a visible focus ring; Ctrl+1…4 switch
  pages.

### Paper style tokens

Defined once as a custom light theme for the widget library; views read tokens only.

| Token | Value | Used for |
|---|---|---|
| background | `#fbfaf7` | Main area |
| sidebar | `#f3f1ec` | Sidebar, title bar |
| surface | `#ffffff` | Cards, stat tiles, tables, inputs |
| border | `#e4e1d9` | Hairlines, card and table borders |
| selected | `#e9e6de` | Selected nav item, hover on rows, model pills |
| foreground | `#1f1e1b` | Primary text |
| muted | `#77736a` | Secondary text, labels, icons at rest |
| accent | `#2b4fd6` | The one primary button per page, links, focus ring |
| on-accent | `#ffffff` | Text on accent |
| ok | `#2f9e63` | Online / Ready dot |
| busy | `#c9801a` | Busy / Starting dot |
| offline | `#c3bfb5` | Offline / Stopped dot |
| danger | `#c2412d` | Failed state text, destructive actions (builder's call) |

- Radius: 12 px for cards and the window, 8 px for controls and pills.
- Borders are 1 px hairlines. No drop shadows, no gradients.
- Type: the system UI font; a monospace font for the endpoint, paths and hashes. Sizes:
  13 px body, 12 px secondary, 15 px page titles, 20 px stat numbers. Two weights only,
  regular and medium. (Builder's call; no bundled fonts.)
- Status is never colour alone: a dot is always paired with a word.
- Copy: sentence case, no exclamation marks, verbs on buttons ("Load", "Copy", "Save").

### App core contract

The UI and everything behind it meet at one boundary.

- The core owns all state and runs off the UI thread. It publishes an immutable
  **snapshot** whenever something changes; the UI keeps the latest one and re-renders.
- The UI sends **commands** and never calls engine, proxy, model or network code directly.
- The snapshot is the only thing views read. In M1 it holds: display name, endpoint,
  engine state, the list of local models (name, file size, loaded or not), and settings.
- Engine states: Not configured (engine binary not found), Stopped, Starting, Ready,
  Failed (with a one-line reason).
- M1 commands: complete first run (display name), load model, unload model, rescan
  model folder, open model folder, save settings, retry engine. Anything that touches the
  disk or a process is a command; the one exception is the native folder/file picker,
  which the view opens and whose result it sends as part of a command.
- The model list is rescanned when the Models page opens, after Open folder, and from a
  Refresh action on the page.
- The last loaded model is remembered and loaded again at launch, since the app serves
  nothing until a model is loaded. `LLAMA_TEST_MODEL`, when set, takes precedence. If
  neither is available the engine starts Stopped. (Builder's call.)
- The core must be testable without a window: feed commands, assert on snapshots.
- The core's engine supervisor owns the child process and kills it when the app exits,
  including when the window is closed while the engine is still starting. It must also
  not outlive a crashed or force-killed app: on Windows the child is tied to the app
  with a Job Object set to kill on close; on Linux with a parent-death signal.
  (Builder's call: orphaned engines holding memory and a port would be routine during
  development otherwise.)
- Ports: the engine listens on a free port the supervisor picks at start, not a fixed
  one. The endpoint port is the proxy's. If the proxy cannot bind it, that is a state in
  the snapshot ("Port 4010 is in use"), shown in the footer and the Endpoint tile with a
  link to Settings; it must not panic.

### Pages

**Network** — in M1 there are no networks yet, so the page is titled "This machine":

```
This machine
┌ Engine ─────┐ ┌ Model ──────┐ ┌ Endpoint ─────────┐
│ Ready       │ │ Qwen 2B     │ │ 127.0.0.1:4010/v1 │
└─────────────┘ └─────────────┘ └───────────────────┘
┌───────────────────────────────────────────────────┐
│ ● You        Qwen 2B                        Ready │
└───────────────────────────────────────────────────┘
```

From M5 the title becomes a network switcher, the tiles become Peers online / Models
served / Speed now, the table lists peers (name, model, state, queue, round-trip time,
direct or relayed), and Invite / Join / Create appear as page actions. None of those
controls ship before M5.

**Models** — in M1, lists the GGUF files found in the model folder: name, size, and a
Load or Unload button. One model is loaded at a time; loading another unloads the
current one. While a model starts, its row shows "Starting" with a spinner and other
Load buttons are unavailable. Empty state when the folder has no models: says where the
folder is, with an "Open folder" button. M2 adds the download catalog (progress bar,
cancel, resume, checksum result) above the local list; M5 adds which peers serve each
model.

**Activity** (from M3) — tiles for in flight, queued, average tok/s; a table of recent
requests: time, model, served by, duration, tok/s, result. Empty state: "Requests to
your endpoint show up here."

**Settings** — display name, endpoint port, model folder (with a Browse button), engine
binary path. Changes apply on Save. A path that cannot be used shows an inline message next to
the field and is not saved. Changing the engine path restarts the engine if it is running.
A changed port is saved and takes effect at the next launch; the field says so
("Applies after restart") and the footer keeps showing the port actually in use. Live
rebinding arrives with the new proxy in M3.

### First run

No config file → a single centred card asks for a display name (pre-filled with the OS
user name) and a Continue button. That writes the config and opens the dashboard. No
account, no password. The identity key is created later, in M4.

### Configuration

- Stored per user: `%APPDATA%\LLM Mesh\` on Windows, `$XDG_CONFIG_HOME/llm-mesh/`
  (falling back to `~/.config/llm-mesh/`) on Linux.
- Defaults: port 4010; model folder under the same per-user data directory; engine binary
  from `$LLAMA_SERVER`, then `llama-server` on `PATH`.
- The `LLAMA_TEST_MODEL` environment variable keeps working as "load this model at
  startup" so the existing engine test setup is unaffected.

### States every page must handle

Engine not configured (Settings is the fix; the status footer and the Engine tile say
"Engine not found" and link there); engine failed (one-line reason and a Retry button);
empty lists; long names (truncate with a tooltip, never wrap the row); window at minimum
size (tiles wrap, table columns shrink before anything is cut off).

## Built in M1, and what waits

| M1 | Later |
|---|---|
| `gpui-component` in, Paper theme, shell, sidebar, title bar | Activity page (M3) |
| App core: snapshots, commands, engine supervisor | Download catalog (M2) |
| "This machine" page, Models page (local files), Settings, first run | Networks, peers, invites (M5) |
| Config file | Dark theme, tray |

The existing raw proxy keeps its pass-through behaviour in M1; M3 replaces it. M1 changes
it only at the edges: it takes the listen port and the engine's port from the core, and it
reports a failed bind instead of panicking.

## Who builds it

Implementation runs on Claude Opus 5.6 (`claude-opus-5-6`), decided by the owner. This
document and the implementation plan are written to stand on their own for that model:
the builder has not seen the conversation that produced them, so anything not written
here or in `PLAN.md` / `AGENTS.md` is not decided. Look up `gpui` and `gpui-component`
APIs in the crate sources or current docs rather than from memory; both are recent.

## Left to the builder

- Crate choices for config serialisation and per-OS directories.
- How snapshots travel from the core to the UI (channel, shared state + notify).
- Module layout under `src/` (suggested: `core/` for state and supervisor, `ui/` for
  views and theme).
- Exact widget choice from `gpui-component` for each element, and spacing within the
  rules above.
- Icons: the widget library's bundled set.

## How it is checked

- Core: tests drive commands and assert on snapshots, including load → Starting → Ready,
  load-while-loaded, engine binary missing, and failure with reason.
- Engine lifetime: start the app with a model, close the window, confirm no
  `llama-server` process remains; repeat while the engine is still starting; repeat by
  force-killing the app from Task Manager.
- Port in use: start with the endpoint port already taken; the app opens and says so.
- Visual: run the app and look at each page in each state above at default and minimum
  window size, against the tokens table.
- `cargo check` clean of new warnings.
