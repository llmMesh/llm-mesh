# LLM Mesh — plan

Hamachi-for-local-LLMs: a desktop app (Windows + Linux) that uses the model servers
its user runs, lets friends join a network with an invite code, and exposes one local OpenAI-compatible
API that routes each request to whichever peer can serve it. Sticky routing: the same
conversation prefix lands on the same peer, so its KV cache stays warm.

Replanned 2026-12-22 against an audit of the code. The earlier plan's checkboxes overstated
what was built; the audit table below is the baseline.

## Decisions (2026-12-22)

- **UI: gpui, built with `gpui-component`** (crates.io, pinned to gpui =0.3.0). Sidebar
  dashboard: Network, Engines, Activity, Settings. No stencil migration.
- **Peer link carries LLM requests only**, over libp2p streams (already encrypted and
  peer-authenticated). No virtual LAN, no network adapter, no driver, no admin prompt.
  `src/tunnel.rs` stays parked behind the `Tunnel` trait for a possible later LAN mode.
- **No accounts.** There is no server, so no login/signup: first run asks for a display
  name and creates a keypair stored on this machine.
- **Local first.** The dashboard is built on real local state before any networking.
- **Engines are the user's own (owner, 2026-12-26).** The app brings, starts, stops and downloads none. It finds
  those that run on this computer, or is given an address on it or on the home network, and uses one only after the
  user said so. A friend's request never changes what is loaded; what is loaded is what is offered; no online model,
  no paid service. This replaces the engine boundary, the models beside the executable and the catalog.
- **Coordination stays serverless**: peers find each other through a public DHT, nothing we
  deploy. **Chosen by the owner on 2026-12-23: the public IPFS DHT through `libp2p`**, after
  the investigation and the home-line-to-phone tests (see Risks). Discovery stays behind
  one boundary, so a second network can be added later without touching the rest.
- **UPnP is used when the router offers it** (owner, 2026-12-23): the app asks the router
  for a port. It is a help, never a requirement: the app must connect without it.
- **Name (2026-12-22).** The app is not called PolyStrata; that is the engine. "LLM Mesh" is
  a working title until the owner picks a name. In the code it lives in `src/app_name.rs`.
- **Public repository (owner, 2026-12-28):** `llmMesh/llm-mesh` on GitHub, MIT. Since 2026-12-30 it is the only one:
  work goes through branches and pull requests there. The history before 0.2.0 is not in it, so commits that older
  notes name may not be found. The documentation is `site/`, at https://llmmesh.github.io/llm-mesh/. A tag `v…`
  there builds a draft release.
- **No installer (owner, 2026-12-26):** the app is handed out as a zip with the exe alone. Windows first.

## Where the code stands (audit, 2026-12-22; M1 and M2 modules updated the same day, M3 modules on 2026-12-23, M4 modules on
2026-12-24, M9 on 2026-12-27, M10 on 2026-12-28)

`cargo check` passes with no warnings; modules waiting for a later milestone carry an
explicit dead-code allowance in `main.rs` (`daemon` and `tunnel` are parked with no
milestone; the others name the one that revives them). 1,377 tests pass (911 app,
407 `mesh-net`, 59 `mesh-probe`). That is Windows. The
app was also built, tested and used on Ubuntu 26.10 (`reports/Linux window checks.md`); `mesh-net` also runs on Android.

