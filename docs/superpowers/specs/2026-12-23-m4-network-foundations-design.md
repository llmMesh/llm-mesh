# M4: network foundations — design

Date: 2026-12-23. Status: approved by the owner.

Decided by the owner: the public IPFS DHT through `libp2p`; UPnP used where the router
offers it; **shared code** membership; the network code in its own folder. Everything else
here is the author's proposal unless it says otherwise.

"Its own folder" means a crate of its own in this repository. The owner asked why there
would be two crates and whether that meant two programs, was told that a crate is code
compiled into the one app and that the only second program is a test tool that is never
shipped, and then chose it. The app starts depending on the crate in M5, when it first
uses it.

## Intent

Two people who share one invite code should end up connected, machine to machine, with
nothing to set up and no server of ours in between. M4 builds that and nothing on top of
it: no screen, no LLM traffic. M5 puts peers in the product; it needs a network layer it
can trust, so M4's job is to make "these two machines are members of the same network and
are connected" a fact that tests and a two-network check have established.

## Goals

- Every install has one permanent identity, kept in a file.
- A network is an invite code. Creating a network is generating a code; joining is having
  it.
- Two machines with the same code find each other through the public IPFS network from
  the code alone, each proves to the other that it holds the code, and they hold a
  connection: direct where a direct path can be made, through a stranger's relay until
  then.
- A machine without the code is never treated as a member, whatever it knows.
- It works with nothing allowed inbound: firewall on, no port opened, no admin rights.
- Two members behind the same home router connect directly.
- It is quiet: a settled node holds tens of connections, not hundreds.
- The caller gets one picture of the state (who is a member, how each is connected), good
  enough for M5 to draw and for tests to assert on.

## Non-goals

- Any UI, any setting, and the app starting the network. The app does not use the network
  crate until M5.
- Status exchange and LLM requests between members (M5), routing (M6).
- Removing a member. With a shared code, removal is a new network.
- Members telling each other about other members, remembered addresses from the last run,
  and finding each other on a LAN with no internet (mDNS). All three are ways to depend
  less on the DHT; none is needed for M4's proof.
- Networks beyond about ten members. A DHT answer lists a limited number of announcers, so
  large networks will need member exchange.
- Carrying traffic when no direct path can be made. Public relays cut a relayed connection
  at 2 minutes or 128 KiB; a pair that cannot go direct shows as relayed and is of no use
  to M5. What the product says then is M5's question.
- A second discovery network (Mainline), iroh, our own relays or bootstrap nodes.
- An Android app. The phone runs a command-line tool from the debugging shell, as a second
  machine for checks.

## Anti-goals

- A test that passes because "an event arrived". Every network test asserts on values:
  which peer, which state, which reason.
- The secret, or anything it can be recovered from, in a log, a status value, an error, a
  DHT record or a message on the wire.
- Needing an inbound firewall rule, UPnP, IPv6 or elevation in order to connect.
- An automated test that touches the public network.
- The app's name inside anything that travels between machines. The name is not settled;
  protocol names must survive its change.
- Growing the throwaway test programs into the product. They are read for what they
  taught, then deleted.

## Constraints

- `libp2p` is pinned to **0.56.0** exactly. 0.57 cannot share a lock file with gpui 0.3.0
  (PLAN.md, Risks). The feature set below was resolved beside gpui on 2026-12-23 (907
  crates): `tokio, tcp, quic, dns, noise, yamux, kad, identify, relay, dcutr, autonat,
  ping, upnp, request-response, cbor, macros, ed25519, rsa`. `rsa` is required: most
  public bootstrap peers have RSA identities, and without it the node is cut off.
- The network crate builds for Windows (MSVC), Linux and Android (`aarch64-linux-android`,
  API 24), and depends on neither gpui nor the app.
- The app runs unprivileged. Nothing here may need elevation.
- The app's ground rules stand: `cargo check` clean before anything is called done; P2P
  code is only proven by two instances that interoperate.
- This PC has no Linux toolchain (Ubuntu under WSL is installed, without Rust), so Linux
  stays unbuilt unless the owner wants Rust installed there (see "How it is checked").
  Android exercises most of the same code paths; it is not a substitute.

## Approaches considered

1. **Its own crate, with a small command-line runner** (chosen by the owner). Only the
   network code has to build for the phone; tests start several nodes in one process.
   Cost: the repository becomes a workspace.
2. **Inside the app, with the UI optional.** No restructuring, but the whole app would
   have to keep compiling for Android, and "with or without UI" switches would spread.
