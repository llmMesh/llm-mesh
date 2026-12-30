# M4 Network Foundations Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Two machines holding the same invite code find each other on the public IPFS network, prove membership to each other, and hold a direct connection, with no UI and no LLM traffic.

**Architecture:** A new library crate `mesh-net` holds everything: pure parts (invite code, keys, proof, schedules, member book) under a thin libp2p driver that runs on its own thread and publishes status snapshots. A small binary `mesh-probe` wraps it for two-machine checks on the PC and on an Android phone. The app does not depend on either until M5.

**Tech Stack:** Rust 2024, `libp2p` =0.56.0 (tokio, QUIC + TCP, Kademlia client, relay client, DCUtR, AutoNAT v2 client, identify, ping, UPnP, request-response with CBOR), `hkdf` 0.13, `hmac` 0.13, `sha2` 0.11, `getrandom` 0.4.

**Spec:** `docs/superpowers/specs/2026-12-23-m4-network-foundations-design.md`. Read it before any task; it is the authority where this plan is silent or wrong.

**Builder:** Opus 5.6 implements each task; a fresh reviewer checks each; one whole-branch review at the end.

**Reference, read-only:** `.spike/p2ptest/src/main.rs` is a throwaway program that worked on libp2p 0.56.0 between this PC and a phone. It shows which library calls work; it is not to be copied in shape. Useful places: swarm and behaviours `327-398`; keeping member connections alive `166-266`; hiding candidates from DCUtR `268-325`; relays `981-1019`; identify, feeding addresses to Kademlia, public-address tests `98-160`, `1021-1087`; Kademlia events and providers `1089-1202`; bootstrap list `40-47`. Its lessons are in `.spike/p2ptest/REPORT.md` ("Surprises").

## Global Constraints

- `libp2p = "=0.56.0"`, `default-features = false`, features exactly: `tokio, tcp, quic, dns, noise, yamux, kad, identify, relay, dcutr, autonat, ping, upnp, request-response, cbor, macros, ed25519, rsa`. 0.57 cannot share a lock file with gpui 0.3.0. One `Cargo.lock` for the workspace.
- `mesh-net` and `mesh-probe` depend on neither gpui nor the app, and build for `x86_64-pc-windows-msvc` and `aarch64-linux-android`. Nothing in them is `cfg(windows)`-only without a counterpart.
- The app (`src/`) changes only in Task 1.
- Nothing that travels between machines contains the app's name. Wire strings are exactly: protocol `/mesh-net/member/1`; salt `mesh-net/v1`; infos `discovery`, `membership`, `network-id`; labels `mesh-net/v1/invite`, `mesh-net/v1/proof`; identify protocol version `ipfs/0.1.0`; identify agent `mesh-net/<crate version>`; Kademlia protocol `/ipfs/kad/1.0.0`.
- The secret, the membership key and the invite code never appear in `Debug`, `Display` of anything but the code itself, logs, errors, or `Status`. The network id may.
- No automated test opens a connection outside `127.0.0.1`. Network tests assert on values (peer ids, states, reasons), never on "something arrived", and wait with a deadline that fails with the last status printed.
- Constants, exact:

| What | Value |
|---|---|
| Relay reservations held | 2 |
| Announce again after the address set last changed | 10 s |
| Lookups | at join; when the first announce is done; every 20 s until 2 min after join; then every 5 min; at once when the last verified member is lost |
| Ping to members | every 15 s |
| Idle connection closed after | 20 s |
| Retry schedule | 30 s, 60, 120, 240, 480, 960, then 1800 s for ever |
| Challenge unanswered after | 10 s |
| Rejection lasts | 1 h; lifted by the peer's own challenge, at most one re-challenge per peer per minute |
| Remembered per network | 64 verified, 64 rejected (oldest rejected gives way) |
| Lesser link closed | 5 s after a better one is up |
| Port mapping shown *unavailable* | 30 s after start with none |
| Punch counted as failed | on the library's failure event, or 30 s after a relayed connection came up with no direct one (plan ruling; the spec names only the first) |
| Shutdown returns within | 5 s |
| Same LAN | same IPv4 /24 or IPv6 /64 as one of the node's own listen addresses |
| Quiet gate | at most 60 connections 5 min after start, no lookup or announce in flight |
| Challenge and answer size limit | 1 KiB each |

- `cargo check --workspace --all-targets` prints no warning at the end of every task; `cargo test --workspace` passes, the app's 446 tests included.
- Commits are small, each after its tests pass, and end with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.
- Agents never use adb or the phone. Agents open connections to the public network only in Task 9, from this PC, with `--no-port-mapping`. Stop only processes you started, by process id.

## Review Focus

