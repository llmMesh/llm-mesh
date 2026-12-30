# Home line to phone: connection tests, 2026-12-23

Six runs between this PC on a home line and an Android phone on mobile data, with two
throwaway programs: one on `libp2p` 0.56 and the public IPFS DHT, one on `iroh` 1.7 as the
control. **All six ended on a direct connection with no lost message.** This is one home
line, one mobile carrier and one evening, so it shows that both stacks can work, not how
often they will.

These are the first three tests asked for at the end of
`reports/Public DHTs for peer discovery.md`. Addresses are masked to two groups.

## The two ends

| | PC | Phone |
|---|---|---|
| System | Windows 10, x86-64 | Android 12, 64-bit ARM; the program ran from `adb shell`, not as an app |
| Network | Home line, public IPv4 `82.64.…` behind the router, public IPv6 `2a01:e0a:…` | Mobile data, Wi-Fi off; private `10.32.…` behind the carrier, seen outside as `77.136.…`; public IPv6 `2a02:8440:…` |
| Address mapping | Same port towards every destination (the kind that hole punching needs) | Same |
| Reachable from outside | Yes over IPv6 (see "Found on the way"); no over IPv4 | No |

Both stacks measured the mapping independently and agree. Neither end is the difficult
kind (a different port per destination), so that case is **not tested**.

## libp2p 0.56 on the public IPFS DHT

Each side starts from a shared secret alone: it joins the public IPFS network, finds
strangers' relays and reserves a place on two, announces itself under a key made from the
secret, looks the key up, connects to the other through a relay, and lets the two punch a
direct connection.

| Run | First relay reserved (PC / phone) | Other side found | Connected through a relay | Direct | Direct path | Pings on the direct path |
|---|---|---|---|---|---|---|
| Relay and IPv4 only, 240 s | 3.3 s / 4.1 s | 27.0 s | 27.2 s | 27.5 s | QUIC, IPv4 | 64 of 64, median 32 ms |
| Relay and IPv4 only, 120 s | 3.3 s / 4.1 s | 27.0 s | 27.3 s | 27.6 s | QUIC, IPv4 | 24 of 24, median 32 ms |
| Default, 120 s | 4.0 s / 2.2 s | 6.3 s | 6.5 s | 6.9 s | QUIC, IPv4 (an IPv6 one beside it) | 16 of 16, median 32 ms |

Times are from program start. "Relay and IPv4 only" forbids every shortcut: no direct dial,
no IPv6, so the connection can only come from a relayed introduction and an IPv4 hole punch.

- **The hole punch worked every time**, in about 0.3 s after the relayed connection.
- **Finding relays was easy.** Six or seven peers were asked before two said yes. Only the
  bootstrap peers refused; every ordinary peer that was asked accepted. Reservations carry
  the limit the research found: 120 s and 128 KiB for each relayed connection.
- **Relayed connections do not last.** They ended after 15 to 120 s, the limit included.
  That is fine for an introduction and confirms that they cannot carry inference.
- **Announcing took about 10 s in two runs and under 2 s in the third.** The lookup runs
  every 20 s in this program, which is why two runs show 27 s. A lookup started right
  after the announce would have been faster; not measured.
- **It is talkative.** A run identifies 900 to 1,800 peers and keeps several hundred
  connections open. That is this program, which never closes anything. The data it costs
  on a mobile line was not measured.
- The direct connection was closed only by the program's own exit.

## iroh 1.7 (control)

One side listens and prints its id; the other dials that id alone. iroh's own servers find
the listener and introduce the two. Finding members from a shared secret is not part of
iroh and was not tested.

| Run | Connected | Direct after | Direct path | Round trips | 5 s messages after a pause |
|---|---|---|---|---|---|
| IPv4 only, PC listens, 150 s | 0.30 s | 0.30 s | IPv4, public | 21 of 21, median 38 ms | ok after 45 s |
| IPv4 only, phone listens, 100 s | 0.55 s | 0.30 s | IPv4, public | 14 of 14, median 36 ms | ok after 30 s |
| IPv4 and IPv6, PC listens, 100 s | 0.29 s | 0.30 s | IPv6, public | 14 of 14, median 39 ms | ok after 30 s |

- The router was not asked to open a port in these runs (`--no-portmap`).
- iroh sends a keep-alive every 5 s by itself and allows no longer interval, so the pause
  shows that an idle connection stays usable, not how long the carrier keeps an idle
  mapping.
- From this PC, iroh chose a relay in the eastern United States as its home relay: its
  European and Asian relays did not answer its address probe in time. Cause not found. The
  first message of each run went through that relay (about 200 ms); the rest went direct.

## Side by side

| | libp2p 0.56 + IPFS DHT | iroh 1.7 |
|---|---|---|
| Direct connection, home line to this carrier | 3 of 3 | 3 of 3 |
| From what | A shared secret alone | The other side's id, typed in |
| Time to a direct connection | 7 to 28 s | under 1 s |
| Who introduces the two | Strangers' relays on the IPFS network | Relays of one company, offered for hobby use |
| Left for the app to write | Finding and keeping relays (done crudely here), announcing, lookup | Finding the members of a group |
| Beside gpui 0.3.0 in the app's lock file | 0.56 resolves, also with QUIC, relay and DNS; 0.57 does not | resolves |
| Builds for Windows and Android | yes; needs the `rsa` feature, or the bootstrap peers cannot be reached | yes |
| Crates in its lock file, all platforms | 353 | 368 |

The Mainline crate (`mainline` 8.0.1) also resolves beside gpui; it was not run.

## What this does not show

- Any other home line, any other carrier, a hotspot shared from a phone, or two phones.
- An end whose port changes with each destination, where hole punching usually fails.
- What happens when the punch fails: no run ever had to live on a relay.
- Real traffic. The largest message was 32 bytes. iroh has an open report of bulk uploads
  from Android on mobile data losing the direct path (issue 4647).
- A connection held for longer than four minutes, or through a change of network.
- The program as an Android app: it ran from the debugging shell.
- The time a lookup takes when nobody else is online.
- Linux.

## Found on the way

- **The Windows firewall is off in all three profiles on this PC, and the router lets IPv6
  in.** A program listening on IPv6 here can be reached from the internet. Nothing was
  changed.
- **The router answers UPnP.** iroh asks for a port by default, and did so in the first
  trial runs on this PC; such a mapping expires by itself. The runs above did not ask.
- libp2p 0.57.1 cannot share a lock file with gpui 0.3.0 (see `PLAN.md`, Risks).

## How it was run

The programs are in `.spike/` (not in git): `p2ptest`, `irohtest`, their logs with full
addresses in `.spike/results/`, and the Android NDK r30. The phone's copies were removed
after the runs. The same set-up can serve as M4's two-network check.