3. **Grow the test program.** Fastest start; 1,400 lines in one file, no tests, hundreds
   of open connections.

Within the chosen approach, two smaller choices:

- **Proof of membership: a challenge answered with a keyed hash** (chosen), against a
  password-authenticated key exchange. The code is 128 random bits, so there is nothing to
  guess offline and the heavier protocol buys nothing.
- **State as snapshots** (chosen), against a stream of events. The app core already folds
  snapshots; a test asserts on the latest one; the runner prints differences.

## Design

### Layout

```
Cargo.toml              workspace; the app stays the root package
src/                    the app, unchanged except for the deletions below
crates/mesh-net/        library `mesh_net`: all of M4's behaviour
crates/mesh-probe/      binary `mesh-probe`: the runner; never shipped
```

- `src/node.rs`, `src/presence.rs` and `src/identity.rs` are deleted, with their `mod`
  lines. Nothing else uses them. They wrote a record type the IPFS DHT rejects and derived
  the content key from public data.
- `libp2p` leaves the app's own `Cargo.toml`; only `mesh-net` depends on it. The app gains
  no dependency on `mesh-net` in M4.
- `cargo build` at the root still builds the app alone. Checks run on the workspace:
  `cargo check --workspace --all-targets`, `cargo test --workspace`. AGENTS.md says so.
- "mesh-net" and "mesh-probe" are folder names, not the product's name.
- **Discovery boundary** (PLAN.md asks for one). Inside the crate, the DHT sits behind one
  interface with two operations: *announce me under this key* and *who announces this key*
  (peer ids with addresses). Relays, connecting and the proof do not know which network
  answers. A second discovery network would be a second implementation of that interface;
  none is built.

### Identity