1. **A code as people paste it:** lower case, trailing newline, spaces between groups, a long dash from a chat app, a zero-width character. ASCII spaces, tabs, newlines and `-` are ignored; anything else outside the alphabet is `Character` with its position counted in the characters as typed. (Task 2)
2. **A damaged identity folder:** the folder missing (parents are created), `identity.key` empty, `identity.key` being a directory, the folder read-only. (Task 3)
3. **Commands that make no sense:** the same code joined twice, a network left that was never joined, a command after shutdown. Each is a no-op with no duplicate network and no panic. (Task 8)
4. **A hostile answerer:** an answer that is not CBOR, one larger than the limit, a stream left open with no answer. Each ends as *no answer*, never as a hang or a panic. (Task 8)
5. **No internet at start:** every bootstrap address refuses. The node shows *no connection*, keeps trying on the retry schedule, and goes *online* when a server appears. (Task 6)

---

### Task 1: Workspace, two empty crates, the old network files gone

**Files:**
- Modify: `Cargo.toml` (add `[workspace] members = [".", "crates/mesh-net", "crates/mesh-probe"]`, `resolver = "3"`; remove `libp2p`)
- Create: `crates/mesh-net/Cargo.toml`, `crates/mesh-net/src/lib.rs`, `crates/mesh-probe/Cargo.toml`, `crates/mesh-probe/src/main.rs`, `tools/android-build.sh`
- Delete: `src/node.rs`, `src/presence.rs`, `src/identity.rs`, and their `mod` lines with attributes in `src/main.rs`
- Modify: `AGENTS.md` (Verify section), `.gitignore` if `target` rules need it

**Interfaces:**
- Produces: package `mesh-net` (lib name `mesh_net`, `publish = false`) with the libp2p dependency of Global Constraints plus `tokio` (`rt`, `macros`, `time`, `sync`), `futures`, `hkdf`, `hmac`, `sha2`, `getrandom`, `serde` (derive); package `mesh-probe` (`publish = false`) depending on `mesh-net` by path, whose `main` prints `mesh-probe <version>` for now.
- `tools/android-build.sh`: requires `ANDROID_NDK_HOME`; sets `CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER`, `CC_aarch64_linux_android`, `AR_aarch64_linux_android` from it (API 24, the `windows-x86_64` prebuilt folder when run under Git Bash); runs `cargo build -p mesh-probe --target aarch64-linux-android "$@"`; prints the path of the binary.

- [ ] **Step 1:** Delete the three files and their `mod` lines. For each dependency in the app's `Cargo.toml`, keep it only if a file under `src/` still uses it (`grep`), and say in the report which were removed. `libp2p` goes.
- [ ] **Step 2:** Create the workspace and the two crates. `lib.rs` holds one doc line and nothing else.
- [ ] **Step 3:** Run `cargo check --workspace --all-targets`. Expected: no warning, and `Cargo.lock` still holds `gpui 0.3.0` and `libp2p 0.56.0`. **Gate: if the lock file cannot be resolved, stop and report; do not change versions.**
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: the app's 446 tests pass (451 before the deletion; five lived in the deleted files).
- [ ] **Step 5:** Run `cargo build --release` at the root. Expected: `target/release/llm_mesh.exe` is built; nothing from libp2p is compiled for it.
- [ ] **Step 6:** Run `ANDROID_NDK_HOME=.spike/ndk/android-ndk-r30 bash tools/android-build.sh`. Expected: `target/aarch64-linux-android/debug/mesh-probe` exists.
- [ ] **Step 7:** In `AGENTS.md`, the Verify line reads `cargo check --workspace --all-targets` and names `cargo test --workspace`. Commit.

### Task 2: Invite code, derived keys, proof

**Files:**
- Create: `crates/mesh-net/src/code.rs`, `crates/mesh-net/src/keys.rs`
- Modify: `crates/mesh-net/src/lib.rs`

**Interfaces:**
- Produces:
  - `pub struct InviteCode` with `generate() -> Self`, `parse(&str) -> Result<Self, InviteError>`, `network_id(&self) -> NetworkId`, `pub(crate) keys(&self) -> NetworkKeys`; `Display` writes the 8 groups; `Debug` writes `InviteCode(<network id>)`.
  - `pub enum InviteError { Length { found: usize }, Character { position: usize, found: char }, Check, Version(u8) }` with `Display` and `Error`.
  - `pub struct NetworkId([u8; 8])`: `Copy, Eq, Hash, Ord`; `Display` and `FromStr` as 16 lower-case hex digits.
  - `pub(crate) struct NetworkKeys { pub id: NetworkId, pub discovery: [u8; 32], pub membership: [u8; 32] }`; its `Debug` shows the id only.
  - `pub(crate) fn dht_key(discovery: &[u8; 32]) -> [u8; 34]`
  - `pub(crate) fn proof(membership: &[u8; 32], answerer: &[u8], challenger: &[u8], nonce: &[u8; 32]) -> [u8; 32]`
  - `pub(crate) fn proof_matches(membership: &[u8; 32], answerer: &[u8], challenger: &[u8], nonce: &[u8; 32], given: &[u8]) -> bool`, constant-time.

