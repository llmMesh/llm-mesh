# M10: strangers cannot get in the way — design

Date: 2026-12-27. Status: approved by the owner, with announced addresses encrypted and the inviter's address in the
invitation. Points marked *(my call)* were not said by the owner. Corrected on 2026-12-28 to what was built.

Changes how machines find and prove each other (M4, `2026-12-23-m4-network-foundations-design.md`). What they say to
each other after that (M5, M6, M9) stays as it is.

## What and why

Machines of a network find each other on the public IPFS network, whose servers belong to strangers. A stranger cannot
get into a network or read anything. But a server that is asked for a network's key sees the key, and anybody who knows
it can announce machines under it that do not exist or never answer. The app then spends its places and its time on
them, and friends find each other late or not at all. This is to be over before the app goes to people the owner does
not know.

The owner chose, on 2026-12-27: **remember friends, and also mark announcements** so that only holders of the code can
make or recognise them. A trial had to show first that public servers keep such a mark. They do (below).

The same day the owner asked whether what is announced can be **encrypted with the network's code**. It can: a second
trial showed that servers also keep an address that leads nowhere, with 96 bytes of our own in it. The real address goes
in there, encrypted. That does the mark's work too, since only the code makes something that decrypts, so it takes the
mark's place.

**Goals**
- An invented announcement costs a look at it and nothing else: the machine it names is not contacted and gets no place.
- Nobody without the code gets a place in a network's list, or learns the network's id.
- Nobody without the code learns an address of a member from the public network, except the machines that a member's app
  itself connects to.
- A friend met before is tried first after a restart, without waiting for the public servers.
- Codes, networks and settings that exist stay valid.

**Not in it:** changing the meeting place every day (the owner did not choose it); friends shown as *Offline* after a
restart, before they were met again: the list begins empty, as today *(my call)*; members telling each other about
members.

**It fails if** somebody without the code who runs none of the servers near a network's key can keep two friends apart
by announcing machines, by sending challenges or by staying silent; if such a stranger learns the network's id; if an
honest public server hands out a member's address; if what is announced makes a network easier to break into; or if
friends no longer find each other who would have today. What is left to somebody who does more than that is listed under
"What strangers can still do".

## Approaches

