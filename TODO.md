# TODO

Current work, in order. Milestone definitions and their "done when" checks live in PLAN.md.

## Issue #9 — Same model under different names

- [x] A small pure module (`src/proxy/model_name.rs`) for exact, near (a last `:<digits>` copy)
      and wide names: folder, `.gguf`/`:latest`, separators, trailing format/quantization, and
      joining a letter to a following digit; no model-family list and no dependency.
- [x] Routing chooses by near and wide names: own engine near first, then own loaded wide before
      a member, then a member wide, then own wide unloaded; `for_member` and `at_home` agree;
      conversations use the wide name; `is_untrimmed` stays strict; lists stay exact.
- [x] Engine gets its own id, member gets its own name in header and body; tests for the name
      table, routing choices and proxy names; `routing.md` and PLAN row updated.

## Settings folder beside the program (GitHub issue #3)

- [x] The app with a window takes `--config-dir PATH`, else `LLM_MESH_CONFIG_DIR`, else `config` beside the
      program's real place, prepared private as the server does. The per-user folder is the fallback only when
      the default folder cannot be used; a chosen folder that cannot be used stops the app with the reason.
- [x] Settings shows the folder, its warning, the fallback reason when there is one and *Open folder*. The app
      puts `KEEP PRIVATE.txt` in a folder it makes beside itself.
- [x] `Restart` passes a chosen `--config-dir` on to the new program and to the old one when it is brought back.
- [x] Run for real on Windows 10, a debug build (2026-12-30): `config` made beside the program and closed to others, *Open folder*,
      `--config-dir` with a new folder, and with one that cannot be used.
- [x] Seen for real on Ubuntu 26.10, GNOME on Wayland, a release build (2026-12-30): the same, with `--config-dir` in `/etc`; the
      notification for a folder that cannot be used; and the fallback, with its reason in Settings.
- [ ] Never seen: the fallback on Windows, and an update that passes `--config-dir` on.
- [x] The app with a window takes the settings of older versions over from the per-user folder by itself on its first
      start, with `MOVED.txt` left in the old folder. Seen on Ubuntu 26.10 and Windows 10 (2026-12-31), over the published
      0.4.0 with a network: with 0.4.0 still open, and with two starts at once.
- [x] The same after the *Update* button of 0.4.0: seen on the owner's Windows 10 (2026-12-31), settings identical and the network kept.
- [ ] The picture of Settings (`site/src/assets/settings.png`), taken again with the folder, without a personal path.

## Documentation: how machines connect

- [x] The page `internals/connections.mdx` with two drawings, the meeting and the links between apps. Seen built, light and
      dark, from 320 to 1280 pixels wide.

## Documentation site on llmmesh.app

- [x] The documentation site is built at the root and served at https://llmmesh.app by a Cloudflare Worker with static
      assets (`site/cloudflare.config.ts`), deployed on each push to `main` by `.github/workflows/site.yml`.
- [x] Seen for real (2027-01-02): the site and a page under it served over HTTPS at https://llmmesh.app, deployed by the
      workflow from `main`.

## Scan of pull requests for secrets

- [x] The workflow `secrets.yml` runs gitleaks on each commit of every pull request, documentation included.
- [x] The check `gitleaks` is required for `main` (2026-12-31).

## Machines behind a VPN

- [x] Two Linux machines behind two Mullvad servers and a Windows PC on the home line, with 0.5.0, server and app (2026-12-31): all
      three pairs direct within 8 s, all requests answered: `reports/Mullvad three-machine checks.md`.
- [ ] Not tried: two machines behind the same VPN server, a VPN that drops or changes its server while the app runs, Mullvad's own
      app, a NAT that changes ports, a line without UDP.

## Done — UI remake design

- [x] Settle the visual style: sidebar dashboard, Paper.
- [x] Approve the UI remake design doc
      (`docs/superpowers/specs/2026-12-22-ui-remake-design.md`).
- [x] Write the M1 implementation plan (`docs/superpowers/plans/2026-12-22-m1-dashboard-shell.md`).
- [x] Review the plan and choose how to run it.

## R0 Housekeeping

- [x] `installer/llm-mesh.nsi` is corrupted (duplicated body, stray tags): reduce to one
      valid script, or delete until M8 rewrites it.
- [x] Clear dead-code warnings (32) so new ones are visible.
- [x] Remove `.tmp/xmas-tree.svg` (tracked, unrelated) and ignore `.tmp/`.

## M1 App core + dashboard shell

- [x] Add `gpui-component`; prove it compiles and opens a themed window on Windows.
- [x] App core: state snapshot, commands, background runtime; UI subscribes.
- [x] Engine supervisor owning the `llama-server` child (no orphan on exit).
- [x] Engine tied to the app's lifetime (Job Object on Windows) and on a free port.
- [x] Sidebar shell in the Paper theme: This machine, Models, Settings.
- [x] Models page: local GGUF files, load/unload, one resident at a time.
- [x] Settings and first run, persisted to a config file.
- [x] Check: Starting → Ready shown; no leftover process on close (Ready or Starting) or
      force-kill; port-in-use reported, not a panic.
