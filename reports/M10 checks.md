# M10: strangers cannot get in the way, checks of 2026-12-28

The release build of `e0026a7` on this PC, over the public IPFS network, with new networks and scratch settings
folders, port mapping off. *Probe* is `mesh-probe`, the network layer alone; *app* is `llm_mesh.exe`. Times are
seconds from the start of a program unless said otherwise. Where an older version was measured, it is named.

## Meeting

| Check | What was seen |
|---|---|
| Two probes meet for the first time, 3 times | met after 7.1, 7.1 and 5.1 s, on a direct link at most 0.1 s later |
| Two apps with two networks each, 3 fresh starts | the friend's model is listed after 3.8, 4.0 and 3.8 s |
| Chat with llama.cpp and the small model, from either app | answered |
| By invitation alone, 3 times | connected 0.07, 0.08 and 0.3 s after *Join* |
| One app starts again, then both | the friend's model is there at the first look, under 1 s; same ports as before |
| Both probes start again, then one alone, 8 times | 0.1 to 1.4 s, then 0.1 to 0.4 s; 8 of 8 each |
| One app leaves one of two networks | its friend there is forgotten on both sides, the other network goes on |

The inviter in the invitation check was a throwaway program that uses the same library, not the app: the app does not
let another program read the invitation it shows, and its *Copy* button would have overwritten the owner's clipboard.

## With a phone

This PC and an Android phone (probe, LTE, then the home Wi-Fi). PC / phone:

| Check | Mobile data | Home Wi-Fi |
|---|---|---|
| First meeting, IPv4 only | met 5.9 / 5.6, direct 6.0 / 5.9 | met 7.3 / 7.3, direct 7.4 / 7.4 |
| First meeting, all addresses, twice | direct 5.5 / 5.5 and 5.1 / 5.1 | direct 6.4 / 6.4 and 3.1 / 3.0 |
| Both start again | direct 0.4 / 0.3 and 0.3 / 0.2 | direct 1.7 / 1.5 and 1.6 / 1.6 |

Every link ended as a direct one over QUIC. On mobile data the first check was made to go through a relay first, so
that is a hole punched through the carrier's network.

## Strangers

| Check | What was seen |
|---|---|
| 20 invented machines beside two real ones | no visit at the invented addresses; the two met after 5.0 s and had passed over 197 and 213 entries that do not open with the code |
| The same with `master` (M9) in the same run | 8 visits, and up to 7 invented machines listed as members |
| What the 20 servers next to each key say of the two apps | 254 and 285 addresses, all dummies with sealed contents; none of this PC |
| What servers say when asked for the machine itself | one server answered, with dummies only |
| An announcement looked up later, its machine gone | found by two of two after 3 h 27 min, and by two of two after 6 h |

A server to which the app connects still sees where the connection comes from.

## Left alone for 20 minutes

Two probes met after 6.9 s and had a direct QUIC link at the end. Up to 122 connections in the first minutes, 3 from
minute 5 on. In 20 min each took in 8.0 to 8.2 MB and sent 0.5 to 0.6 MB; the last 10 min, settled, come to about 7.6 MB
in and 0.5 MB out an hour. M4 used about 6 MB in and 1.2 MB out an hour.

## A fault found here and repaired

A machine that started again was sometimes not reached for over 20 s: 3 of 6 restarts of one machine alone. It had
opened two connections to the same relay, and public relays may pass a caller to the one that refuses. The version
before the last round of fixes had it too. Since `e0026a7` there is one connection; the 8 of 8 above are the repeat.
What is left of it: `TODO.md`, "Known limits after M10".

## Tests

- Windows: 951 + 742 + 76 passed, 2 ignored, no warning.
- Linux (WSL): 946 + 745 + 76 passed, 1 failed, 2 ignored. The failure,
  `a_file_that_cannot_be_written_is_noticed_and_the_network_works`, is not from M10.

## Not checked

- Two real PCs in two homes; the app itself on a phone or on Linux.
- An attacker who controls the servers next to a key, or who floods both machines from many addresses: the design
  says what they can still do.
- Port mapping, which was off in every run.