| Module | Works for real | Hollow or broken |
|---|---|---|
| `core/` | One background thread owns all state, takes commands, publishes snapshots. Keeps which engines are used (`engines`), writes the proxy's table of what they have, and offers the networks what is loaded. Opens the endpoint, and applies a changed port when it is saved; a port that cannot be opened is reported as in use, not allowed, or other. Creates, joins and leaves networks, runs their node, follows the machines in them (`network`, `machines`), and tells the proxy whom it may ask and what members hear of this machine. `activity` keeps the last 200 requests, metadata only and in memory, and the figures of the three tiles. Reports a failed write of the settings. Tested without a window. | The limits of the endpoint are in `TODO.md`, "Known limits after M3". |
| `engines/` | What an engine is: its address (this computer or the home network, checked again at every connection), the search on the usual ports, and following one in use (every 5 s: what it lists, what is loaded, which kind it is). Knows Ollama, LM Studio, llama.cpp and vLLM; any other server with `/v1/models` works for its user, and is offered if it says what is loaded. Keys in `engine-keys.json`, apart from the settings. | Run against real llama.cpp and LM Studio only; the others are stand-ins made from their source. Limits: `TODO.md`, "Known limits after M9". |
| `core/updates.rs` | The update state of the core: what is known of a newer release, when it asks (30 s after the start or the first run, then daily, an hour after a failure, once after a long sleep), the wait of up to 30 min for answers to end, cancelling, replacing and restarting, and what a start after an update says (`--updated-from`, `--update-failed`). Saving settings meanwhile changes neither the update nor the sharing switch. Tested with a stand-in for the update thread and shortened times. | Seen for real on Windows: `reports/Update checks.md`. Limits: `TODO.md`, "Known limits after M11". |
| `config.rs` | `config.json`, written through a temp file; an unusable file is kept as `.bad` and the user is told. Also the per-user folder used when `config` beside the program cannot be, and read once for the settings of older versions. Files of older versions still load; what they say of the app's own engine goes with the next write. | No format versioning. |
| `settings_folder.rs` | The settings folder of both programs: `--config-dir PATH`, else `LLM_MESH_CONFIG_DIR`, else `config` beside the program's real place. Made private when it is made. The server refuses a folder it cannot use; the window falls back to the per-user folder only for the default one and puts `KEEP PRIVATE.txt` in the folder it makes beside itself. A default folder with none of the settings takes over those of an older version from the per-user folder, with `MOVED.txt` left there. | Never seen: the fallback on Windows, and an update that passes `--config-dir` on (`TODO.md`). |
| `proxy/` | An `axum` HTTP server on 127.0.0.1, on a current-thread `tokio` runtime in a thread of its own. Answers `/health` and `/v1/models` itself; a `POST /v1/…` of the user's own programs goes to the engine that has the model, unchanged but for the model's name, streamed piece by piece. What a friend or a web page sends is made anew from the parts that are known (`body.rs`), the engine is asked once more what it has loaded just before, and a friend's answer is cleaned of names, paths and errors (`outgoing.rs`). One of the four that generate text goes to a member of the user's networks instead, if it names a model that is not ready here and is ready there, or if this machine is busy and its user allows it (`choose.rs`); a conversation stays with the member that knows it (`conversation.rs`, `remembered.rs`), and up to three members are tried until an answer begins (`elsewhere.rs`); the members say what they have on status streams that the proxy keeps open (`statuses.rs`). A model name that is not served gets 404 with the list (case is ignored; a near name with another loaded copy's `:<digits>` or a wider name with another quantization also matches); no model gets 503. One generation at a time for each engine, each with a queue of 32; a client that leaves gives up its place and frees the engine. Refuses foreign `Host` and `Origin`. Sends the engine its key, and never the client's own `Authorization`. Tells the core about each request with metadata only. | Answers members of the user's networks too. An answer that breaks off after its first byte is not tried again; the engine's sign of life after 30 s of reading is such a byte. All request bodies held at once have at most 256 MiB, those of members at most 128 MiB of it; one more gets 503. A body that is still being read can take up to as much memory again, which is not counted. If its thread dies, the app still shows the port as listening. |
| `proxy/gate.rs` | The gate around the endpoint: counts the requests whose answer is still owed (the user's own and friends', until the answer has left), and lets none in between finding it idle and closing, so an update waits for them and their answers arrive whole; while it is closed a request gets 503 `restarting` with `Retry-After`. Tested with 50 clients at once and with slow readers. | — |
| `network/` | The networks file (`networks.json`: names, codes and which one is shown; 0600 on Unix), the friends met before (`friends.json`: ids, addresses and times, no code and no name), reading a pasted invitation, and the node's life: a thread of its own starts the node with the first network, has it join and leave, links it to the proxy and stops it with the last. A lock on `network.lock` keeps two copies of the app from using one identity. | Run with two copies of the app on one PC, not yet with two PCs. |
| `crates/mesh-net/` | The network layer, a library with no UI (M4; in the app since M5). An invite code is the network. A node keeps one identity, joins the public IPFS DHT as a client, holds two of the public relays, announces itself under a key made from the code with its addresses encrypted (`seal`), looks the others up with messages of its own (`node/dht`), tries friends it remembers first, and has each prove that it holds the code without sending it. Then it goes direct: on the LAN, by hole punch, or through a port the router opens. It closes connections it does not need. Status comes as snapshots. Replaces `identity.rs`, `node.rs` and `presence.rs`. | Depends on strangers' DHT servers and relays. Meant for about ten members a network. A pair that cannot connect directly is reported, not relayed. Whoever runs the servers next to a network's key can hide two members from each other until they have met once. What is left: `TODO.md`, "Known limits after M10". |
| `crates/mesh-probe/` | A command-line runner for `mesh-net`, for checks between machines. Builds for Android too (`tools/android-build.sh`); `tools/phone-check.sh` runs it on this machine and a phone at once. `ask` and `answer` stand in for either side of a request between machines, so the phone can meet the app. Never shipped. | — |
| `tunnel.rs` / `daemon.rs` | Creates boringtun sessions. | No packet is ever encrypted or sent through them. The "tunnel" test sends plain UDP on loopback. An ed25519 key is passed where x25519 is expected. Parked. |
| `update/` | No UI: which release counts (a newer tag `v` with three numbers, and an asset with the right name, SHA-256 and size), asking GitHub (`api.github.com`, 1 MB, 30 s, `User-Agent` `llm-mesh`, no other telling header) and downloading over HTTPS, checking the zip's size and SHA-256 and reading only `llm_mesh.exe` and `licenses.txt`, writing `.new`, the self-check, swapping with a hard link and renames, waiting for the new program's word and going back. The command line and the release file names are a contract with older versions. Offered on Windows x64 only. | Never seen: a disk without hard links, a proxy. Limits: `TODO.md`, "Known limits after M11". |
| `server/`, `bin/llm-mesh-server.rs` | The second program, without the feature `window` (M12): its command line, the settings folder beside the program and its rights, the way in for commands (a socket on Linux, a named pipe on Windows), the texts it prints, an orderly stop, the update at the start with counting and going back, and the Windows service. `core/lan.rs` holds the LAN switch and key. | Never seen: the service starting with Windows, and a shutdown of Windows during an answer (`reports/Server checks.md`). |
| `main.rs` | Resolves the settings folder beside the program, or one chosen by `--config-dir` or `LLM_MESH_CONFIG_DIR`, with the per-user folder as fallback, and takes over the settings of older versions from the per-user folder on the first start beside the program. Lets one copy at a time run for a settings folder (`instance.rs`): a second one shows the first one's window. Wires config, proxy, core and UI together. | Release builds have no console window, so everything written to stderr is invisible there; debug builds keep theirs. The Linux code for the local time has never been compiled. |
| `ui/` | Paper theme, sidebar, four pages: Network (this machine, and in a network its members with their model, state, queue, speed and link; dialogs to create, invite, join and leave), Engines (those in use with their models and whether they are offered, those found, a dialog to add one), Activity (three tiles, live table of the last 200 requests) and Settings; first run; renders snapshots only. | High-DPI unchecked. At 760 px the Activity page cuts a model name to a few letters (the tooltip has it whole). All 200 rows are rebuilt on every update: slow in debug, and taken as fine in release because an update takes about 7 ms without the GPU part and the window answered within 26 ms at worst while they scrolled; nobody has judged it by eye. |

## Architecture (target)

```
 OpenAI client ──► local proxy 127.0.0.1:4010 ──► router ──┬─► your engines
                                                           └─► peer (libp2p stream) ─► their engine
        UI (gpui) ◄── snapshots ── app core ── commands ──► engines · proxy · network
```

- **App core** — owns all state on a background runtime. The UI sends commands and renders
  immutable snapshots; it never blocks on I/O and holds no business logic.
- **Engines** — servers that the user runs, asked over HTTP and never started or stopped. The core keeps a table of
  those in use with their models; the proxy reads it. An engine that ends takes its models off the list, and brings
  them back with it.
- **Proxy** — a real HTTP server (`axum`) on a thread of its own: `POST /v1/…` (streaming
  and not), `/v1/models`, `/health`. Reads the JSON body to get the model and the
  conversation's fingerprint, sends one generation at a time to each engine with a queue of 32,
  streams the response through, and reports each request to the core as events with
  metadata only. The core tells it what is being served, with each engine's address and key, and
  hands it its listener.
- **Router** — see below.
- **Network** — persisted identity keypair; invite code = network id + secret; peers
  found through the public IPFS DHT (chosen 2026-12-23), behind a `Discovery`
  boundary so the rest of the app does not know which; then a direct membership handshake; peers exchange status
  (models, loaded model, queue depth, tok/s); requests travel over a libp2p stream to the
  peer's engine. NAT: identify + AutoNAT + relay client + DCUtR over QUIC and TCP, and a
  UPnP port request where the router answers one.

### Prefix-affinity routing

As built in M6; the design is `docs/superpowers/specs/2026-12-25-m6-routing-design.md`. A machine
answers one request at a time, so the choice looks at load as well as at who knows the conversation.

1. This machine answers if one of its engines has the model. When they are all busy, a request of its own
   goes to a member that is free, and keeps its place in the queue here meanwhile. Up to 0.3.0 this was a
   setting, off at first; the owner took it out (2026-12-30): whoever joins a network trusts its members.
2. Fingerprint = hash of the model's name and how the conversation begins (system prompt, first user
   message), from the parsed body. Tools are left out.