- [x] Check: Copy pressed in the running app and the endpoint read back (Task 8).
- [x] Final fix wave after the whole-branch review, checked on a release build.
- [x] The engine's hidden `conhost.exe` child is accepted (no window; see the M1 status in
      PLAN.md). M1 is ticked there.

## Next

- [ ] Linux checkpoint. Built, tested and used in a virtual machine with Ubuntu 26.10 on 2026-12-28, on Wayland and on
      X11: `reports/Linux window checks.md`.
  - [x] build and run on Linux, and look at every page; until then the build had no window there, and did not say so
  - [x] `a_file_that_cannot_be_written_is_noticed_and_the_network_works` failed there
  - [x] the local time (`main.rs`): right on Activity, in another time zone too
  - [x] gone with the app's own engine and downloads: the parent-death signal, `xdg-open` and its child, the file and
        folder pickers, the sort of the model list, the branch in the `process.rs` test
  - [x] a second start shows the window of the first copy and ends: it tells the first over a socket in the settings
        folder (`src/instance/socket.rs`), which raises its own window (`src/ui/raise.rs`). Started from a terminal on
        Wayland there is no permission to hand over, and GNOME only says "LLM Mesh is ready"
  - [ ] Ctrl+1 to Ctrl+4 do nothing on a French keyboard; with Shift they work. Fine on QWERTY
  - [x] something to download: a `.tar.gz` built on Ubuntu 22.04 (owner, 2026-12-29), with the desktop entry, the icon and
        the licences: `tools/linux-archive.sh`, and jobs in both workflows, which have not run on GitHub yet
  - [x] on Ubuntu 22.04 with X11 and the software Vulkan driver the window stays empty: a fault of Mesa before 24.1, not
        ours, and left as it is (the report says how it was found). A graphics card not tried
  - [x] when the window cannot open, a notification says so and names the driver to install (`src/ui/no_window.rs`)
  - [ ] with a dialog open, the upper corners of the window are a little too dark
  - [ ] the tests of `mesh-net` need more than 1024 open files (`ulimit -n`)
  - [x] four tests that failed now and then on a busy machine, each because of what the test took for granted
        (2026-12-29): `whatever_is_pasted_is_dealt_with_at_once` (one limit for 13 texts),
        `a_node_says_where_it_is_while_it_is_online` (the library tells of the place before it listens there),
        `what_is_found_waits_for_no_silent_server` (a server was not done reading) and
        `a_friend_that_crashed_and_comes_back_through_a_relay_gets_both_again` (looked for the old link after the node
        had closed it for the new one)
  - [x] a fifth, seen on the PC: `no_server_and_no_stranger_is_told_an_address_of_this_machine` took a stranger's own
        address for one of the node, when it had the same number at the other protocol (2026-12-29)
  - [ ] that same test failed once more after its repair, when the whole suite ran in many parts at once: a stranger
        had heard something that looks like an address of the node (`addresses.rs:292`). Alone it passed 61 times of 61.
        Not explained: make the failure say which address and which stream, then find out if it is chance or a leak.
        Once more on 2026-12-30, on Windows at GitHub (`no_server_and_no_stranger_is_told_an_address_of_this_machine`)
  - [ ] `relay_first_holds_for_members_with_an_open_address` (`direct.rs:197`) failed once in the same way of running, on
        2026-12-29: only the direct link was seen, not the relayed one before it. Alone it passed 18 times of 18.
        Again on 2026-12-30, whole suite in parts; alone 8 of 8. The cause was not looked for
  - [ ] seen on 2026-12-30 with the whole suite in parts on a busy PC, each fine when run alone; causes not looked for:
        `two_shared_networks_with_different_direct_addresses_end_with_one_link` (`shared.rs:370`: 31 s with one network), twice,
        alone 20 of 20; `a_friend_who_comes_through_the_relay_gets_one_after_the_proof` (`addresses.rs:372`), once, alone 5 of 5
  - [ ] `both_dial_at_once_and_one_link_stays` (`memory.rs:367`) failed once on GitHub's Windows (2026-12-31): not verified
        within 30 s. It passed when run again; cause not looked for
  - [ ] not looked at: a graphics card, a scaled screen, KDE, two real machines
- [x] M2 Model downloads (catalog, progress, pause, resume, checksum). Done on Windows; what
      was checked and how is in PLAN.md.
  - [x] Design approved (`docs/superpowers/specs/2026-12-22-m2-model-downloads-design.md`).
  - [x] Implementation plan written (`docs/superpowers/plans/2026-12-22-m2-model-downloads.md`).
  - [x] Owner reviews the plan.
  - [x] Tasks 1 to 11 of the plan.
