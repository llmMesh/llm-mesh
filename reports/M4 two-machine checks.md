# M4: checks between two machines, 2026-12-24

The network layer (`crates/mesh-net`) run through `mesh-probe` on this PC and on an Android
phone, on the public IPFS DHT, starting from an invite code alone. **All seven checks of the
M4 design pass.** One home line, one carrier and one day: this shows that it works, not how
often it will.

- **Build:** commit `600a2a7`, release builds, for every result below except port mapping (see there).
- **PC:** Windows 10, home line. **Phone:** Android 12, program run from `adb shell`; mobile data
  (LTE) with Wi-Fi off, except for *Same LAN*.
- **How:** `tools/phone-check.sh`, a new code for each run. Several checks ran at the same time, as
  separate programs with their own identities. The output holds no address and no code.
- **Windows firewall:** off in all three profiles, before and after.

## Results

Times are seconds from the start of each program, PC / phone.

| Check | Set-up | Verified | Direct | Path | |
|---|---|---|---|---|---|
| Two networks | defaults, 75 s | 22.7 / 22.7 | 22.8 / 22.8 | QUIC, IPv4 | pass |
| Hole punch alone | `--ipv4-only --relay-first --no-port-mapping --no-lan`, 75 s | 11.2 / 11.1 | 11.3 / 11.1 | QUIC, IPv4, not LAN | pass |
| Same LAN | phone on the home Wi-Fi, `--ipv4-only --no-port-mapping`, 60 s | 3.6 / 3.4 | 3.6 / 3.4 | QUIC, IPv4, LAN | pass |
| Same LAN, extra | the same with defaults | 12.9 / 12.7 | 12.9 / 12.7 | QUIC, IPv6, LAN | pass |
| Wrong code | another code on the phone, 180 s | never | never | none | pass |
| Restart | both stopped after 30 s and started again, 4 times | 1.0 to 2.0 | see below | QUIC, IPv4 or IPv6 | pass |
| Quiet | defaults, 1200 s | 25.2 / 25.1 | 25.2 / 25.1 | QUIC, IPv6 | pass |
| Port mapping | PC alone, defaults, 90 s | | | `unavailable` | pass (either answer does) |

- **Finding the other side** takes from 3 to 25 s on a first start. When both start at once, the first
  lookup is often too early to see the other's announcement, and the next one comes 20 s later.
- **Hole punch:** no failed attempt in any run. Relayed connections lasted 0.1 to 0.5 s before the
  direct one, except after some restarts.
- **Wrong code:** both ends were online and completed 7 and 8 lookups that servers answered. Neither
  listed anybody. The two codes lead to different keys, so the machines never met; that a machine
  which does meet the members is refused without the code is shown by the automated tests.
- **Restart:** the same peer ids each time and no dropped link. Direct after 10.7, 10.5, 1.3 and 2.5 s.
  In the two slow ones the pair was connected through a relay meanwhile: the punch waits until the
  node's own dial to an old relay address has timed out.
- **Quiet:** 3 connections at five minutes on both ends (limit 60), 42 to 56 in the first two minutes.
  A lookup every five minutes lifts them for about 30 s, to at most 73. From minute 5 to minute 20 each
  end received 1.53 MB and sent 0.30 MB, about 6 MB and 1.2 MB an hour. Only the content of streams is
  counted; with encryption and packet headers the real traffic is higher.
- **Port mapping:** the run of its own was on commit `0b132de`. The status read *trying*, then
  *unavailable* after 30 s, and the same in the quiet run on the final build. This router
  granted a port to another program on 2026-12-23, so the fault may be on our side. The library maps
  only one private IPv4 address, and this PC has virtual network adapters. The cause is not known.
- **Stopping:** SIGINT on the phone ended the program cleanly (tried on `0b132de`).

## Found by these checks

On the first build tried (`0b132de`), 2 of 3 restarts got stuck: verified through a relay, but no hole
punch was started. After 30 s the link was dropped, and the pair was direct only at 62 s in the one run
that was long enough to see it. When two members dial each other at once, one of them leaves the punch
to the connection it dialled itself; if that dial then failed, nobody punched. It was reproduced in two
automated tests and fixed (`dcfe0a2`); the four restarts above include two of the kind that got stuck.

## Not checked

- With the Windows firewall on: Windows' own prompt for the program, and the LAN dial through two
  firewalls.
- A port really opened by the router.
- A network that uses a different port for each destination, where hole punching usually fails, and so a
  real pair that cannot connect directly.
- Other carriers and other home lines; more than two members; a machine that changes network or sleeps.
- Linux: never built.