- [ ] **Step 1: Write the failing tests** in each file's `tests` module. With `SECRET = [0, 1, …, 15]`:

```rust
const CODE: &str = "0400-20G3-0G2G-C1R8-1450-P30D-1R7M-WRRP";
// code_round_trip_fixed: from_secret(SECRET).to_string() == CODE; parse(CODE) gives the same keys
// keys_fixed:
//   discovery  == hex!("7eab94974fcdb40de7b3abe150cbb47c58fed80f38e37de30e20c495f1dbe3fc")
//   membership == hex!("ba166c5c1eeb5bb96ed911071def117ecaf253a22105f8210ae259c477198f9e")
//   id.to_string() == "afc215990d55843f"
//   dht_key(&discovery) == [0x12, 0x20] ++ discovery
// proof_fixed: proof(&membership, &[0xaa; 38], &[0xbb; 38], &[0xcc; 32])
//   == hex!("f9f4b4a4cfb2bd7beeb2db2a9f41bb5fcdc61364611152eb1864b22236e49a40")
// proof_binds_roles: swapping answerer and challenger gives another value; proof_matches is false for it
// lenient: parse of "0400 20g3 0g2g c1r8 1450 p30d 1r7m wrrp\n", of CODE with every O-for-0 and
//   I/L-for-1 swap, and of CODE without dashes all equal parse(CODE)
// errors: 31 characters -> Length { found: 31 }; CODE with 'U' at index 5 as typed ->
//   Character { position: 5, found: 'U' }; an en dash in place of the first '-' ->
//   Character { position: 4, found: '\u{2013}' }; last character changed -> Check;
//   a code built with version 2 and a valid check -> Version(2)
// debug_hides_secret: format!("{:?}", code) == "InviteCode(afc215990d55843f)"; the Debug of
//   NetworkKeys contains neither key in hex
// generate_differs: two generated codes differ and both parse
```

A test-only `InviteCode::from_secret([u8; 16])` and `from_parts(version, secret)` are allowed.

- [ ] **Step 2:** Run `cargo test -p mesh-net code:: keys::`. Expected: fails to compile.
- [ ] **Step 3: Implement.** Layout of the 20 bytes: version `0x01`, secret, then the first 3 bytes of SHA-256 over `"mesh-net/v1/invite"`, the version byte, the secret. Alphabet `0123456789ABCDEFGHJKMNPQRSTVWXYZ`, 5 bits per character, most significant first. HKDF-SHA256, input the secret, salt `"mesh-net/v1"`. The proof is HMAC-SHA256 over `"mesh-net/v1/proof"`, then for answerer and challenger a two-byte big-endian length and the bytes, then the nonce. An unknown version is reported only when the check for that version byte holds; otherwise `Check`.
- [ ] **Step 4:** Run the tests. Expected: pass. Commit.

### Task 3: The identity file

**Files:**
- Create: `crates/mesh-net/src/identity.rs`
- Modify: `crates/mesh-net/src/lib.rs` (also `pub use libp2p::{Multiaddr, PeerId};`)

**Interfaces:**
- Produces: `pub struct Identity` (holds the libp2p key pair; `Debug` shows the peer id only) with `load_or_create(dir: &Path) -> Result<(Identity, IdentityOrigin), IdentityError>` and `peer_id(&self) -> PeerId`; `pub enum IdentityOrigin { Loaded, Created, Replaced }`; `pub enum IdentityError { Io { path: PathBuf, source: io::Error } }`.

- [ ] **Step 1: Write the failing tests** (`tempfile` as a dev-dependency):
  - `created_then_loaded`: first call gives `Created`, second gives `Loaded` with the same peer id.
  - `two_folders_two_ids`.
  - `missing_parents_are_created`: `dir/a/b` that does not exist gives `Created`.
  - `damaged_file_is_replaced_and_kept`: `identity.key` holding `b"junk"` gives `Replaced`, a new id, and `identity.key.bad` holding `b"junk"`.
  - `empty_file_is_replaced`.
  - `second_damage_overwrites_the_bad_file`.
  - `a_directory_in_its_place_is_an_error`: `identity.key` being a directory gives `IdentityError::Io` and the directory is untouched.
  - `unix_mode_is_0600` (`cfg(unix)`).
- [ ] **Step 2:** Run them; they fail to compile.
- [ ] **Step 3: Implement.** The file holds the libp2p protobuf encoding of an Ed25519 key pair, written to `identity.key.tmp` and renamed.
- [ ] **Step 4:** Tests pass. Commit.

### Task 4: Status types, schedules, address classes

**Files:**
- Create: `crates/mesh-net/src/status.rs`, `crates/mesh-net/src/schedule.rs`, `crates/mesh-net/src/addr.rs`

**Interfaces:**
- Produces, all `Clone, Debug, PartialEq`:

```rust
pub struct Status { pub revision: u64, pub node: NodeStatus, pub networks: Vec<NetworkStatus> }
pub struct NodeStatus { pub peer_id: PeerId, pub phase: Phase, pub relays: u8, pub reachable: Reachable,
    pub port_mapping: PortMapping, pub connections: usize, pub bytes_in: u64, pub bytes_out: u64 }
pub enum Phase { Starting, Online, NoConnection }
pub enum Reachable { Unknown, No, Yes }
pub enum PortMapping { Off, Trying, Mapped, Unavailable }
pub struct NetworkStatus { pub id: NetworkId, pub announced: Option<Duration>,
    pub looked_up: Option<Lookup>, pub members: Vec<MemberStatus> }       // members sorted by peer id
pub struct Lookup { pub at: Duration, pub announcers: usize }             // announcers other than this node
pub struct MemberStatus { pub peer_id: PeerId, pub state: MemberState, pub link: Link,
    pub rtt: Option<Duration>, pub failed_punches: u32, pub since: Duration }
pub enum MemberState { Connecting, Verified, Rejected(Rejection), Unreachable }
pub enum Rejection { WrongProof, NotMember }
pub enum Link { None, Relayed, Direct { transport: Transport, family: Family, lan: bool } }
pub enum Transport { Quic, Tcp }
pub enum Family { V4, V6 }
```

  Every `Duration` in a status counts from the node's start. `Link` is `Ord` with `None < Relayed < Direct{lan: false} < Direct{lan: true}`.
  - `pub(crate) struct Retry` with `new()`, `next_delay(&mut self) -> Duration`, `reset(&mut self)`.
  - `pub(crate) fn lookup_due(since_join: Duration, last: Option<Duration>, first_announce_done: Option<Duration>) -> bool`
  - `pub(crate) fn link_of(addr: &Multiaddr, own: &[IpAddr]) -> Link`; `pub(crate) fn is_public(ip: IpAddr) -> bool`; `pub(crate) fn same_lan(a: IpAddr, own: &[IpAddr]) -> bool`; `pub(crate) fn is_relayed(addr: &Multiaddr) -> bool`.

- [ ] **Step 1: Write the failing tests:**
  - `retry_sequence`: 30, 60, 120, 240, 480, 960, 1800, 1800 s; after `reset`, 30 s.
  - `lookup_schedule`: due at join; not due 10 s after a lookup in the first 2 min, due at 20 s; after 2 min, not due at 4 min 59 s since the last, due at 5 min; due as soon as `first_announce_done` is later than the last lookup.
  - `lookup_after_a_long_sleep_is_due_once`: `since_join` of 3 h with a last lookup at 1 min is due; the caller's update makes it not due again (no backlog).
  - `public_addresses`: `10.1.2.3`, `192.168.0.9`, `172.20.1.1`, `100.64.0.1`, `169.254.1.1`, `127.0.0.1`, `::1`, `fe80::1`, `fd00::1` are not public; `82.64.1.1`, `2a01:e0a::1` are.
  - `same_lan_rules`: `192.168.1.20` with own `192.168.1.5` is; with own `192.168.2.5` is not; `fd00:1:2:3::9` with own `fd00:1:2:3::1` is; a public IPv6 in the same /64 is.
  - `link_of_addresses`: a `/p2p-circuit` address is `Relayed`; `/ip4/82.64.1.1/udp/1/quic-v1` is `Direct{Quic, V4, lan: false}`; `/ip4/192.168.1.20/tcp/1` with own `192.168.1.5` is `Direct{Tcp, V4, lan: true}`.
  - `link_order`.
- [ ] **Step 2:** They fail to compile. **Step 3:** Implement. **Step 4:** They pass. Commit.

### Task 5: The member book

Pure logic for one network: who is what, what to do next. No sockets, no clock of its own.

**Files:**
- Create: `crates/mesh-net/src/book.rs`

**Interfaces:**
- Consumes: Task 4's types and `Retry`.
- Produces:

```rust
pub(crate) struct Book { /* one network's members */ }
pub(crate) enum Action { Dial(PeerId), Challenge(PeerId), Close { peer: PeerId, link: Link },
    DialLan(PeerId), LookupNow }
impl Book {
    pub fn new(me: PeerId) -> Self;
    pub fn found(&mut self, peer: PeerId, now: Duration) -> Vec<Action>;           // from a lookup
    pub fn link_up(&mut self, peer: PeerId, link: Link, now: Duration) -> Vec<Action>;
    pub fn link_down(&mut self, peer: PeerId, link: Link, now: Duration) -> Vec<Action>;
    pub fn dial_failed(&mut self, peer: PeerId, now: Duration);
    pub fn challenged_by(&mut self, peer: PeerId, now: Duration) -> Vec<Action>;   // it named this network
    pub fn answer(&mut self, peer: PeerId, outcome: Outcome, now: Duration) -> Vec<Action>;
    pub fn punch_failed(&mut self, peer: PeerId, now: Duration) -> Vec<Action>;
    pub fn rtt(&mut self, peer: PeerId, rtt: Duration);
    pub fn tick(&mut self, now: Duration) -> Vec<Action>;                          // due retries, 5 s closes, 30 s punch limit
    pub fn is_verified(&self, peer: &PeerId) -> bool;
    pub fn members(&self) -> Vec<MemberStatus>;                                    // sorted by peer id
}
pub(crate) enum Outcome { Proof(bool), NotMember, NoAnswer }
```