- [x] M3 Proxy + Activity page (real HTTP proxy, per-request stats). Done on Windows; what
      was checked and how, and what was not, is in PLAN.md.
  - [x] Design approved (`docs/superpowers/specs/2026-12-23-m3-proxy-activity-design.md`).
  - [x] Implementation plan written (`docs/superpowers/plans/2026-12-23-m3-proxy-activity.md`).
  - [x] Owner reviews the plan.
  - [x] Tasks 1 to 8 of the plan.
  - [x] Fix wave after the whole-branch review.
- [x] M4, first step: investigate the public DHTs (candidates, criteria: PLAN.md, Risks,
      "Which public DHT"); comparison and recommendation to the owner. Done 2026-12-23 as
      desk research: `reports/Public DHTs for peer discovery.md`, notes in `research_notes/`.
- [x] Dependencies upgraded (2026-12-23): libp2p 0.56.0, tokio 1.55, ureq 3.6, sha2 0.11,
      chacha20poly1305 0.11 (gone again with the old network files, M4), ed25519-dalek 3,
      getrandom 0.4, windows-sys 0.101; `rand_core` dropped. libp2p 0.57.1 is blocked by gpui 0.3.0 (PLAN.md, Risks).
- [x] Owner picked (2026-12-23): the public IPFS DHT through `libp2p`; UPnP used where the
      router offers it.
- [x] The report's two-machine tests 1 to 3 as throwaway programs, run 2026-12-23 between
      this PC (home line) and an Android phone over adb (mobile data): both `libp2p` 0.56 on
      the IPFS DHT and `iroh` 1.7 reached a direct connection in 3 runs of 3. Results:
      `reports/Home line to phone connection tests.md`. Not done: keeping relays for 24 h,
      other carriers, a NAT that changes ports, real traffic, Mainline (test 4), a clean
      Windows account (test 5), no bootstrap nodes (test 6).
- [x] M4 Network foundations (identity, invites, discovery, handshake; two-network proof).
      What was checked and what was not: `reports/M4 two-machine checks.md`.
  - [x] Design approved (`docs/superpowers/specs/2026-12-23-m4-network-foundations-design.md`).
  - [x] Implementation plan written (`docs/superpowers/plans/2026-12-23-m4-network-foundations.md`).
  - [x] Owner reviews the plan.
  - [x] Tasks 1 to 10 of the plan, the whole-branch review and its fix wave.
  - [x] Task 11: two-machine checks with the phone, and the record.
- [x] M5 Peers in the product (status exchange, Network page, request forwarding).
  - [x] Design approved by the owner: `docs/superpowers/specs/2026-12-24-m5-peers-design.md`.
  - [x] Implementation plan, reviewed by the owner: `docs/superpowers/plans/2026-12-24-m5-peers.md`.
  - [x] Two whole machines against each other on 127.0.0.1, but for the window and the engine:
        `src/whole_machines.rs`.
  - [x] `mesh-probe ask` and `answer`, and `tools/phone-check.sh` with either on the phone.
  - [x] The whole-branch review and its fix wave.
  - [x] By hand: two apps, ten quiet minutes (`reports/M5 two-machine checks.md`).
  - [x] By hand: the phone asks, the phone answers, on mobile data.
- [x] M6 Routing (body fingerprint, sticky TTL, load-aware, failover).
  - [x] Design approved by the owner: `docs/superpowers/specs/2026-12-25-m6-routing-design.md`.
  - [x] Plan approved by the owner: `docs/superpowers/plans/2026-12-25-m6-routing.md`.
  - [x] Tasks 1 to 4: conversations are recognised and stay with their member, and another machine takes over.
  - [x] Task 5: the setting, off at first: a free member may answer when this machine is busy. Taken out after 0.3.0 on the
        owner's word: it is always so.
  - [x] Task 6: three whole machines in a test, `src/whole_machines.rs`.
  - [x] Task 7: the checks by hand (`reports/M6 routing checks.md`).
  - [x] The whole-branch review and its fix wave.
- [x] M9 Engines are the user's own (owner, 2026-12-26). Replaces M7, which was built on a
  branch of its own, never merged, and deleted on 2026-12-27 with the owner's agreement.
  - [x] Design approved by the owner: `docs/superpowers/specs/2026-12-26-own-engines-design.md`.
  - [x] Plan approved by the owner: `docs/superpowers/plans/2026-12-26-own-engines.md`.
  - [x] Built, reviewed, and run by hand with llama.cpp: `reports/M9 checks.md`.
  - [x] Owner: the new wording of `AGENTS.md`, and the end of the branch `m7-polystrata`.
  - [ ] Run by hand with Ollama, PolyStrata, and an LM Studio with a chat model loaded.
- [ ] M8 Ready to hand out, for Windows. No installer; the owner makes the zip (owner, 2026-12-26).
  - [x] Design approved by the owner: `docs/superpowers/specs/2026-12-26-m8-zip-design.md`.
  - [x] Plan approved by the owner: `docs/superpowers/plans/2026-12-26-m8-zip.md`.
  - [x] Task 1: the engine beside the exe.
  - [x] Task 2: one copy at a time.
  - [x] Task 3: the icon and the properties of the exe.
  - [x] The C++ runtime is inside the exe: a new Windows does not have it.
  - [x] Run from a new folder with its own engine, without this PC's set-up: `reports/M8 checks.md`.
  - [ ] The same on a friend's PC, since M9 with an engine of the friend's own.