3. A table `fingerprint → member`, in memory, 1,000 entries, 10 minutes after the last use. The
   member that has the conversation is asked again, unless it has two requests or more above the
   least busy one that has not failed lately.
4. Otherwise the member with the least load; among equals a fixed order, by hash of fingerprint and
   member.
5. No connection, an end before the first byte, 404, 429 or 5xx → the next machine, three members at
   most. The same 5xx (but 503) from two in a row is about the request: nobody else is asked, and
   neither has failed. One that failed comes last for 30 s. Once the first byte is with the client,
   nothing is tried again.
6. Model absent everywhere → 404 with the list of models the network does serve.

### Finding peers

- Keys come from the invite secret by domain-separated derivation (HKDF): one key to
  announce under, a different one to prove membership. Seeing the public key must reveal
  nothing about the other.
- Each member announces itself as a provider of the network's key and looks up the other
  providers. No shared mutable record, so members cannot overwrite each other.
- What is announced is encrypted with a key from the secret (M10): only a holder of the code can read
  an address, or make an announcement that counts.
- On connect, peers run a challenge-response proving knowledge of the secret. Non-members
  are dropped before any status or request is exchanged, and are not told which network was meant (M10).
- Members met before are kept in `friends.json` and dialled first; an invitation carries the inviter's address (M10).