- [ ] **Step 1: Write the failing tests**, each driving the book with explicit times:
  - `found_peer_is_dialled_once`: `found` gives `[Dial]` and state `Connecting`; a second `found` gives nothing; `found(me)` gives nothing.
  - `first_link_is_challenged`; `right_proof_verifies`; `wrong_proof_rejects_for_an_hour` (no `Challenge` at 59 min on a new link, one at 60 min); `not_a_member_rejects_for_an_hour`.
  - `no_answer_is_retried_on_the_schedule`: `NoAnswer`, then `tick` at 29 s gives nothing, at 30 s gives `[Challenge]` while a link is up.
  - `own_challenge_lifts_a_rejection_once_a_minute`: rejected at 0; `challenged_by` at 10 s gives `[Challenge]`; again at 30 s gives nothing; at 70 s gives `[Challenge]`.
  - `challenged_by_a_stranger_makes_a_member_entry`: a peer never found, with a link up, that challenges us is challenged back.
  - `verification_ends_with_the_last_link`: verified over two links; one down keeps `Verified`; the second down gives `Unreachable`, `[Dial]` only after 30 s, and `[Challenge]` on the next `link_up`.
  - `last_verified_member_lost_asks_for_a_lookup`: `LookupNow` once.
  - `dial_failures_follow_the_schedule`: 30, 60, 120 s, capped; `link_up` with a direct link resets it.
  - `verified_member_on_relay_gets_a_lan_dial`: after `Proof(true)` with only `Relayed` up, actions hold `DialLan`; with `Direct{lan: true}` up, they do not; with `Direct{lan: false}` up, they do.
  - `lesser_links_close_after_five_seconds`: `Relayed` then `Direct` at t; `tick(t + 4 s)` closes nothing; `tick(t + 5 s)` gives `Close{Relayed}`; a LAN link closes the other direct one the same way.
  - `status_reports_the_best_link`.
  - `failed_punch_closes_the_relay_and_counts`: `punch_failed` with only `Relayed` up gives `Close{Relayed}`, `failed_punches == 1`, state stays as it was until the link is down, next `Dial` after 30 s; a later `Direct` link resets the count to 0.
  - `relayed_for_thirty_seconds_is_a_failed_punch`: `tick` 30 s after a `Relayed` link with no direct one behaves as `punch_failed`.
  - `caps`: the 65th rejected peer evicts the oldest; a 65th verified member is not admitted (it stays `Connecting` and is not challenged).
- [ ] **Step 2:** They fail to compile. **Step 3:** Implement. **Step 4:** They pass. Commit.

### Task 6: The node: start, bootstrap, relays, and a local test network

**Stop-and-report gate.** If a reservation on a loopback relay cannot be made to work on libp2p 0.56.0 within this task, stop and report what was tried; later tasks depend on it.

**Files:**
- Create: `crates/mesh-net/src/node/mod.rs` (handle, thread, command loop), `crates/mesh-net/src/node/swarm.rs` (behaviours, swarm), `crates/mesh-net/src/node/relays.rs`, `crates/mesh-net/src/testnet.rs` (`#[cfg(test)]`), `crates/mesh-net/src/node/tests.rs`

**Interfaces:**
- Consumes: `Identity`, `Status` types.
- Produces:

```rust
pub struct Options { pub identity: Identity, pub bootstrap: Vec<Multiaddr>, pub port_mapping: bool, pub test: TestSwitches }
impl Options { pub fn new(identity: Identity) -> Self }     // public bootstrap list, port_mapping true, switches off
#[derive(Default, Clone, Copy)]
pub struct TestSwitches { pub allow_loopback: bool, pub ipv4_only: bool, pub relay_first: bool, pub no_lan: bool }
pub fn public_bootstrap() -> Vec<Multiaddr>;                // the six of .spike/p2ptest/src/main.rs:40-47
pub enum StartError { Listen(String), Thread(io::Error) }
pub fn start(options: Options) -> Result<Handle, StartError>;
impl Handle {
    pub fn status(&self) -> Arc<Status>;
    pub fn next(&self, after_revision: u64, timeout: Duration) -> Option<Arc<Status>>;   // blocks; None on timeout or after shutdown
    pub fn shutdown(self);                                   // also on Drop
}
// test support, crate-private:
pub(crate) struct TestNet;                                   // n servers on 127.0.0.1: Kademlia server, identify, relay server, ping; TCP and QUIC
impl TestNet { pub fn start(servers: usize) -> Self; pub fn bootstrap(&self) -> Vec<Multiaddr>;
    pub fn stop(&mut self, index: usize); pub fn restart(&mut self, index: usize); pub fn peer_ids(&self) -> Vec<PeerId> }
pub(crate) fn wait_until(h: &Handle, within: Duration, what: &str, ok: impl Fn(&Status) -> bool) -> Arc<Status>;  // panics with `what` and the last status
```

  One thread named `mesh-net` with a current-thread tokio runtime. Kademlia is in client mode. `revision` grows by one for every published change; an unchanged status is not published. On Android the DNS resolver is configured explicitly (spike `346-351`).