- [ ] M11 Updates from within the app, on Windows (design `docs/superpowers/specs/2026-12-28-auto-update-design.md`,
      plan `docs/superpowers/plans/2026-12-29-auto-update.md`). On Linux nothing is asked and there is no switch.
  - [x] Design approved by the owner.
  - [x] Plan approved by the owner.
  - [x] Tasks 1 to 9 of the plan: which release counts, replacing the program, asking GitHub, the gate that waits for
        answers, the core, the line and Settings, friends of another version, names that last, and releases and
        documentation.
  - [x] Task 10: seen for real on Windows, with the window, and once against the real GitHub: `reports/Update checks.md`.
  - [x] An update to a published release: a copy that called itself 0.1.9 installed the real 0.2.0 from GitHub on Windows 10,
        and Windows did not warn: `reports/Update checks.md`.
  - [x] 0.4.0 is published on 2026-12-30; all four downloads were checked. The published 0.3.0 server updated itself
        to it on Windows 10 and Linux, and the owner updated the app with a window to 0.4.0 with its *Update* button
        and it went well. The first update that starts from a published release is done.
  - [x] 0.5.0 is published on 2026-12-31; all four downloads were checked. The published 0.4.0 server updated itself
        to it on Windows 10 and Linux.
  - [ ] One update on Windows 11. Raise the version in `Cargo.toml` before the tag; the workflow refuses another one.
  - [x] The picture of Settings (`site/src/assets/settings.png`), taken again with *Look for new versions*, and once more without the
        switch for busy machines (2026-12-30).
  - [x] 0.2.0 is published (2026-12-29), for Windows and Linux, with the notes of `docs/releases/0.2.0.md`. Both downloads were
        checked: fingerprint, `--self-check`, and the window and endpoint of the Windows one.
  - [ ] The owner, once: turn on immutable releases on GitHub, and two-step sign-in for every account that can
        publish (the design's "Releases"). Neither is needed for the app to work.

- [ ] M12 LLM Mesh on a server, without a window (design `docs/superpowers/specs/2026-12-29-server-cli-design.md`, plan
      `docs/superpowers/plans/2026-12-29-server-cli.md`).
  - [x] Outline approved by the owner, who asked for plan and implementation to follow.
  - [x] Tasks 1 to 10 of the plan, written by omp and read by Opus.
  - [x] The whole branch read by a fresh Opus; its ten faults are corrected.
  - [x] Seen for real: Linux under systemd, two servers in a network, Windows in a console and as a service
        (`reports/Server checks.md`). The service had never been installable; corrected.
  - [ ] Never seen: the service starting with Windows, and a shutdown of Windows during an answer.
  - [x] The first release with the server: 0.3.0, published on 2026-12-30. All four downloads were checked: fingerprint and
        `--self-check`; both servers and the window of the Windows app started, answered and stopped.
  - [x] The wording of `AGENTS.md`: two programs (the owner's word, 2026-12-30). `master` with the faster tests is merged in.
  - [x] The first pull request (#4), merged on the owner's word (2026-12-30).

## M1 follow-ups

Found in the M1 review and deliberately left. Each has the milestone that takes it.

- [x] M2 entry conditions (before M2 adds to the core or the config):
  - [x] a double click on Load starts and then cancels the load (Load, Cancel and Unload
        share one spot): ignore the second click of a double click on a model row
  - [x] a loaded model is listed twice when its path differs from the scanned one only in
        letter case, or is relative: compare paths the way the file system does
  - [x] poll the engine by deadline, not only when the command queue is idle
  - [x] run the `--version` probe and the health check off the core loop
  - [x] every new `Config` field carries `#[serde(default)]`
  - [x] a snapshot state that tells "model folder unavailable" from "empty", and an Open
        folder that reports failure
  - [x] tell the user when the config cannot be written or was set aside
  - [x] an engine log file (stderr to a file, never a pipe)
  - [x] move the gpui tests out of `src/ui/app.rs`
  - [x] the focus ring is clipped on the last list row
  - [x] the placeholder after clearing a custom engine path
  - [x] text typed during a slow save
  - [x] a Settings error stays until the next Save
  - [x] a long path breaks after the drive letter
  - [x] the real-engine test prints a line when it skips
- [x] M3 (proxy replacement): the old proxy is gone, and these with it:
  - [x] thread exhaustion in `serve`
  - [x] the upload helper can stay stuck in `write_all`
  - [x] response bytes possibly dropped after an upload error
  - [x] an unreachable engine port takes 2 s to answer 503 (now 502, after at most 1 s)
  - [x] the remaining proxy test gaps (the engine-readiness ones moved to M7)
  - [x] requests from web pages to the loopback endpoint (Origin, DNS rebinding), and to the
        engine's own port, which answered any page (found by the final review): the engine is
        started with a new key at each start and without its web page
- [ ] M8:
  - [x] single-instance guard
  - [x] unique `.bad` names; also, an unusable settings file that could not be renamed was
        overwritten by the next save, although the notice says it was kept
- [ ] Owner decisions:
  - [ ] the app's name: "LLM Mesh" is only a working title
  - [ ] a hand-edited config is not validated on load (for example `"port": 0`)

## Known limits of the Network page (M5)

- The menu beside the title has no arrow keys. Tab, Space, Enter and Escape work.
- After the last network is left and the file could not be written, nothing tries the save again:
  no node runs whose start would. The network is back at the next launch.
- A network that was left here while the file could not be written, and was then left and joined
  again by another copy of the app, is taken out of the file by the next save here. Saving the time
  of joining with each network, and the time of leaving in `left`, would settle it.
- Letters of other alphabets that look like Latin ones are not caught in names: a machine that calls
  itself `You` or `This machine` with one of them gets no end of its id behind the name.
- With *Another copy of this app is using your networks* and five other machines, *Retry* is below the
  fold in a window 760 px wide: one has to scroll to it.
- A code with one wrong character and no hyphens (with blanks, for example) can get into a network's
  name, and whoever gets an invitation to that network can put it right in about a thousand tries. It
  takes a person who pastes a damaged code where the name goes. Repair: reduce the name to the
  characters of a code, and refuse it if any 32 in a row are within one changed character of a code
  whose check holds.
- A letter with an accent can be one character or two ("Zoé" in its two spellings). Two machines
  called so look the same and count as two names, so neither gets the end of its id. Telling them
  apart takes a dependency for Unicode's normal forms.

## Known limits of the streams between members (M5)

- A stream that waits for the proof of its peer does not keep a surplus connection from being
  closed, and is lost with it. It has its 2 s only from when it is given out. It takes both at
  once: a proof that needs more than 5 s, and two connections of the same kind.

## After M6

Found while M6 was built, and left.

- A request that waits at a member while this machine has become free does not come home.
- More than seven requests at one member at once make it drop streams, and a member that works is then
  marked as failed for 30 s.
- A slow refusal holds up the next try by up to 5 s.
- When nobody is left while the model here loads again, the client gets 502, not 503 "loading".
- A client that leaves at the very moment a member fails can still have its text go to the next one.
- The fingerprint of a body of 16 MiB is made on the proxy's one thread (tens of milliseconds, estimated).
- A status that a member sent just before our request arrived resets what counts as sent there, so for a
  moment that member looks free.
- When two members give the same 5xx and neither refusal could be kept (it broke off, was too long or too
  slow), the client is told that the machine could not be reached, though two were.
- Two members in a row whose engines have just died both say 502, which counts as the request's fault, so
  a third is not asked.

## Known limits after M10

What strangers can still do is in the design (`docs/superpowers/specs/2026-12-27-m10-strangers-design.md`). Beside that:

Meeting
- Two connections to a relay at which this machine reserves: public relays may pass a caller to the wrong one, which
  refuses, and the caller waits 30 s. Since `e0026a7` there is one, but two can still come up for 2 to 3 s
  (`node/relay_dials.rs`):
  - after a change of network, when friends are dialled through the lost relay before this machine asks it again. Repair:
    begin the hold of 3 s when the last connection to the relay closes;
  - our own dial takes over 3 s and still succeeds; a remembered relay dialled us, or was reached by its DNS name; a
    holder of the code announces the relay as a member.
- Smaller ones there: the connection that the library itself dialled in a race is closed as the surplus one; a dial to a
  relay through another relay counts as a dial to it (l. 369); `relays.rs:219` takes a relayed connection for a direct
  one; an ask that joined an old dial to the same address ends with it.
- After a sleep that cost both relays, the relay remembered for the next start can be one that is no longer in use
  (`node/relays.rs:304`: only the remembered one may keep `has_brought_a_friend`). Friends that know this PC only by the
  relay in use then find it by the search.
- An invitation with a link behind it that has a UUID is called mistyped (`src/network/invitation.rs:59`).
- One identity on two PCs (the settings folder was copied): the two take the link to a friend from each other
  about every 30 s. If the friend can only be reached through a relay, it was seen linked for 5 s and then not for 36
  to 65 s. The cause of that was not looked into, nor whether it is older than M10.
- A PC whose clock is more than 90 days ahead for one start forgets all its friends. They are found again by the
  search. One whose clock says 1970 is dialled by the schedule only.
- An invitation that is pasted again after a restart, before the first meeting, does not use its way. One without a
  way, followed by text with a colon, is not read.
- Two friends that both have IPv6 only cannot meet through a relay that is announced at its IPv4 address.
- The dial on the home network ends if another machine answers at the same private address.
- A TCP punch fails where the listener's router lets in only the port that it dialled itself. QUIC is tried too.
- After coming online too soon, a machine dials its friends again only at the next change or by the schedule.
- A dead friend may read *No direct link* before it reads *Offline*.
- Many shared networks with different lists of friends may use up a friend's share of 8 connections being made.
- A relay with hundreds of ports, the cost of `relay_dials`, the size of identify's cache, and that no surplus
  connection is closed while any search runs: seen in the review, small, left.

Files
- `mesh-probe` does not lock its folder: two in one folder overwrite each other's `friends.json`.
- Two copies of the app, neither of them in a network, can lose friends that the other one kept.

Tests that can fail by chance on a loaded PC
- `an_answer_arrives_after_its_stream_was_dropped_over_tcp`; one wait of 4 s in `src/network/life/tests.rs`.
- `members_are_told_when_the_last_network_is_left_but_not_when_the_app_ends` (`src/network/life/tests.rs`, "one has left, the
  other is away"), seen on 2026-12-29 before and after the updates; the cause was not looked for.
  Again on 2026-12-30 with the whole suite in parts; alone 9 of 9.
- `a_member_that_asks_before_it_is_verified`, once, not again in 40 runs: probably a better connection takes the place of the
  one that carries the streams, which nobody holds yet.
- `it_says_truly_how_busy_it_is` (`mesh-probe`): its stream of statuses ended early once, not again in 43 runs.
- `a_search_goes_on_while_the_network_changes` (`mesh-net`): found nobody, once in a whole run on Linux (2026-12-30), not
  again in 2400 runs at 28 at once; the cause is not known.
- `two_shared_networks_with_different_direct_addresses_end_with_one_link` (`mesh-net`): once on Windows, beside other builds
  (2026-12-30); the cause was not looked for.
- `a_hole_punch_after_a_change_is_offered_the_new_addresses`, once with thirteen test programs at once: a node did not start in time.

Faster tests, step 4 of `reports/Test speed.md`, once the server mode is merged

- [ ] The node's times (idle, ping, retry, lookup) as test settings, shorter in the tests that wait for them. Keep one real
      test for each shipped time, and check the constants against each other in a unit test.

## Known limits after M3

- A client that left after sending more than 64 KiB of extra bytes is noticed only on a failed
  write or when the engine finishes.
- If the proxy's thread dies, or a new listener cannot be handed over to it, the app still
  shows the port as listening. After a failed hand-over, saving another port recovers; after
  the thread's death only a restart does.
- A port changed away and straight back can read "in use" for a moment; Save again.
- Memory is bounded only by 64 connections with bodies of up to 64 MiB each.
- The 200 rows are rebuilt on every update: slow in debug. That it is fine in release rests on
  about 7 ms per update without the GPU part, and on the window answering within 26 ms at worst
  while they scrolled; nobody has judged it by eye.
- At 760 px the model name is cut to a few letters; the tooltip gives it whole.
- At 760×520 the *Save* of Settings is below the edge until one scrolls or tabs to it.
- By decision, static labels (the names of tiles and columns) may be literals in the view; all
  other words come from `present/`.

## Known limits after M8

- Two copies run with one settings folder only in these cases (M8): the first has no window for 10 s, or
  runs in another Windows session, or could not write `app.pid` (Windows) or open `app.sock` (Linux); the folder
  cannot be locked or written. A copy that started without the lock is not seen
  by later ones either. Such copies share the settings:
  the one that saves last wins, but neither writes over keys or networks that it has not read.

## Known limits after M9

What a friend's request can still do:

- **Ollama can load the *same* model again** for a friend's request, if the user loaded it with options of their own,
  such as a longer context: the friend's request names none. It is never another model.
- A model that the engine drops in the millisecond between the app's last look and the request can be loaded again.
- A server that quietly passes requests on to an online service cannot be told from an engine.
- An engine that puts the path of its model into a field of the answer that nobody expects, or an error into one of its
  `choices`, shows it to the friend. None is known that does.
- Using an engine is consent to its address, not to a program: another server that later runs there is used and offered.

What is not offered or not found, though it could be:

- An engine that does not say what is loaded is *Only for you*, except vLLM, and llama.cpp with one model (2026-12-27).
  GPT4All, Jan and others are among these.
- GPT4All does not say which of its models are online, so the user's own requests can use one; a friend's never.
- An engine that wants a key is not found by the search; its address can be typed.
- A name that also has a public address (IPv6 at home) is refused; the IPv4 address works. So are `100.64.0.0/10`
  (Tailscale) and an engine that listens on `::1` only is not found.
- At most 1,000 models of an engine are read, and 32 offered.
- KoboldCpp shows as Ollama, as it answers like one. An Ollama that holds only `vllm/…` models can pass for a vLLM.
- An Ollama or LM Studio that takes over the address of an unknown engine, with the same list and without a pause, is
  recognised after up to a minute.

Through a friend's machine:

- Claude Code may not shorten its conversation by itself when it gets too long: it seems to look for other words than
  the app's. `logit_bias` as a list of pairs, and rare kinds of content, are refused.
- `anthropic-beta` and other headers of the client do not reach the engine.

Others:

- A computer in the home network that goes to sleep during an answer is noticed after about a minute.
- An engine gets one request at a time, also one that could take several.
- Of two busy engines with one model, requests wait at the first in the list.
- A web page on localhost may use the four paths that generate text, `count_tokens` and `embeddings`, no more.
- A screen reader finds only the models that are on the screen; a page cannot be scrolled by the keyboard alone.
- A button in view but under 3 px from the edge is not scrolled, so its focus ring can be cut.
- The refusal of an old key can show for a moment after a new one was saved.
- A valid settings file that is locked by another program at launch is set aside like a corrupt one.

## Known limits after M11

- A new version that starts well once and then fails at a later start is not taken back; the old one is gone by then.
- On a disk without hard links, replacing the program takes two renames, so for a moment far below a second only the
  program named `.old` is there, to be started by hand.
- A proxy that Windows sets for each protocol, or that comes from a script, is not used. The variable `HTTPS_PROXY` and
  the like, if set, go before the setting of Windows.

## Rules for later versions (M11)

- Settings and network files that a new version writes must be readable by the one before it, or the way back after a
  failed start loses them.
- `--self-check`, `--updated-from`, `--update-failed`, the word `started` that a started program says on standard
  output, and the names of the release files are a contract between versions: an old app uses them on a new one.
- Whoever changes what machines say so that older copies cannot follow raises the number of that protocol:
  `/mesh-net/member/3` or `/mesh-net/http/1`. That includes a change to `STATUS_PATH` or to how announcements and proofs
  are made. A comment at both constants says so.

## Review leftovers (M3)

Found in the M3 reviews and left. Each has the milestone that takes it.

- [ ] Left by M5 (peers through this proxy):
  - [ ] who served, in the event and in the row: "Served by" says `This machine` also for rows
        nobody served (cancelled while queued, `Failed · 502`)
  - [x] a client that closes right at `data: [DONE]` can read `Cancelled`, without figures
  - [x] the memory bound of 64 connections × 64 MiB
  - [ ] cross-site GETs without `Origin` reach `/health` and `/v1/models` (the page cannot read
        the answer)
  - [ ] a large answer to a slow client that is still reading is less covered by tests
  - [x] `src/proxy/tests.rs` is about 2,000 lines: split it
  - [x] `Serving` as a list (M9)
  - [ ] a member that keeps sending requests that are refused can push this machine's own out of
        the 200 rows of the Activity page, and keeps the core busy: one event, one new set of rows
        and one snapshot for each. Repair: keep the refused rows of members to a share of the 200,
        or fold the repeats of one member into one row
  - [ ] a member that is asked and sends nothing but `103` heads without end keeps the proxy's
        thread busy, though the others still get their turns: for 45 s of a status stream, and for
        a request until its client leaves
- [ ] After M6 (Activity with peers):
  - [ ] the width test exempts the longest result cell
  - [ ] `rows_show_what_the_snapshot_holds` proves nothing for `Queued` and `Model`
  - [ ] the view compares cells with `present::DASH`
  - [ ] 200 rows are rebuilt on every update
  - [ ] no date in the Time column, although 200 rows can span days
- [ ] M8 (packaging): a signal from the proxy to the core when its thread dies or a listener
      cannot be handed over (today the port still shows as listening)
- [ ] First Linux build: a range test for `local_time()`
- [ ] Owner decisions, unscheduled:
  - [ ] the listener is IPv4 only, while `Host: [::1]` is allowed: a client given `localhost`
        that tries `::1` first is slow or fails
- [ ] Owner, by hand:
  - [ ] `Ctrl+3` and `Ctrl+4` on the keyboard
  - [ ] one streamed chat through a real OpenAI SDK

## Review leftovers (M4)

Found in the M4 reviews and left. Each has the milestone that takes it.

- [ ] Left by M5 (peers as they are shown):
  - [x] a "left" message: on `leave`, a connection still being made, or a peer the leaver has not
        verified yet, can keep a stale *verified* at the other end for as long as it lasts
  - [x] after a restart or a change of network without a clean close, `close_lesser_links` closes
        the new relayed link and keeps a direct one that is dead but not yet known to be
  - [x] after both ends restart, the pair can stay relayed for about 10 s before the hole punch:
        it waits for this node's own dial to an old relay address to time out (seen in 2 of 4
        restarts, 2026-12-24)
  - [ ] port mapping reads *unavailable* on the owner's router, which did open a port for another
        program: find out why (one private address is mapped; the PC has virtual adapters)
  - [x] port-mapping and reachable status go stale after a change of network. Both start over;
        *reachable* reads unknown until the node has connected to another server that tests it
  - [ ] the LAN dial happens once per proof; the design says "while there is no LAN connection"
  - [x] a lookup asked for while one runs is swallowed (up to 5 min late)
  - [x] a network that returns while the phase is still *online* waits 30 s. No longer when this
        machine's addresses changed or it slept. If only the internet behind the router returns,
        nothing tells the node: it tries every 30 s at first, and every 2 min in a long outage
  - [x] after a change of network, or once it is online again, a member that could not be reached
        kept its wait for the next dial (up to 30 min), though the lookup finds it at once
  - [ ] a second held-back punch can start while the first one runs (three relayed connections
        from one peer); the 30 s limit recovers it. With M10 also: a friend that crashed when there never was
        a direct link has its punch held back until the old relayed connection is known to be dead
  - [x] (M10: only holders of the code get a place) a peer that connects but never answers is listed as *connecting* for ever; `members` holds
        unknown and rejected peers too, so only *verified* may be drawn as a member
  - [x] *online* means "some connection is up": a machine without internet but with a LAN member
        reads *online*
  - [ ] the app loop reads `status()` once `has_ended()` is true: `next` never delivers the last one
  - [x] pin the texts of `InviteError`; two processes making the first identity at once
  - [ ] the test `members_that_dial_each_other_at_once_go_direct` fails about 1 time in 150, before
        and after the change of the hold-back: all three attempts of the library's punch fail, and
        the pair starts over from the relayed link
  - [ ] the test `a_dial_that_is_slow_does_not_cost_the_pair_its_direct_link` failed twice on 2026-12-26,
        both times beside other suites, and in none of about 1,800 other runs: the punch counts as
        failed about 11 s after the join. Probably the same cause as the one above; not caught with
        traces. A pair that this happens to tries again 30 s later. The test now says what it saw
  - [ ] the test `members_are_told_when_the_last_network_is_left_but_not_when_the_app_ends` fails on a PC
        that is overloaded: an app that ends right after it left has 200 ms (`CLOSE_WITHIN`) to tell the
        others, and is shown as away if that is too short
  - [ ] a machine that says that it left, and whose closing of the connection is lost, is
        disconnected 20 s later; until then the engine here may work for it
- [x] M10, strangers cannot get in the way (takes in the next item):
  - [x] Trial: public servers keep a mark in an announced address (ten runs, 2026-12-27)
  - [x] Design, approved by the owner: `docs/superpowers/specs/2026-12-27-m10-strangers-design.md`
  - [x] Trial: servers also keep an encrypted address in a dummy one (16 runs, 2026-12-27)
  - [x] Design changed: announced addresses encrypted, the inviter's address in the invitation; approved by the owner
  - [x] Plan, approved by the owner: `docs/superpowers/plans/2026-12-27-m10-strangers.md`
  - [x] Tasks 1 to 11, the whole-branch review and its fix wave; record: `reports/M10 checks.md`
- [x] Left by M5: hardening against a hostile machine on the public network. Closed by M10. This list took the
      network's id for something that strangers do not have; every announcer that was dialled was told it. What a
      stranger can still do is in the design of M10, "What strangers can still do".
  - [x] the first 64 announcers of a lookup are taken and 8 addresses of each kept, so invented
        ones can crowd out real ones (M10: only what opens with the code counts)
  - [x] 64 live peers that never answer hold their places, and a stranger's challenge can evict a
        lost member
  - [x] when 64 machines that have proved nothing fill a network, the node drops lost members from
        its list. The core takes that for "left", so their rows vanish instead of staying *Offline*
  - [x] nothing caps inbound connections
  - [x] 8 strangers with 4 streams each fill the 32 places of the streams that wait for a proof, and
        a member's stream that comes before its proof is dropped, for up to 10 s
  - [x] one connected peer can replace all 20 addresses that hole punches offer, by reporting 20
        public ones that are not this node's: punches then fail until an honest peer reports the
        true one
  - [x] (M9 filters members' bodies) before the engine is ever given a multimodal projector: it would then fetch the address of
        an `image_url` that a member names, on the owner's LAN too, or read a file under
        `--media-path`. Members' bodies have to be filtered first
- [ ] Linux checkpoint: a looser mode on an existing key file loads silently; permission tests
      pass silently under root; the folder is not synced after a rename; the system resolver's
      options are discarded
- [ ] When the file is next touched: a `link_of` test for an IPv4-mapped address; the 5 min rest
      of the AutoNAT client has no test; `TestNet::freeze` can act late on a very fast run;
      `help.txt` should say that STEP counts include an announce's store requests;
      `tools/android-build.sh` with a relative `ANDROID_NDK_HOME` fails only at the link; some
      test timeouts print no last status
- [ ] After M6: the whole status is rebuilt after every network event (invisible at ten members)
- [ ] Owner decision: public DNS servers (Cloudflare, Google) are asked beside the system's on
      every lookup of a name, so every start of the app contacts them. The other way is to ask
      them only when the system's fail.

## Dropped

- Engines that the app starts, model downloads, the model folder and M7: engines are the user's own (decided
  2026-12-26). What was left open for them went from this list with M9.
- Stencil-ui / stencil-kit migration: staying on gpui (decided 2026-12-22).
- Virtual LAN (wintun adapter, admin elevation): link carries LLM requests only
  (decided 2026-12-22). The parked tunnel code and `boringtun` were removed on 2026-12-31.
- Login / signup: no server, so no accounts.