## Build order

Each milestone ends with a check that must be run, not assumed. Commit when it passes.

- [x] **R0 Housekeeping** (first task of M1's implementation plan). Remove the corrupt installer script's duplicate, clear the dead-code
      warnings that hide real ones, remove stray tracked files.
      *Done when:* `cargo check` is quiet enough that a new warning is noticeable.
      *Status 2026-12-22:* done. The installer script that is left has never been compiled;
      M8 rewrites it.
- [x] **M1 App core + dashboard shell.** `gpui-component` compiles and opens a themed
      window (first step; stop and reassess if it does not). App core with snapshots and
      commands. Engine supervisor. Sidebar with This machine, Models and Settings (Activity
      joins in M3). Models lists local GGUF files with load/unload, one resident at a
      time. Settings holds display name, port, model folder and engine path, persisted to
      a config file. First run asks for a display name; This machine shows engine, model
      and endpoint; the last model is loaded again at launch.
      Design: `docs/superpowers/specs/2026-12-22-ui-remake-design.md`.
      *Done when:* the spec's "How it is checked" section passes on Windows. That is:
      loading a model from the Models page shows Starting → Ready; the endpoint is
      copyable; closing the app while Ready or while Starting, or force-killing it, leaves
      no `llama-server` process behind; a taken endpoint port is reported and the app still
      opens; every page has been looked at in each state at the default and the minimum
      window size. A Linux build-and-look checkpoint precedes M4.
      *Status 2026-12-22:* done on Windows. Linux has never been built.
      Verified in the running app, debug build (M1's Task 11): engine lifetime (close while
      Ready, close while Starting, force-kill), port in use, a plain and a streamed
      completion and the 503 after Unload, reloading the last model, first run, and every
      state at both window sizes. Copy was pressed by hand in Task 8 and
      `http://127.0.0.1:4010/v1` read back from the clipboard; a gpui test has pressed it
      since.
      Verified in the running app, release build (final fix wave): one window and no
      console window, for the app and for the engine; the same three lifetime checks; a
      plain and a streamed completion; swapping between two models with never more than one
      engine; Cancel while Starting; saving another model folder with a model loaded, which
      stays listed and can be unloaded; the failed line on Models and Settings.
      Checked by hand in Tasks 8 to 10 on debug builds, not repeated in Task 11 or on the
      release build: Ctrl+1/2/3, Refresh, Open folder, and Browse (choosing and
      cancelling). Covered by automated tests only: the Tab order inside the pages, focus
      staying on a row after Load, and saving a valid engine path.
      Accepted: `llama-server` has a hidden `conhost.exe` child. Windows gives one to every
      console program started with `CREATE_NO_WINDOW`; it has no window and ends with the
      engine.
      Left at the time and fixed in M2: a double click on Load cancelled the load, and a
      loaded model could be listed twice when its path differed only in letter case.
- [x] **M2 Model downloads.** Catalog on the Models page; download with progress,
      pause, resume, discard, checksum.
      Design: `docs/superpowers/specs/2026-12-22-m2-model-downloads-design.md`.
      *Done when:* a model downloads from the page with live progress; pause then resume
      completes; a corrupted file is rejected; the downloaded model loads.
      *Status 2026-12-22:* done on Windows. Linux has never been built.
      Verified by hand on the release build, with Qwen3.5 2B from Hugging Face: live
      progress; pause, quit, relaunch and resume from the same size; closing the app during a
      download; a dropped connection (the app's own socket was shut down) pauses with its
      reason and resumes; the finished file has the catalog's SHA-256, loads and answers; a
      loaded model answers while another download runs; a file with one changed byte is
      rejected, deleted and never listed; a renamed model folder is reported, nothing is
      created, and its loaded model can be unloaded; every catalog row state at both window
      sizes; no engine left after closing while Ready, while Starting, or a forced kill; no
      console window; the engine log, and `Open log folder` after a failed load.
      Covered by automated tests only: a connection that goes silent without closing,
      a server that refuses, and a redirect loop. Of a full disk, only how the error is
      recognised and worded is tested.
      Seen on a debug build only: the notice that an unusable settings file was set aside,
      and the focus ring of a row that Tab scrolls to.
      After these checks a last round of fixes followed the whole-branch review: Tab after
      leaving a Settings field, the flush of a part file before it is verified, the
      double-click guard on `Open folder`, `Open log folder` and `Retry`, which folder the
      "couldn't open" sentence belongs to, and starting the file manager by its full path.
      The release build was not rebuilt or checked after that round in M2 (a later one was, in
      M3, `Open folder` included). Each fix has automated
      tests; only the Tab fix was also looked at, on a debug build. Starting the file manager
      by its full path was tried in M3's check, on the release build: `Open folder` and
      `Open log folder` each opened the right folder.
      Never tried: the 4B and 9B downloads (their sizes and checksums were compared with the
      host's, see `catalog.rs` above), and a disk without hard links.
- [x] **M3 Proxy + Activity page.** Real HTTP proxy with per-request stats; Activity page
      shows live requests, queue and tok/s.
      *Done when:* a streaming OpenAI client works through `127.0.0.1:4010`, the request
      appears live in Activity, and an unknown model returns 404 with the model list.
      Design: `docs/superpowers/specs/2026-12-23-m3-proxy-activity-design.md`.
      *Status 2026-12-23:* done on Windows. Linux has never been built: neither the M3 code
      nor the Linux code for the local time (`main.rs`) has ever been compiled there.
      Verified by hand on the release build, with `curl` as the client, Qwen3.5 2B, and
      scratch ports instead of 4010: `/v1/models` and every answer name the model, not its
      path; a streamed answer arrives piece by piece and shows live on the Activity page, then
      with its duration and speed; with one finished request the average is that row's speed;
      of three requests at once the second and third each started only when the one before had
      ended; `gpt-4o` gets 404 with the list; Ctrl+C in `curl` gives `Cancelled`, the engine
      is idle within a second and the next request starts; 503 with no model and, with
      `Retry-After`, while one loads; foreign `Origin` and `Host` get 403, a page on
      `localhost` is allowed; a changed port serves at once and the old one refuses; a taken
      port is rejected in its field; a port taken at launch is reported on the Activity page,
      and Save opens it once it is free; an engine stopped mid-answer gives
      `Failed · cut off`, and `Retry` recovers; no engine left after closing or a forced kill
      with a request in flight; the page at both window sizes with every kind of result, a four-digit token
      count, the tooltip, and the empty state; of 205 requests the newest 200 are kept and can
      be scrolled to. Marker words put in the prompts, and phrases of the answers, were
      searched for in the logs, the settings folders and the console output (one of the runs a
      debug build) and not found.
      After the engine died, only two moments were tried: a request sent at once got
      `Failed · 502`, one sent 16 s later got 503. What the code does: the app checks the
      engine every 200 ms and answers 503 once it has noticed; a request caught in between gets
      502, which can itself take up to 1 s (the connect limit).
      Scrolling 200 rows: they scroll, the last is reachable, and the window answered messages
      within 26 ms at worst meanwhile.
      *Fix wave after the whole-branch review, 2026-12-23:* the engine is started with a key per
      start and without its web page, and the proxy sends the key; a `model` that is not a string
      is skipped instead of built in memory; control characters in an asked name are replaced;
      a request that passed the model rule is recorded under the served name; `/v1/models`
      entries carry `created`; tests hold the loopback-only listener and the app's limits. The
      engine key was checked by tests against the real engine and by one hand run each on a
      debug and a release build: through the app a chat answers; straight to the engine's port
      a request without the key gets 401 and its web page 404; the key is not on the engine's
      command line nor in any file of the settings or log folder; a forced kill of the app
      leaves no engine. The key keeps web pages and other casual local clients out; a program
      running under the same user account could still read it from the engine's process.
      NOT VERIFIED by hand: how smoothly 200 rows scroll, by eye; `Ctrl+3` (posted key
      messages do not trigger it; UI tests only);
      the `openai` Python package (not installed on this machine; the proxy's tests and `curl`
      only); the refusals 413 and 429, a client that stops reading, and a port that is not
      allowed (automated tests only). A request in the first moments of a launch can be told
      `No model is loaded` instead of `still loading`; this was not seen in the launches tried.
      What is left: `TODO.md`, "Known limits after M3".
- [x] **M4 Network foundations** (headless). *First step, before any design:* investigate
      the public DHTs (see "Which public DHT" under Risks) and bring the owner a
      comparison with a recommendation; the owner picks one or several. Then: persisted
      identity, invite codes, fixed key derivation, discovery on the chosen DHT(s) behind
      one boundary, membership handshake, and the NAT traversal that choice needs (with
      libp2p: swarm with QUIC + TCP, identify, AutoNAT, relay client, DCUtR, public
      bootstrap).
      *Done when:* two instances on two different networks (e.g. home line and a phone
      hotspot) find each other from an invite code alone and complete the handshake; a
      wrong secret is rejected; tests assert on the verified values, not on "an event
      arrived".
      *Status 2026-12-24:* done. This PC on its home line and a phone on mobile data found
      each other from a code alone, proved membership and went direct, in all seven checks of
      the design: `reports/M4 two-machine checks.md`. Those checks found a restart that got
      stuck on a relay; fixed and checked again. An idle node keeps 3 connections and receives
      about 6 MB an hour. Not checked: the Windows firewall on (it was off), a port really
      opened by the router (it read *unavailable*, cause unknown), a network where punching
      fails, more than two members, Linux. The app does not use the crate until M5.
      What is left: `TODO.md`, "Review leftovers (M4)".
- [x] **M5 Peers in the product.** Status exchange; Network page with peers table (model,
      state, queue, RTT, direct or relayed); Create / Join / Invite flows; request
      forwarding to a peer.
      *Done when:* machine A with no model loaded gets a chat completion served by machine
      B through A's own local endpoint, and both UIs show it.
      *Status 2026-12-25:* done. Two copies of the app on this PC, over the public network, do what
      "Done when" asks, and a phone on mobile data asked the app and answered it:
      `reports/M5 two-machine checks.md`. Not checked: two real PCs, Linux.
      What is left: `TODO.md`.
- [x] **M6 Routing.** Fingerprint from the body, a bounded table with a time limit, load-aware
      choice, another machine when one fails, and a free member helps a busy
      machine; Activity shows which member answered, and who else got the request.
      *Done when:* a multi-turn conversation stays on one peer as it grows; killing that
      peer makes the next turn fail over; unit tests cover TTL, eviction and exclusion.
      *Status 2026-12-26:* done. Two copies of the app and a probe on this PC, over the public
      network: `reports/M6 routing checks.md`. Not checked: two real engines with one model, two
      real PCs, Linux. What is left: `TODO.md`, "After M6".
- [x] **M9 Engines are the user's own** (owner, 2026-12-26; in place of M7). The app brings, starts and
      downloads nothing: it finds the engines that run on this computer, or is given an address on the home
      network, and offers what they have loaded. No online model. Design:
      `docs/superpowers/specs/2026-12-26-own-engines-design.md`.
      *Done when:* two different engines run by hand answer the user and a friend, and no request of a friend
      changes what they have loaded.
      *Status 2026-12-27:* done, with two llama.cpp engines by the owner's wish, so with two of one kind:
      `reports/M9 checks.md`. Not run with it: PolyStrata, Ollama and the other engines (stand-ins), another
      computer. What is left: `TODO.md`, "Known limits after M9".
- [x] **M10 Strangers cannot get in the way.** Announcements that only holders of the code can make, friends
      remembered across restarts, no place and no network id for strangers. Before the app goes to people the
      owner does not know. Design: `docs/superpowers/specs/2026-12-27-m10-strangers-design.md`; plan:
      `docs/superpowers/plans/2026-12-27-m10-strangers.md`.
      *Done when:* two copies meet over the public network while 20 invented machines are announced beside them,
      and none of those is contacted; restarted, they meet from memory.
      *Status 2026-12-28:* done, on this PC and with a phone on mobile data and on the home Wi-Fi:
      `reports/M10 checks.md`. Older copies of the app do not find newer ones. Not tried: two real PCs in two
      homes. What is left, and what strangers can still do: `TODO.md`, "Known limits after M10".
- [x] **M11 Updates from within the app.** The app looks for a newer release, installs it on one
      click without cutting an answer off, and says when a friend's version does not fit. On
      Windows only: Linux offers no update. Design:
      `docs/superpowers/specs/2026-12-28-auto-update-design.md`; plan:
      `docs/superpowers/plans/2026-12-29-auto-update.md`.
      *Done when:* on Windows, an old copy updates itself to a newer one and keeps its settings,
      networks and engines; an answer in progress, to its user and to a friend, arrives whole; the
      failures in the design's table leave the old version in place; and a friend of another
      version is shown as such on the Network page.
      *Status 2026-12-29:* done, on Windows 10 and 11, with a stand-in for GitHub's release page:
      `reports/Update checks.md`. A copy that called itself 0.1.9 has installed the published 0.2.0 from the
      real GitHub. What is left: `TODO.md`.
- [x] **M12 On a server, without a window.** `llm-mesh-server`, a second program for Linux and Windows with nothing graphical
      in it: steered by commands, listens on the LAN with a key if asked, updates itself when it starts and goes back if that
      fails, runs under systemd or as a Windows service. Same core, network and endpoint as the window. Design and plan:
      `docs/superpowers/specs/2026-12-29-server-cli-design.md`, `docs/superpowers/plans/2026-12-29-server-cli.md`. Seen for real on
      Linux and on Windows, in a console and as a service: `reports/Server checks.md`. Released with 0.3.0 (2026-12-30).
- [ ] **M7 PolyStrata engine backend. Replaced by M9, not merged.** Spawn `PolyStrata/terminal/serve/server.py`
      (embedded Python + strata exe) behind the engine boundary; its FIFO feeds queue depth.
      *Done when:* the M3 check passes with the PolyStrata engine selected.
- [ ] **M8 Ready to hand out.** Needs nothing installed, runs once; since M9 the exe alone, without an engine; the owner makes the zip. Design: `docs/superpowers/specs/2026-12-26-m8-zip-design.md`.
      *Done when:* extracted into a new folder, without anything of this PC's set-up, it starts, uses an engine
      that runs there and chats; and a friend's PC does the same. The first half passed on 2026-12-26, before M9,
      with the engine of that time (`reports/M8 checks.md`); the friend's PC is open.
- [ ] **Linux** (not scheduled): first build, then an archive in the same way.
      *Status 2026-12-29:* the first build works, with a window, on Wayland and X11. The archive (`.tar.gz`, for Ubuntu
      22.04 and newer) was made and tried on 22.04 and 26.10; the workflows that make it have not run on GitHub, and
      nothing is released. What is left: `TODO.md`, "Linux checkpoint".

Later, not scheduled: virtual-LAN mode (wintun + boringtun behind `Tunnel`), relaying
through a member peer with bandwidth accounting, invite rotation and revocation.

## Risks and open questions

- **Which public DHT** (M4, first step). **Settled 2026-12-23: the owner picked the IPFS
  DHT through `libp2p`, with UPnP where the router offers it.** What follows is the record
  of how the question was put and answered. Candidates to investigate, not a shortlist: the IPFS Amino DHT (libp2p
  Kademlia), the BitTorrent Mainline DHT, and whatever else the investigation turns up.
  To compare for each: what a stranger's node may store and for how long (the IPFS DHT is
  believed to accept provider announcements but reject arbitrary value records; not yet
  confirmed); how fast a lookup is from behind a home router; how bootstrap works and who
  runs it; what it gives for NAT traversal (relays, hole punching) or leaves to us; what an
  observer learns about a network and its members; rate limits and abuse rules; the state
  of the Rust libraries on Windows and Linux; and whether using two at once buys reach or
  resilience worth its cost. The old network code (deleted in M4) assumed libp2p
  Kademlia value records; that is not a decision.
  *Investigated 2026-12-23 (desk research; nothing was built or run):* the comparison is in
  `reports/Public DHTs for peer discovery.md`, its sources in `research_notes/`. What it
  found, in short:
  - The IPFS DHT accepts provider announcements under any key and rejects arbitrary value
    records (only `/pk/` and `/ipns/`), so what the old `presence.rs` did could not work there. A
    machine behind a router must hold a relay reservation before it announces, or the
    announce is dropped without an error. About 3,000 servers; its bootstrap nodes changed
    hands in October 2026.
  - Mainline is far larger (millions of nodes) and its Rust crate is light, but it stores
    only an address and port (or a signed value of up to 1000 bytes) and introduces nobody:
    hole punching would be ours to build.
  - Only the IPFS network (through strangers' relays, limited to 2 minutes or 128 KiB) and
    HyperDHT (young Rust ports) both list members and introduce two machines behind routers.
    iroh does more with less code, on one company's relays, offered for hobby use.
  - `rust-libp2p` has no automatic relay finding: that would be the app's to write.
  - **`libp2p` 0.57.1 cannot be built together with gpui 0.3.0** (found 2026-12-23, when the
    dependencies were upgraded). `libp2p-swarm` 0.48.0 pins `wasm-bindgen-futures` to
    `=0.4.58` for browser targets, which needs `wasm-bindgen` `=0.2.108`; `gpui_platform_web`
    0.3.0 needs `^0.2.120`. Neither is compiled into our builds, but Cargo's one lock file
    must satisfy both. The project is on **0.56.0** (June 2025), the newest that resolves.
    Getting to 0.57 means a patched copy of `libp2p-swarm` in the repository, or waiting
    for a release of either side. This weighs on the pick: the report's recommendation
    assumed 0.57.1; the tests below ran on 0.56.
  - No home-to-phone-hotspot success rate has been published by anyone; the report's
    50 to 70 % is an estimate. Phone hotspots, more than the DHT, decide who connects.
  - **Tried for real on 2026-12-23** (`reports/Home line to phone connection tests.md`):
    this PC on its home line and an Android phone on mobile data, with two throwaway
    programs. `libp2p` 0.56 on the public IPFS DHT: 3 runs of 3 found the other side from
    a shared secret alone, were introduced by a stranger's relay and punched a direct
    connection (7 to 28 s from start; no ping lost). `iroh` 1.7 as the control: 3 of 3
    direct, in under a second, from a typed id. Both ends keep the same port towards
    every destination, so the hard kind of NAT is untested, as are other carriers, real
    traffic and a failed punch. The set-up is in `.spike/` (not in git) and can serve as
    M4's two-network check: the phone stands in for the second machine.
  - iroh 1.7.0, `mainline` 8.0.1 and `libp2p` 0.56 with QUIC, relay and DNS all resolve
    beside gpui 0.3.0 in the app's lock file (tried 2026-12-23); only `libp2p` 0.57 does not.
  - The report's recommendation, which the owner took for its first part: the IPFS DHT through `libp2p` as
    the one public network at first, invite-carried addresses, cached peers and mDNS beside
    it, Mainline kept ready as a second, iroh as the fallback. Mainline and iroh are not
    planned; they are what to look at if the IPFS network disappoints.
- **Public relays are limited** (short reservations, small data caps): fine for
  coordinating a hole punch, not for carrying inference traffic. When punching fails, v1
  reports "unreachable"; relaying through a member peer is a later item.
- **`gpui-component` on both OSes**: it pins gpui =0.3.0, which matches. It builds and
  runs on Windows (M1); Linux has not been tried.
- **Trust model**: anyone holding the invite can use every member's GPU. Revocation in v1
  means making a new network.
- **Hosted engines differ**: llama.cpp serves several slots, PolyStrata one sequence per
  server. Queue depth must mean the same thing to the router for both.