- [ ] **Step 1: Write the failing tests** in `node/tests.rs`, all against `TestNet` with `allow_loopback`:
  - `goes_online_and_holds_two_relays`: with 3 servers, within 20 s `phase == Online` and `relays == 2`; `peer_id` equals the identity's.
  - `a_lost_relay_is_replaced`: after `relays == 2`, stop one server the node holds a reservation on (the test finds which by stopping each candidate until `relays` drops); within 20 s `relays == 2` again.
  - `one_relay_when_only_one_exists`: 1 server gives `relays == 1` and stays `Online`.
  - `no_connection_then_online`: bootstrap = one loopback address nothing listens on gives `NoConnection` within 15 s; a node started with `TestNet` stopped then restarted reaches `Online` within 60 s.
  - `shutdown_returns_within_five_seconds`, and `next` then returns `None`.
  - `status_is_published_only_on_change`: two consecutive `next` results never compare equal apart from `revision`.
  - `bootstrap_peers_are_not_chosen_as_relays_when_others_exist`: with the unit under test in `relays.rs` given 2 bootstrap peers and 3 others offering the relay protocol, the two picked are among the others. (A unit test on the picking function; no sockets.)
- [ ] **Step 2:** They fail to compile.
- [ ] **Step 3: Implement.** Relays are picked among identified peers that offer `/libp2p/circuit/relay/0.2.0/hop` and were reached on a public address (any address with `allow_loopback`), bootstrap peers last. Keep connections to relays alive; let everything else idle out at 20 s. Do not run the periodic Kademlia bootstrap; do one bootstrap query at start.
- [ ] **Step 4:** Run `cargo test -p mesh-net node::`. Expected: pass, three times in a row. Commit.

### Task 7: Discovery behind one interface

**Files:**
- Create: `crates/mesh-net/src/node/discovery.rs`
- Modify: `crates/mesh-net/src/node/mod.rs`, `swarm.rs`, `tests.rs`

**Interfaces:**
- Produces, crate-private:

```rust
pub(crate) trait Discovery {
    fn announce(&mut self, swarm: &mut Swarm, key: [u8; 34]) -> Option<QueryRef>;
    fn lookup(&mut self, swarm: &mut Swarm, key: [u8; 34]) -> Option<QueryRef>;
    fn on_event(&mut self, event: &SwarmEventRef) -> Vec<Found>;
}
pub(crate) enum Found { Announced { key: [u8; 34], ok: bool }, Announcer { key: [u8; 34], peer: PeerId, addrs: Vec<Multiaddr> },
    LookupDone { key: [u8; 34], announcers: usize } }
pub(crate) struct IpfsDht { /* Kademlia provider records */ }
```

  The exact parameter types follow the swarm of Task 6; what is fixed is that nothing outside `discovery.rs` and `swarm.rs` names a Kademlia type, and that announcers come with the addresses the DHT gave during the query.
- For tests only: `Handle::announce_raw(key)`, `Handle::lookup_raw(key) -> Vec<PeerId>` (blocks until `LookupDone`).

- [ ] **Step 1: Write the failing tests:**
  - `lookup_returns_exactly_the_announcers`: nodes A and B announce key K; C looks K up and gets `{A.peer_id, B.peer_id}`.
  - `another_key_returns_nobody`: C looks up K' and gets the empty set.
  - `own_announce_is_not_counted`: A looks up K and gets `{B.peer_id}`.
  - `announce_waits_for_an_address`: a node with no relay reservation and no confirmed address does not announce; it does within 15 s of its first reservation.
  - `announces_again_when_its_relays_change`: after a held relay is stopped and replaced, the time of the node's last announce (a test-only `Handle::last_announce()`) moves forward within 40 s, and not sooner than 10 s after the change.
  - `kademlia_stays_inside_discovery`: a test that reads the crate's sources and fails if `kad::` appears outside `node/discovery.rs` and `node/swarm.rs`.
- [ ] **Step 2:** Fail. **Step 3:** Implement with `start_providing` and `get_providers`; feed identify's listen addresses to Kademlia as the spike does. **Step 4:** Pass, three times in a row. Commit.

### Task 8: Joining, the proof on the wire, members in the status

**Files:**
- Create: `crates/mesh-net/src/node/member.rs` (the `/mesh-net/member/1` codec and behaviour), `crates/mesh-net/src/node/networks.rs` (joined networks, their books and timers)
- Modify: `node/mod.rs`, `swarm.rs`, `tests.rs`