- One Ed25519 key pair per install, in `identity.key` inside a folder the caller names
  (M5 will pass the app's settings folder). The peer id is derived from it.
- The file is created on first use, written through a temporary file, and on Unix has
  mode 0600. On Windows it relies on the user profile's own protection.
- A file whose content is malformed (empty, not decodable, or not an Ed25519 key) is
  renamed `identity.key.bad` (replacing an older one) and a new identity is made; the
  caller is told which of *loaded*, *created* or *replaced* happened.
- A file that cannot be read at all, or a folder that cannot be written, is an error and
  nothing is replaced: a passing read failure must not cost the install its identity, and
  the node does not start with an identity it cannot keep. (The first half of this was
  settled while building, 2026-12-23; the approved text said "unreadable or malformed".)
- The same identity is used in every network the install joins. Someone who is in two of
  your networks, or who watches the DHT closely, can tell it is the same machine. Accepted.

### Invite code

- A code is 20 bytes: version `0x01`, 16 random bytes (the secret), 3 check bytes. The
  check is the first 3 bytes of SHA-256 over `"mesh-net/v1/invite"`, the version byte and
  the secret.
- Written in Crockford base32, upper case, 32 characters in 8 groups of 4 joined by `-`.
- Reading is lenient: any case; spaces and dashes ignored; `O` read as `0`; `I` and `L`
  read as `1`. `U` is not in the alphabet.
- Reading fails with one of: wrong length, a character outside the alphabet (with its
  position), check does not match, unknown version.
- A code's debug output shows the network id, never the secret.

Fixed example, to be pinned in tests (secret `00 01 02 … 0f`):

| | |
|---|---|
| Code | `0400-20G3-0G2G-C1R8-1450-P30D-1R7M-WRRP` |
| Discovery key | `7eab94974fcdb40de7b3abe150cbb47c58fed80f38e37de30e20c495f1dbe3fc` |
| Membership key | `ba166c5c1eeb5bb96ed911071def117ecaf253a22105f8210ae259c477198f9e` |
| Network id | `afc215990d55843f` |

### Keys derived from the secret

All by HKDF-SHA256 with the secret as input and the salt `"mesh-net/v1"`:

| Name | Info | Length | Use |
|---|---|---|---|
| Discovery key | `"discovery"` | 32 | What is announced and looked up on the DHT |
| Membership key | `"membership"` | 32 | Keys the proof of membership; never leaves the machine |
| Network id | `"network-id"` | 8 | Names the network locally and between members; 16 hex digits; safe to log |

The DHT key is the discovery key dressed as a SHA-256 multihash: the bytes `12 20`
followed by the 32 bytes (34 in all). IPFS DHT servers accept announcements under such a
key. Nothing links the three values to each other or to the secret without the secret.

### What strangers can learn

- DHT servers near the key, and anyone who is told the key, see which peer ids announce
  under it and their addresses. They cannot tell what it is for, and cannot pass as
  members.
- Every peer a node connects to learns its addresses, LAN addresses included, as with any
  IPFS node. Accepted; the LAN path below depends on it.
- Relays see who connects to whom and how much, never content: connections are encrypted
  end to end between peer ids by libp2p.

### Finding each other

The node is a DHT *client* only; it never stores or serves records for others.

1. **Bootstrap.** It dials the public bootstrap peers. The list is the one in
   `.spike/p2ptest/src/main.rs`, checked against kubo's published list on 2026-12-23; it
   is a default the caller can replace (tests do).
2. **Relays.** Among the peers it meets, it picks ones that offer the relay service, are
   not bootstrap peers (those refuse) and were reached on a public address, and holds a
   reservation on **two**. A lost reservation is replaced at once. Reservations are held
   whether or not the node turns out to be reachable from outside.
3. **Announce.** Once it has an address others can use (a relay reservation, or an address
   confirmed reachable from outside), it announces itself as a provider of each joined
   network's DHT key. It announces again 10 s after that set of addresses last changed,
   and at the library's own republish interval.
4. **Look up.** For each joined network it asks the DHT who provides the key: when the
   network is joined, as soon as its own first announce is done, then every 20 s for the
   first 2 minutes, then every 5 minutes, and at once when its last verified member is
   lost.
5. **Connect.** A provider that is not this node and not already connected is dialled on
   the addresses the DHT gave, normally through its relay. The library's hole punching
   (DCUtR) then tries to replace the relayed connection with a direct one. Candidate
   addresses that are private or loopback are not offered for punching.
6. **Same LAN.** After a member is verified and while there is no LAN connection to it,
   the node dials those of the member's own addresses that sit in the same IPv4 /24 or
   IPv6 /64 as one of its own, even if another direct connection exists. Both sides do
   this at the same moment, which is what gets through two firewalls.
7. **Keep.** Members are pinged every 15 s; that keeps router mappings alive and gives the
   round-trip time.

**One link per member.** Paths rank LAN, then other direct, then relayed. The status
reports the best one open. Five seconds after a better one is up, the node closes the
lesser ones itself.

**Retry schedule.** One schedule serves every case where a member has to be dialled
again: 30 s, then 1, 2, 4 … minutes, capped at 30. It restarts from 30 s whenever a direct
connection to that member is made. (Since M5 also after a change of network, or when the node is
online again; and the bootstrap peers are dialled again after 2 minutes at most.) It applies to:

- a member that cannot be reached at all. Announcements outlive their machine by up to
  two days, so dead entries are normal;
- a member whose every connection was lost;
- **a pair that cannot go direct.** When hole punching on a relayed connection has failed
  (the library gives up after its own attempts), the node closes that relayed connection
  itself and does not sit on a stranger's relay. It dials again on the schedule, and each
  new relayed connection gets a new punch. Such a pair therefore costs relays one short
  connection per step, down to one per half hour. The status counts the failed punches
  per member, so M5 can tell "no direct path" from "gone".

### Proof of membership

Protocol `/mesh-net/member/1`, one request and one answer, CBOR.

- **Challenge:** the network id and 32 fresh random bytes.
- **Answer:** either *proof* (32 bytes) or *not a member* (the answerer has not joined
  that network id).
- The proof is HMAC-SHA256 under the membership key over: `"mesh-net/v1/proof"`, the
  answerer's peer id, the challenger's peer id (each as its bytes, preceded by its length
  as two bytes, big-endian), and the 32 random bytes.

Each side challenges the other, independently, as soon as a connection exists with a peer
found under a network's key; a member that receives a challenge naming one of its networks
challenges back if it has not yet. A side counts the other as **verified** when its own
challenge came back with the right proof. Verification lasts as long as some connection
to that peer stays open; a peer that was fully disconnected is challenged again on its
next connection. Because both peer ids are inside the
proof and libp2p has already authenticated them, an answer cannot be replayed to anyone
else or passed along by a machine in the middle.

Fixed example, to be pinned in tests: membership key from the table above, answerer id 38
bytes of `aa`, challenger id 38 bytes of `bb`, random bytes 32 of `cc` gives
`f9f4b4a4cfb2bd7beeb2db2a9f41bb5fcdc61364611152eb1864b22236e49a40`.

Outcomes for a peer, per network:

| Outcome | When | Then |
|---|---|---|
| Verified | right proof | it is a member |
| Rejected: wrong proof | an answer that does not verify | not challenged again for 1 hour |
| Rejected: not a member | it says so | not challenged again for 1 hour |
| No answer | nothing within 10 s, or the protocol is not spoken | retried with the reachability schedule |

A rejection is lifted early when the rejected peer itself sends a challenge naming that
network: it now claims to be a member, so it is challenged again, at most once a minute
per peer. This is what lets a machine that left and rejoined be seen again, since its old
announcements stay on the DHT for up to two days and cannot be withdrawn. It applies to
both kinds of rejection; an impostor gains nothing from it but a failed proof a minute.

A node that leaves a network stops announcing and looking up its key, answers *not a
member* for it, and closes connections kept only for it. A member shared with another network
is disconnected once and reconnects on the retry schedule: only a new connection has the other
end ask again, and so learn that this node has left.

A connection to a peer that is verified in no network is not kept open for that peer's
sake. At most 64 verified members and 64 rejected peers are remembered per network; the
oldest rejected entry gives way.

**What "a wrong secret is rejected" means here.** Someone with a different code derives a
different DHT key and simply finds nobody. Rejection proper happens to a machine that
learned the DHT key or a member's address some other way and connects: it fails the proof.
Both cases are tested.

### Getting through routers and firewalls

- **Base case, always available:** relayed introduction, then a hole punch, over QUIC
  first and TCP as well. This needs nothing inbound and worked in the tests of
  2026-12-23 with IPv6 and direct dialling forbidden.
- **IPv6** and **an open port** are shortcuts the library takes by itself when they exist.
- **UPnP:** on by default, off by a start option. The node asks the router to map its
  listening ports. A mapping that works makes the node reachable over IPv4, which also
  rescues peers whose own routers defeat hole punching. Mappings are leases that lapse by
  themselves after the node stops.
  - A mapping is the router's word, not proof. The library treats a mapped address as
    usable at once, so it may be announced beside the relay addresses; a peer that tries
    it and fails falls back to the relay. The status says *reachable: yes* only after an
    outside test (AutoNAT) succeeded, never because of a mapping.
  - Relay reservations are held whatever the mapping says. So no router, a refusal, or a
    local firewall that drops what the router forwards all leave the node where the base
    case has it.
  - The library reports a refusal only in its debug log. The status shows *trying* until
    a mapping exists, and *unavailable* if none exists 30 s after start; a later mapping
    still turns it to *mapped*.
- **Windows firewall.** With it on, Windows may ask whether to allow the program. Whatever
  is answered, and with no rule at all, the node must still connect.

### Quiet

- The test program held 260 to 800 connections, most of them within 30 s of start. The
  cause was not established; the first DHT walk, lookups every 20 s with ten requests in
  flight, and connections kept alive after use are the suspects.
- **The node owns the number.** It knows which connections it needs: members, its relays,
  and peers of a lookup or announce in flight. Anything else is closed after 20 s idle,
  and if library settings alone do not get there, the node closes them itself.
- **Gate for M4:** five minutes after start, with no lookup or announce in flight, at most
  60 open connections, on both ends of the two-machine check. The plan measures this
  early, before the rest is built on top.
- The node counts bytes sent and received; the count is in the status.

### What the crate offers

One background thread with its own runtime, as the proxy has. The caller holds a handle.

- **Start** with: the identity, the bootstrap list (default: public), port mapping on or
  off, and test switches (below). Start fails only if it cannot listen at all.
- **Join** (a code), **leave** (a network id), **shut down** (returns once the thread has
  ended; bounded at 5 s).
- **Status:** a complete snapshot, sent on every change and readable at any time. The caller
  can ask whether the node has ended; the last status of one that has shows no connection.
- **Step counts** (what each walk, announce and lookup cost) are available to checks only,
  behind the crate's feature `checks`, which `mesh-probe` turns on.

| In the status | Values |
|---|---|
| Node | own peer id; phase (*starting*, *online*, *no connection*); relays held; reachable from outside (*unknown*, *no*, *yes*); port mapping (*off*, *trying*, *mapped*, *unavailable*); open connections; bytes in and out |
| Each network | network id; when last announced; when last looked up and how many announcers it returned; members |
| Each member | peer id; state (*connecting*, *verified*, *rejected* with its reason, *unreachable*); link (*none*, *relayed*, *direct* with transport, IPv4 or IPv6, and whether it is the LAN path); round-trip time; failed punches since the last direct connection; since when |

Member states: *connecting* from the moment a peer is found until the first outcome;
*verified* while a connection on which the proof succeeded is open; *unreachable* when no
connection is open and the last dial failed or the peer was verified before and is now
gone; *rejected* as in the table above.

Test switches, part of the start options and named as such: allow loopback addresses;
IPv4 only; *relay first* (never dial a member directly before a relayed connection
exists); no LAN dialling. The last three exist to isolate one path in the two-machine
checks.

M5 will add its own protocols inside this crate. M4 does not design them.

### The runner

`mesh-probe` exists for checks; it prints no addresses and no code.

- `mesh-probe new` prints a new invite code.
- `mesh-probe run --code <code> --dir <folder>` joins and prints one line for every status
  change, with the seconds since start. Options: `--hold-secs`, `--label`,
  `--no-port-mapping`, `--ipv4-only`, `--relay-first`, `--no-lan`, `--expect-none`.
- It ends with summary lines: time until online, first relay, first announce, first member
  found, verified, direct; each member's final state and link; connections at five
  minutes; bytes in and out.
- Exit code 0 when at least one member was verified, or, with `--expect-none`, when none
  was found.

## Left to the builder

- All type and function names, module layout inside the crate, and the CBOR shapes.
- How relays are scored among equals, and how lookups for several networks are spread.
- Which library settings reach the quiet target.
- How bytes are counted.
- The local test network: stand-in DHT servers and a relay on loopback, built in test
  code.
- Scripts for building the runner for Android and running it on the phone. Machine paths
  (the NDK, adb) come from environment variables, not from files in git.

## How it is checked

**Automated, never on the public network** (`cargo test --workspace`):

- Invite code: the fixed example both ways; every lenient reading; each failure with its
  own error.
- Keys and proof: the fixed examples above.
- Identity: the same peer id after a restart; *replaced* reported for a damaged file, with
  the damaged file kept.
- On a local test network, asserting on status values:
  - A and B with the same code each list exactly the other's peer id as *verified*.
  - C with another code completes a lookup and lists no member; A and B never list C.
  - D, built in the test with A's DHT key and network id but another membership key, is
    listed by A as *rejected: wrong proof* under D's peer id, and never as verified.
  - E in networks X and Y, F in Y only: E lists F under Y and not under X.
  - A member that stops is shown *unreachable* and is shown *verified* again after it
    returns.
- `cargo check --workspace --all-targets` without warnings; the app's existing tests
  still pass.

**By hand, on the public network**, with this PC on the home line and the owner's phone
over adb. Each needs the phone plugged in; the owner switches its Wi-Fi as noted.

| Check | Set-up | Passes when |
|---|---|---|
| Two networks | phone on mobile data, defaults | both show the other *verified* and *direct*, from the code alone |
| Hole punch alone | both with `--ipv4-only --relay-first --no-port-mapping --no-lan` | *verified* and *direct* over IPv4, not LAN |
| Same LAN | phone on the home Wi-Fi, both `--ipv4-only --no-port-mapping` | *direct*, LAN path |
| Wrong code | phone with another code, 3 minutes, `--expect-none` | neither lists a member |
| Restart | stop and start each side | same peer ids; *verified* again |
| Quiet | both, 20 minutes | at most 60 connections at five minutes; bytes for 15 idle minutes recorded |
| Port mapping | PC with defaults | *mapped* or *unavailable* shown; recorded, either passes |

The state of the Windows firewall during these checks is recorded. It was off in all
profiles on 2026-12-23. The hole-punch check proves "nothing inbound" over IPv4 whatever
the firewall's state, because both ends sit behind address translation. What only a run
with the firewall on can show is Windows' own prompt and rules for the program, and the
LAN dial through two firewalls. If the firewall is off during the checks, those two points
stay unchecked and M4's record says so; M4 can still be ticked.

**Linux.** PLAN.md put a Linux build-and-look checkpoint before M4. It is still open and
no longer gates M4: this PC's Ubuntu (WSL 2, with a display) has no Rust toolchain, and
installing one, with the system libraries the app's window needs, is the owner's call.
If it is installed, the crate's tests are run there as part of M4.

**Not checked in M4:** Linux; a router that changes ports per destination; another
carrier; more than two members on the public network; a day-long run.

## After M4

`.spike/p2ptest`, `.spike/irohtest`, `.spike/hello` and `.spike/target` are deleted once
M4's checks pass. The NDK and the logs of 2026-12-23 stay in `.spike/`, outside git.