| | For | Against |
|---|---|---|
| 1. Remember friends, and share the places out fairly | Our own code alone | The first meeting can still be delayed |
| **2. Also mark announcements** (the owner's choice), **by encrypting the addresses** | Protects the first meeting too, and hides addresses | Rests on what public servers keep |
| 3. Also another meeting place every day | A network is harder to follow | An automated attacker finds the new place at once; needs the right date |

## Facts this rests on

Tried on the public network on 2026-12-27 with throwaway programs, ten runs, each with new keys and new machines.

- **Servers keep a mark.** A made-up `certhash` in an address (a part that normally names a certificate) came back from
  every server that named the machine, 16 to 18 in each lookup, on QUIC and on relayed addresses. On TCP addresses it was
  kept as well.
- **Marks outlast the machine.** 17 and 25 minutes after the start, the machine long gone, all 16 servers that named it
  still gave every mark, and only 1 of them the unmarked address. Hours were not tried.
- **Servers keep addresses by machine, not by key.** What a machine tells in its introduction (*identify*) replaces what
  it told there before, and that includes announced addresses that were the same. With the marks in the introduction
  too, only 6 to 12 of 14 to 16 servers still had the first network's marks after a second one was announced. **With the
  marks in the announcement alone, all of them did** (15 of 15, 11 of 11).
- 2 to 4 servers in 13 to 19 give only what the introduction says. One server with the mark is enough.
- A lookup can return the marks of the machine's other networks too, and old ones.
- **The app can send the two messages itself** ("I announce this", "who announces this?") instead of the library. Three
  runs, two networks each, 10 marked addresses a network: 19 or 20 of the 20 nearest servers took each announcement.
  After the announcer had gone, 16 to 20 named it, 12 to 17 of them with all 10 marks, none with one of the other
  network.
- Waiting for the library to find the 20 nearest servers before asking them took 10 to 19 s. Asking on the way there, as
  a lookup does today, gives the first answer sooner.

The second trial, the same day: 16 complete runs. 14 announced dummy addresses only, with random data in place of the
encrypted address; 2 announced real ones, to compare. In 14 the introduction named no address.

- **Servers keep a dummy address in `3fff::/20`**, a range set aside for examples, which nobody can own: as a rule 13 to
  18 of the 16 to 20 servers that answered gave it back with all its data (the least: 9 of 11 and 10 of 13), with 32, 64
  or 96 bytes, up to eight addresses of 96 bytes at once.
- Other dummies are thrown away by nearly all: other example ranges (`203.0.113.0/24`, `2001:db8::/32`), a reserved
  range, a relay that does not exist, and data without an address (1 to 3 of 17).
- It makes no difference whether the announcer stays, leaves at once or leaves after 45 s; 60 to 150 s later as many
  servers had it. In the first three runs only 6 or 7 servers named the machine a minute after it had gone, asked by a
  machine that had been idle meanwhile. Asked by a fresh one that never came back. The cause was not found.
- **What the introduction names, servers do give out:** 10 to 18 of them gave the address along with the dummies. With
  the introduction empty, none gave an address of this PC that was not announced, neither to who asks for the key nor to
  who asks for the machine.

Read in the source, not tried:

- go-libp2p's servers keep the addresses of an announcement for 24 h, and the announcement for 48 h.
- They accept an announcement only from the machine that it names. The *addresses* in an answer are whatever the server
  says.
- They fill an answer up to 4 MiB in random order. **Our node refuses an answer above 256 KiB**, so a few thousand
  invented announcements make it lose the whole answer.
- **`libp2p-kad` 0.48 takes every announcer for a server and dials it** to ask it too (`gate.rs` says so). No check of
  ours comes before that, and to refuse those dials would let one server name the honest ones as announcers and so shut
  them out.
- It takes the addresses for an announcement from one list for all keys, late in the announcement. The list holds 20.
- The library puts every address at which this machine was found to be reachable, and that of every relay in use, into
  the introduction by itself. It can leave out only those that it listens on.

In our own code:

- The challenge tells the network's id to everybody it is sent to, and it is sent to every announcer that answers a
  dial. `TODO.md` wrongly takes the id for something that strangers do not have.
- Whoever sends a challenge with that id gets a place in the network's list, and can push out a member that is away.
- Two friends on one home network find the way between them in each other's introduction, which every machine gets.
- A hole punch begins as soon as somebody comes through a relay, and tells them this machine's addresses, before they
  have proved anything.
- No friend is remembered on disk. The two relays and the ports are new at every start, so an address noted yesterday is
  of no use once the friend's app was restarted.

## Design

### Two more keys

Made from the code's secret as the others are (HKDF-SHA256, salt `mesh-net/v1`), 32 bytes each: `announcement` and
`hello`. The network's id, its key on the public network and the key of the proof do not change, so codes stay valid.

### The sealed address

An address is announced **sealed**: 96 bytes, always, so that nobody sees which are relayed ones. They are

- 24 bytes: a random nonce;
- 56 bytes: what follows, encrypted;
- 16 bytes: the tag.

The cipher is XChaCha20-Poly1305 with the key `announcement`. It also covers, without holding it, the label
`mesh-net/v1/announcement` and the announcer's peer id (its length as 2 bytes, then the id). What is encrypted:

| Bytes | |
|---|---|
| 1 | `1`, the version |
| 1 | bit 0: TCP, not QUIC. Bit 1: through a relay. Bit 2: the relay's id is a SHA-256 hash, not an Ed25519 key. Other bits 0 |
| 4 | the time of the announcement, minutes since 1970, big-endian |
| 16 | the IP address, IPv4 as `::ffff:a.b.c.d` |
| 2 | the port, big-endian |
| 32 | the relay's key or hash; zeros without a relay |

Every kind of address the app announces today fits: `/ip4` or `/ip6`, then `/udp/P/quic-v1` or `/tcp/P`, alone or
followed by `/p2p/R/p2p-circuit`. The announcer's own id at the end, which the library puts on relayed ones, is dropped
first. Another kind is not announced.

To read it the same everywhere: a mapped IPv4 address becomes `/ip4`. The relay's 32 bytes stand for the id `00 24 08 01
12 20` and the key, or `12 20` and the hash. The data covered is label, length (big-endian) and id with nothing between.
An unknown version, an unknown bit, bit 2 without bit 1, relay bytes without bit 1, and port 0 all count as not opened,
and so does a `certhash` of another hash type or length.

**On the public network** the 96 bytes travel as three `certhash` parts (SHA-256 multihashes of 32 bytes) of a dummy
address: `/ip6/3fff::1/udp/1/quic-v1/webtransport/certhash/…/certhash/…/certhash/…`. Nobody can have that address, so a
strange program that tries it bothers nobody. **Whoever reads takes the three parts from any address that has exactly
three, and does not look at the rest.** Should servers begin to throw this range away, another dummy does in a new
version, and older copies still read it.

So a stranger can neither read an address, nor make one for a machine of theirs, nor give a friend's machine a false
one, nor use one that they copied for another machine.

### Two messages of our own

The library still knows the servers and keeps up the connection to the public network. But **the app announces and asks
by itself**, with the public network's own messages (`ADD_PROVIDER` and `GET_PROVIDERS` of `/ipfs/kad/1.0.0`). Only so
does each announcement carry what is sealed for its own network, and only so is an announcer never taken for a server.

- **Asking** goes towards the 20 nearest servers that answer, at most 10 at a time. Each is asked who announces the key
  and which servers it knows nearer to it. Only what a server names *as a server* is asked next, at most 20 from one
  answer, and only at addresses that everybody can dial. As today, a search that has had 100 answers ends; so does one
  after 300 tries or 120 s.
- **Liars do not have a search to themselves.** A server that lies names only others that lie, so a search keeps apart
  what came from where: it begins with the 20 nearest servers it knows as one line and with 5 others, drawn by lot, as
  lines of their own. What a server names belongs to that server's line. Each line looks for its own nearest, and has
  at most 100 of the 300 tries.
- An answer is read up to 4 MiB, piece by piece, without being kept. A server has 10 s to begin and 30 s in all. One
  lookup reads 8 MiB; after that only the first 64 KiB of each further answer. (In the trial an answer was 4 to 8 KB.)
- An announcer's entry may have any length: servers drop nothing of what one machine has announced, so after 70
  announcements an entry had 77 KB. It is read address by address, and the 8 best that open stay.
- **Announcing** tells the 20 nearest servers that answer, and the nearest ones of each line: about 30, at most 40.
  Several networks may be announced at once.

### Announcing

- **Sealed addresses go into the announcement, and nothing else does.** At most 8, as many as a reader keeps, relayed
  ones chosen first, each with a nonce of its own, and sent in random order, or the order would tell which are relayed.
- **The introduction names no address at all,** though the library is still told on which ones it listens: it needs them
  to correct the ports that others report. Sealed ones in it would push out another network's (see the facts), and plain
  ones are given out by the servers.
- What calls for an announcement stays: the first address, changed addresses, and 12 h after the last one that worked,
  which the app now does by itself, sealed anew. Leaving a network ends an announcement of it that is under way.

### Looking up

- Of what a lookup returns, only what opens with this network's key and for the machine that it is said to belong to
  counts. Everything else is dropped on the spot: it is not kept, dialled, or counted against a limit. A machine without
  an address that opens does not exist for the app.
- Only the code makes something that opens, so it is trusted to be from a holder, not to be true: the rules for which
  addresses may be dialled stay.
- If a machine has more than 8 good addresses, those with the latest time are kept, relayed ones first among equals. A
  time more than a day ahead of this PC's clock counts as the oldest, so that a clock that was once wrong does not keep
  old addresses on top. Apart from that, times are only compared with others of the same machine.
- **A later time ends a wait.** If a lookup gives a machine in the list, and not connected, an address with a time later
  than any it was dialled with, it is dialled at once and its waits begin anew. Today a member that failed once waits 30
  s to 30 min even when its new address is known. An old one that a server repeats ends nothing.
- The node's status counts, for each lookup, the machines found and the announcers ignored. The app shows neither.

### Meeting

The protocol becomes `/mesh-net/member/3`.

- **A challenge no longer names the network.** In place of the id it has HMAC-SHA256 with the key `hello` over the label
  `mesh-net/v1/hello`, the asker's id, the asked one's id (each with its length) and the challenge's nonce. Whoever is
  asked tries the networks that it is in, 8 at most.
- If one fits, the asker holds the code. It gets the proof, as today, and its place in the list.
- If none fits, the answer is *not a member*, as today, and **nothing is noted**: no place, no challenge back.
- **Proven** is a machine that has answered this one's challenge rightly or has sent it a right one. That holds for the
  machine, on all its connections and for every network the two share, until its last connection closes or it has left
  the last of them.
- **Friends tell each other where they are at home,** since the introduction no longer does. Each right challenge and
  each right proof makes this machine send the other its addresses, also if it sent them before, and so does a change of
  them. They are all that it listens on, except loopback, link-local and relayed ones: 32 at most, one for each IP and
  transport before a second. The receiver chooses among them as today.
- Such a list can come before the proof that it belongs to. So the latest one of each connected machine is held as it
  came, and used once the machine is proven. While there is no link through the home network, it is dialled when the
  proof comes, when the list changes, and when this PC's own addresses change.
- What an introduction says of addresses is no longer used for the home network, whoever sends it.
- **A hole punch waits for the proof, at both ends.** The end that was dialled begins once the challenge was right and
  its own proof is sent. The end that dialled leaves a punch that comes earlier unanswered until the other is proven. So
  nobody unproven is told an address this way. The wait has no timer of its own, and the 30 s after which a pair on a
  relay counts as failed begin with the proof. Without one, nothing counts as a failed punch.
- The message that one has left a network names it in the same way, with a nonce of its own and the label
  `mesh-net/v1/left`.

So a machine gets into a network's list in three ways only: an address that opens, a right challenge, or being
remembered. Each needs the code. With that, silent strangers hold no places there and push nobody out.

This changes two things of M4. Somebody who knows a network's key and id but not its code was to be listed as *rejected:
wrong proof*; now they are not listed at all, and M4's test of that expects so. *Rejected* is left for a machine that
was a member and says that it is none, or that has an address that opens and gives a wrong proof.

### Places

- **A stream that comes before the proof waits only if its sender is in some network's list.** A member's always is: it
  opens a stream only after this machine has answered its challenge. Others' streams are ended at once. The limits (4
  for one machine, 32 in all) stay.
- Friends, remembered ones included, do not count against the 128 open connections of others, as listed members do not
  today. Whoever has proved nothing gets 64 of the 128; the rest is for who sent a right challenge. The 64 connections
  *being made* are shared by all, since nobody knows yet whose they are; 48 of them at most over QUIC, where a sender's
  address can be forged.
- **One source gets a part only:** from one IPv4 address, or one IPv6 /64, at most 8 connections being made and 16 open
  ones that are not friends'. *(My call.)* Connections through a relay do not count for the relay's address: each relay
  has a share of its own, 24 being made and 48 open.
- **One address that leads nowhere does not cost another its dial.** Each network dials by itself, and calls through one
  relay do not wait for each other.
- **Where this machine is seen from.** For hole punches and for the test whether it can be reached, one machine's word
  counts once: the latest address that it reported, by its peer id. Those of the bootstrap peers and of the relays in
  use come first, then those that more machines report. 20 are offered at most, and all are forgotten when this PC's
  network changes, both as today.

### Remembering friends

For each network the app keeps, for each member that has proved itself:

- its peer id, when it was last connected, and up to 5 addresses: the 4 with the latest times, kept with them,
  and the one at which this machine last reached it directly, which has none and gives way only to another such one.
  Only addresses that may be dialled today: no home-network ones *(my call)*.

They are handed to the node when it joins a network. It dials them as soon as it can, in parallel with the search on the
public network, and they have their place in the list from the start. A failed dial goes by the usual schedule, which a
later time cuts short (above). A remembered friend has to prove itself like any other: at the first connection, and
again whenever it was fully disconnected.

**So that an old address stays good,** the app also keeps what this machine itself used last: its port, one for UDP and
one for TCP, and one relay. If a port is taken, another is used. *(My call: without it the memory helps only while the
friend's app keeps running.)* The relay is one through which a proven friend came during the last run in which any friend
proved itself; a run without friends changes nothing. The second relay is always chosen anew, so a relay that lets nobody through is not kept, and one
that turns bad is never the only one.

A friend is forgotten when it says that it left, when it answers that it is no member, when this machine leaves the
network, or after 90 days without a connection *(my call)*. At most 64 a network, the ones met last.

**The file:** `friends.json` in the settings folder, private to the user and written as `networks.json` is: never half,
and never over something that this copy of the app has not read. It has network ids, peer ids, addresses and times, no
code and no name. It is written when a friend proves itself for the first time, when what is kept changes, at most once
a minute, and at the end of the app. If it cannot be read it is set aside, and the app begins without it, with a line in
its log and no notice *(my call: nothing is lost that is not found again)*.

### The inviter's address in the invitation

The owner chose this on 2026-12-27, so that a first meeting does not hang on the public servers. An invitation reads
`Name: CODE +WAY`. The way holds the inviter's peer id and up to 3 of the addresses that it announces, relayed ones first,
none of the home network. It begins with a version and ends with a check, so that one that was cut off or changed is noticed.

- For whoever joins, the inviter is then a friend from memory: listed and dialled at once, in parallel with the search,
  and it must prove itself like any other.
- The code alone still works, and so does an invitation without a way, which is what an inviter without a known address
  gives. A way that cannot be read is left out, and the code still counts.
- It is not kept: if the app is started again before that first meeting, the search on the public network is what is
  left. A copy of the app from before M10 cannot read an invitation with a way, only the code in it.
- The way is not encrypted: the code to do it with stands next to it. Whoever reads an invitation could join anyway. The
  dialog says that the address is in it.
- It is as good as the address: once that has changed, the search finds the inviter as before.

### Old copies

A copy of the app from before M10 and one from after it do not find or recognise each other. The networks and codes are
the same, so putting the new exe on every PC is all there is to do. Today only the owner has copies.

## What strangers can still do

- **Hide friends.** Whoever runs the servers next to a network's key can leave friends out of the answers. All of them
  are not needed: with some 60 false servers next to the key, which honest ones know and name, an announcement reaches
  none of the honest ones there, and three or more lines that lie can use up a search. Remembered friends are still reached if their address is the same, and so is the inviter by whoever has the whole
  invitation. Any other first meeting is not protected against this.
- **See** how many machines announce under one key, their peer ids, which stay the same, and that this is this app.
- **See the address of whoever connects to them.** Each server that a member asks or tells learns the network's key, the
  member's peer id and where its connection comes from, all at once. One server placed next to the key is enough to
  collect that for all members, and whoever runs it can tell others. Relays see where a connection comes from too. Only
  a detour for everything, such as Tor, would hide that.
- **Be asked to test an address.** To find out whether it can be reached, the app names one address to some servers that
  it is connected to. Such a server may name us to others. (Of 459 answers on the public network none did.)
- **Block a friend's plain dials** with 8 silent connections from the friend's own address block (one IPv4 address, one
  /64). The way through a relay and the hole punch are left.
- See an attempt to connect from whoever remembers a friend at an address that now belongs to them. It fails, for they
  are not the friend.
- **With many addresses of their own,** fill the 64 connections being made at a friend's machine, or, against a friend
  not yet in its list, the 128 open ones. Done to both friends at once and without a break, that keeps them apart as
  long as it lasts.
- Slow a lookup: a server on the way can name invented servers, each good for a wait of up to 10 s. Others are asked
  meanwhile.
- Bury a key under more than 4 MiB of invented announcements at every server next to it. A friend is then found by some
  lookups and not by others.
- As a relay, drop the connections that go through it. There are two, and one is new at every start.

And **whoever has the code is a member**, with everything that this allows. For example, peers that stall can hold the
10 places of a member's relay for 60 s, again and again. The way out is a new network.

## How it is checked

**Tests,** all on 127.0.0.1, with test servers that can lie:
- the keys, sealed addresses and challenges against fixed examples, computed apart from the code;
- every way in which a sealed address can be wrong: another code, another machine, any one byte changed, two or four
  parts instead of three, an unknown version or bit;
- **nothing that goes to a server or to a stranger holds an address of this machine**, neither the introduction nor an
  announcement nor a hole punch at either end, with a port opened at the router and with relays in use. The one
  exception is the address in a request to test whether it can be reached;
- a friend that crashed and comes back through a relay gets the home-network path and a hole punch again;
- two friends on one home network still get the way through it;
- 2,000 invented announcers beside one friend: the friend is met at the first lookup, and **no invented one is ever
  dialled**, also when their ids are nearer to the key than any server's;
- a server that names honest servers as announcers does not keep them from being asked;
- a friend's id with false addresses, and with old sealed ones;
- two and three networks on one machine: each lookup finds what belongs to it;
- an answer above 256 KiB is read, and one without an end is cut off at the limit;
- a friend whose old address fails is dialled at once when a later time comes, and not for an old one;
- a clock that is wrong, on either side;
- 100 connected machines that never answer, and challenges by strangers: the list and a member that is away are
  untouched, and nothing that they were sent has the network's id;
- streams of strangers do not take a member's place; one machine that reports 100 addresses changes one entry; one
  source cannot take more than its part;
- a friend is met again after a restart of either one, and of both, while no server knows the key; a relay that let
  nobody through is not kept;
- an invitation with a way, without one, with a damaged one; a first meeting by invitation while no server knows the key;
- the file: damaged, from another copy, too many friends, the 90 days, a friend that left.

**By hand:** two copies of the app on this PC over the public network, each with two networks, while a throwaway program
announces 20 invented machines under one of the keys; restarts of one and of both; the idle connections and data as in
M4, which must not grow, and the time until two copies meet, which must not either (M4: 3 to 25 s). Once with the phone
on mobile data, since hole punches choose their addresses differently now.

**Not checked:** a real attacker, servers that work together, Linux beyond the automated tests.

## Left to the builder

Whether announcing finds the nearest servers with the search described here or the library's (but never with the
library's own announcing, which names the addresses in plain), the parsing and what of it is taken from a crate, where
what is sealed is opened, the names of types and files, the texts in the log, and how `mesh-probe` shows what was
ignored and keeps friends between two runs.