**Interfaces:**
- Consumes: `InviteCode`, `NetworkKeys`, `proof`, `proof_matches`, `Book`, `Discovery`, `lookup_due`.
- Produces: `Handle::join(&self, code: InviteCode)`, `Handle::leave(&self, id: NetworkId)`; test-only `Handle::join_keys(&self, keys: NetworkKeys)`. Wire types, CBOR: `Challenge { network: [u8; 8], nonce: [u8; 32] }`; `Answer::Proof([u8; 32]) | Answer::NotMember`.

- [ ] **Step 1: Write the failing tests** (TestNet, `allow_loopback`; each waits at most 60 s):
  - `same_code_verifies_both_ways`: A's status for the network lists exactly `[B.peer_id]` with `Verified`, and B's lists exactly `[A.peer_id]`.
  - `another_code_finds_nobody`: C's network shows `looked_up` with `announcers == 0` after at least two lookups and no member; A and B never list C.
  - `impostor_is_rejected_by_name`: D joins by `join_keys` with A's discovery key and network id and a different membership key; A lists D's peer id as `Rejected(WrongProof)` and never as `Verified`; D lists A as `Rejected(WrongProof)`.
  - `two_networks_stay_apart`: E in X and Y, F in Y only: E lists F under Y, and E's X has no member.
  - `a_member_that_stops_and_returns`: B shut down gives `Unreachable` for B in A within 60 s; B started again with the same identity folder is `Verified` again within 120 s.
  - `leave_then_rejoin_is_seen_again`: B leaves; A shows B `Rejected(NotMember)` or `Unreachable`; B joins again and A shows `Verified` within 120 s, without waiting an hour.
  - `nonsense_commands_are_no_ops`: the same code joined twice gives one network; leaving an unknown id changes nothing; `join` after `shutdown` does not panic.
  - `hostile_answers_end_as_no_answer`: against a test peer speaking `/mesh-net/member/1` that answers with 4 bytes of junk, with 2 KiB, or not at all, A never lists it `Verified`, and A stays responsive (`status()` returns) throughout.
  - `challenge_names_an_unknown_network`: a member asked about a network id it has not joined answers `NotMember`.
- [ ] **Step 2:** Fail.
- [ ] **Step 3: Implement.** One `Book` per joined network. Peer ids go into the proof as `PeerId::to_bytes()`. A connection is kept alive while its peer is `Connecting`, `Verified` or a relay in use; otherwise it idles out. Leaving stops announce and lookup for the key, drops the book, and answers `NotMember` from then on.
- [ ] **Step 4:** Pass, three times in a row. `cargo check --workspace --all-targets`: no warning. Commit.

### Task 9: The runner, and the node kept quiet

**Gate: 60 connections.** If the number cannot be reached, stop and report the figure reached and what holds the rest open.

**Files:**
- Modify: `crates/mesh-probe/src/main.rs`; `crates/mesh-net/src/node/mod.rs`, `swarm.rs` (connection accounting, byte counting)
- Create: `crates/mesh-net/src/node/quiet.rs`

**Interfaces:**
- Produces: `mesh-probe new`; `mesh-probe run --code <code> --dir <folder> [--hold-secs N] [--label L] [--no-port-mapping] [--ipv4-only] [--relay-first] [--no-lan] [--expect-none]`. Output: one line per status change, `T+<seconds> <WHAT> key=value …`, no IP address and no code anywhere; then `SUMMARY` lines: `online`, `first_relay`, `first_announce`, `first_found`, `verified`, `direct` (seconds or `never`); one line per member with state and link; `connections_at_300s`; `bytes_in`, `bytes_out`. Exit code 0 when a member was verified, or with `--expect-none` when none was found; 1 otherwise; 2 for a usage error.
- `NodeStatus.connections`, `bytes_in`, `bytes_out` are real.
- `pub(crate) fn needed(peer: &PeerId, members: &HashSet<PeerId>, relays: &HashSet<PeerId>, in_flight: &HashSet<PeerId>) -> bool` in `quiet.rs`; `members` holds peers in any state but `Rejected`.

- [ ] **Step 1: Write the failing tests:**
  - `quiet::needed` unit tests for each class and for a peer in none.
  - `unneeded_connections_are_closed`: against a `TestNet` of 12 servers, 60 s after a lookup finished, `connections <= 2 + members`.
  - `bytes_are_counted`: after going online both counters are above zero and never decrease.
  - `mesh-probe` argument tests: `new` prints a code that parses; a bad code exits 2 and prints the `InviteError` without echoing the code; unknown option exits 2.
  - `probe_output_has_no_addresses`: the formatter given a status with members prints no digit-dot-digit-dot or colon-hex address pattern and not the code.
- [ ] **Step 2:** Fail. **Step 3:** Implement. Bytes are counted at the transport, or, if that needs a feature outside Global Constraints, by the method the report justifies.
- [ ] **Step 4:** Tests pass.
- [ ] **Step 5: Measure on the public network, this PC only.** Run `target/debug/mesh-probe run --code <new code> --dir <scratch folder> --hold-secs 400 --no-port-mapping`. Expected: `online` and `first_relay` within 15 s, `first_announce` within 60 s, and `connections_at_300s` at most 60. Tune and repeat until it holds in three runs in a row; record every run's figures in the report.
- [ ] **Step 6:** Commit.

### Task 10: Direct paths: punching, the LAN, port mapping

**Files:**
- Create: `crates/mesh-net/src/node/paths.rs`
- Modify: `node/mod.rs`, `swarm.rs`, `networks.rs`, `tests.rs`; `crates/mesh-probe/src/main.rs` only if a switch was not yet wired

**Interfaces:**
- Consumes: `Book` actions `DialLan`, `Close`, `punch_failed`; `link_of`, `same_lan`, `is_public`.
- Produces: `NodeStatus.reachable` from AutoNAT only; `NodeStatus.port_mapping`; the four `TestSwitches` honoured; `MemberStatus.link`, `rtt`, `failed_punches` real.
  - `pub(crate) fn punch_candidates(observed: &[Multiaddr], switches: TestSwitches) -> Vec<Multiaddr>`: drops private and loopback (kept with `allow_loopback`), drops IPv6 with `ipv4_only`.
  - `pub(crate) fn lan_targets(theirs: &[Multiaddr], own: &[IpAddr], switches: TestSwitches) -> Vec<Multiaddr>`: at most 4; empty with `no_lan`.
  - `pub(crate) fn mapping_state(enabled: bool, mapped: bool, since_start: Duration) -> PortMapping`.

- [ ] **Step 1: Write the failing tests:**
  - Unit: `punch_candidates` and `lan_targets` for each rule and switch; `mapping_state`: off; trying at 29 s; unavailable at 30 s; mapped at any time once mapped, also after 30 s.
  - `pair_goes_direct_on_loopback`: A and B with `allow_loopback` end with `link` `Direct{..}` for each other and `Verified`.
  - `relay_first_has_a_relayed_link_first`: with `relay_first` on both, each side's status shows `Relayed` for the other before it shows `Direct` (the test records every status through `next`).
  - `no_direct_path_counts_failed_punches_and_backs_off`: A and B without `allow_loopback` and with `no_lan` (no candidate survives): within 90 s each shows the other with `failed_punches >= 1` and `link` `None` or `Relayed`, never `Direct`; the member is never dropped from the list.
  - `one_link_per_member`: 10 s after `pair_goes_direct_on_loopback` reaches `Direct`, the swarm holds exactly one connection to the member (a test-only `Handle::connections_to(peer)`).
  - `rtt_is_reported`: `rtt` is `Some` and under 1 s within 40 s.
  - `mapped_address_alone_is_not_reachable`: a unit test on the status fold: a mapping event with no AutoNAT result leaves `reachable == Unknown`.
- [ ] **Step 2:** Fail.
- [ ] **Step 3: Implement.** DCUtR sees only `punch_candidates` (wrap it as the spike does at `268-325`). With `relay_first`, a direct connection to a member is refused unless a relayed one exists (spike `179-192`). The UPnP behaviour is present only when `port_mapping` is on.
- [ ] **Step 4:** Pass, three times in a row; `cargo check --workspace --all-targets` clean; the Android build of Task 1 Step 6 still succeeds. Commit.

### Task 11: Two-machine checks and the record

The coordinator runs the phone side; an implementer agent does not.

**Files:**
- Create: `tools/phone-check.sh` (pushes the Android `mesh-probe` to `/data/local/tmp/mesh-probe`, starts both sides with one new code, collects both outputs into a folder outside git, removes the binary from the phone afterwards; `ADB` and `ANDROID_NDK_HOME` come from the environment)
- Modify: `PLAN.md` (M4 status, audit table rows, Risks), `TODO.md`, `AGENTS.md` if anything changed
- Delete, once the checks have passed: `.spike/p2ptest`, `.spike/irohtest`, `.spike/hello`, `.spike/target`

- [ ] **Step 1:** `cargo check --workspace --all-targets` clean; `cargo test --workspace` passes; release build of the app; Android build of `mesh-probe`.
- [ ] **Step 2:** Run the spec's seven checks ("How it is checked", by hand) and record for each: the switches, both `SUMMARY` blocks, pass or fail. The owner switches the phone's Wi-Fi on for *Same LAN* and off for the others.
- [ ] **Step 3:** Record the Windows firewall's state during the checks, and what stayed unchecked because of it.
- [ ] **Step 4:** Write the results into `reports/M4 two-machine checks.md` (addresses masked to two groups), update `PLAN.md` and `TODO.md`; tick M4 only if every check passed, naming what was not checked.
- [ ] **Step 5:** Delete the four spike folders. Commit.
