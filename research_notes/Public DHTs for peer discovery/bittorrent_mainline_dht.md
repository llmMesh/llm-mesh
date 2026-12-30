# BitTorrent Mainline DHT as a peer-discovery layer for a non-BitTorrent app

Research date: 23 December 2026. Nothing was run or measured; this is desk research only.

How to read the labels:
- **[V]** = read in a primary source (specification, source code, crate docs, paper, author's own post).
- **[S]** = secondary source, or seen only in a search-result extract of the page, not in the full page.
- **[OLD]** = source older than 2020, possibly outdated.
- Items without a source are only under "Inferences" or "Gaps".
- Web pages and source files were read through an extraction tool, not line by line. Re-check any constant in the source before hard-coding it.

## What may a third party store? (a) announce_peer / get_peers

### Takeaway
Any 20-byte key works at protocol level; what is stored is only the announcer's IP (not choosable) and a port. Entries live about 30 to 45 minutes in the two C/C++ implementations read, so re-announce every 15 to 25 minutes, not every 2 hours.

### Cited Findings
**Protocol**
- [V] `announce_peer` needs a token obtained from a recent `get_peers` to the same node; the node must verify the token was sent to the same IP address. The IP therefore cannot be forged. — [BEP 5, created 2008, last modified Jan 2020](https://www.bittorrent.org/beps/bep_0005.html)
- [V] With `implied_port` non-zero, the `port` argument is ignored and the UDP packet's source port is stored. It was added in March 2013 to improve NAT support. — [BEP 5](https://www.bittorrent.org/beps/bep_0005.html)
- [V] BEP 5 gives **no peer expiry time and no rate limit**. In the reference design the token secret changes every 5 minutes and tokens up to 10 minutes old are accepted. — [BEP 5](https://www.bittorrent.org/beps/bep_0005.html)
- [V] "The only freely chooseable information is the 16 bit port number": no identity or other data can be attached. — [iroh blog, 11 Jul 2024](https://www.iroh.computer/blog/iroh-content-discovery)
- [V] No check that the infohash belongs to a real torrent appears in the announce handling read in libtorrent (20-byte `info_hash`, port, token). — [libtorrent node.cpp, RC_2_0](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/kademlia/node.cpp)

**Values by implementation**

| | Peer lifetime | Peers kept per infohash | Infohashes kept | Peers per reply | Token secret rotation |
|---|---|---|---|---|---|
| libtorrent RC_2_0 [V] | 45 min (30 min x 3/2) | 500 | 2000 | 100 max; IPv6 requesters get a quarter | 5 min, previous secret still valid |
| jech/dht (C library) [V] | 32 min | 2048 | 16384 | 50 max | random 15 to 45 min, previous still valid |
| Rust `n0-mainline` 0.4.0 (fork of `mainline`) [V] | **no time expiry**, LRU eviction only | 500 | 2000 | 20 max, random subset | current + previous secret; interval not seen |
| uTorrent / BitTorrent | not found | not found | not found | not found | not found |

Sources: [libtorrent dht_storage.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/kademlia/dht_storage.cpp), [libtorrent settings_pack.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/settings_pack.cpp), [libtorrent dht_tracker.cpp](https://github.com/arvidn/libtorrent/blob/RC_2_0/src/kademlia/dht_tracker.cpp), [jech/dht dht.c](https://raw.githubusercontent.com/jech/dht/master/dht.c), [n0-mainline server.rs](https://docs.rs/n0-mainline/0.4.0/src/n0_mainline/core/server.rs.html), [n0-mainline peers.rs](https://docs.rs/n0-mainline/0.4.0/src/n0_mainline/core/server/peers.rs.html), [n0-mainline tokens.rs](https://docs.rs/n0-mainline/0.4.0/src/n0_mainline/core/server/tokens.rs.html)

- [V] libtorrent drops new announces for unknown infohashes when its table is full, and drops new peers when a torrent's list is full. — [dht_storage.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/kademlia/dht_storage.cpp)
- [V] Re-announce periods in real clients: libtorrent default 15 min; Transmission 25 min + 0 to 3 min random, with a retry 5 to 9 s after a failure. — [settings_pack.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/settings_pack.cpp), [Transmission tr-dht.cc](https://raw.githubusercontent.com/transmission/transmission/main/libtransmission/tr-dht.cc)
- [V] Rust API: `announce_peer(info_hash, port: Option<u16>)`; `None` means implied port. `get_peers` streams `SocketAddrV4`, so the crate is **IPv4 only** for peers. Nodes usually return a random subset of 20, and the docs advise non-BitTorrent apps to add their own gossip. — [n0-mainline Dht docs](https://docs.rs/n0-mainline/latest/n0_mainline/struct.Dht.html)

**Commonly believed, not confirmed**
- "Peers are kept 30 minutes to 2 hours": the 30 to 45 minute end is confirmed for two implementations. The 2-hour figure belongs to BEP 44 items, not peers ([BEP 44](https://www.bittorrent.org/beps/bep_0044.html)).
- One Rust library's docs say the spec mentions a 24-hour expiry ([S] [bip_dht](https://docs.rs/crate/bip_dht/0.2.3)); this conflicts with BEP 5 as published, which has none.

### Inferences
- A group of 2 to 20 is far below every storage and reply cap, so one lookup can return the whole group. Several of the ~8 to 20 closest nodes should be asked, since each holds its own list.
- Stale entries (members that left or changed address) linger 30 to 45 min, and indefinitely on LRU-only nodes. The app must tolerate dead addresses.
- Anyone who knows the key can add junk peers. Peer-to-peer membership proof is mandatory, and attempts per lookup should be capped.

### Gaps
- uTorrent is closed source; no reliable figures found for lifetime or limits.
- The current `mainline` 8.0.1 server file could not be opened (404); the values are from its fork n0-mainline 0.4.0. The latest n0-mainline is 0.8.1, so they may have changed.
- Not checked: which jech/dht version Transmission ships.

## What may a third party store? (b) BEP 44 items

### Takeaway
BEP 44 gives up to 1000 bytes of signed, updatable data under an ed25519 key, enough for an encrypted address record per member. It is the mechanism the pkarr/iroh ecosystem uses, but part of the network (notably jech/dht) does not implement it, and no published success rate was found.

### Cited Findings
- [V] Storing nodes may reject a bencoded `v` over 1000 bytes (error 205) or a salt over 64 bytes (error 207). — [BEP 44, Draft, created Dec 2014, modified Feb 2017 [OLD]](https://www.bittorrent.org/beps/bep_0044.html)
- [V] Mutable items: target = SHA-1 of public key + optional salt; 64-byte ed25519 signature over salt, sequence number and value. A lower `seq` never replaces a higher one (302). Optional `cas` compare-and-swap (301). — [BEP 44](https://www.bittorrent.org/beps/bep_0044.html)
- [V] "Without re-announcement, these items MAY expire in 2 hours"; republish about hourly. Any node may republish a signed item without the private key. — [BEP 44](https://www.bittorrent.org/beps/bep_0044.html)
- [V] libtorrent: `dht_item_lifetime` defaults to 0, meaning no time expiry; if set, the floor is 120 min. It keeps 700 items per table and evicts by few announcers and large distance from the node ID. — [settings_pack.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/settings_pack.cpp), [dht_storage.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/kademlia/dht_storage.cpp)
- [V] n0-mainline 0.4.0: up to 1000 immutable and 1000 mutable values, LRU. — [server.rs](https://docs.rs/n0-mainline/0.4.0/src/n0_mainline/core/server.rs.html)
- [V] iroh's DHT lookup crate republishes unchanged records every hour and changed ones at once. — [iroh-mainline-address-lookup source](https://docs.rs/iroh-mainline-address-lookup/latest/src/iroh_mainline_address_lookup/lib.rs.html)

**Support by real nodes**
- [V] Implement it: libtorrent, `mainline`, n0-mainline. — [node.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/kademlia/node.cpp), [mainline README](https://github.com/pubky/mainline)
- [V] Do **not**: jech/dht handles only ping, find_node, get_peers, announce_peer; Transmission's DHT code has no put/get either. — [dht.c](https://raw.githubusercontent.com/jech/dht/master/dht.c), [tr-dht.cc](https://raw.githubusercontent.com/transmission/transmission/main/libtransmission/tr-dht.cc)

**Reliability**
- [V] The Rust crate changed its API in 7.0.0 (June 2026) so that `put` reports how many nodes acknowledged, and added a detailed `get` with counts of timeouts and invalid responses. — [mainline CHANGELOG](https://raw.githubusercontent.com/pubky/mainline/main/CHANGELOG.md)
- [V] Lost updates between concurrent writers of the same key are possible and detection is not guaranteed. — [mainline 6.2.0 source](https://docs.rs/crate/mainline/6.2.0/source/src/async_dht.rs)

### Inferences
- One key pair per member (or one group key with a different salt per member), all derived from the invite secret, avoids write conflicts. A single shared record would need `cas`.
- BEP 44 beats `announce_peer` where a member has several addresses (LAN, IPv6, relay) or where addresses should be hidden, since the value can be encrypted.
- Its drawback: the DHT does not observe your address for you; the app must first learn its external IP and port.

### Gaps
- **No measured share of nodes supporting BEP 44 and no measured put/get success rate was found.** Test this before committing.

## What may a third party store? (c) Other extensions

### Takeaway
BEP 42 (node ID tied to IP) and BEP 43 (read-only) shape how a client must behave. BEP 51 matters most for privacy, because nodes hand out samples of the keys they store.

### Cited Findings
- [V] **BEP 42**: the first 21 bits of the node ID must match a hash of the external IP; nodes that fail should not be used as storage targets; their requests should still be served; private ranges are exempt. — [BEP 42, Draft, 2014, modified 2016 [OLD]](https://www.bittorrent.org/beps/bep_0042.html)
- [V] libtorrent ships with enforcement off (`dht_enforce_node_id` false) but prefers verified IDs. — [settings_pack.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/settings_pack.cpp)
- [V] **BEP 45** (multi-homed nodes): one node ID per socket address, tokens and replies from the same socket. Informational draft. — [BEP 45, 2015, modified 2016 [OLD]](https://www.bittorrent.org/beps/bep_0045.html)
- [V] **BEP 51**: `sample_infohashes` returns a sample of the infohashes a node currently stores, for indexers. — [BEP 51, Draft, Dec 2016 [OLD]](https://www.bittorrent.org/beps/bep_0051.html)
- [V] libtorrent returns up to 20 keys per sample, refreshed every 6 hours by default. — [settings_pack.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/settings_pack.cpp)
- [V] **Signed peers** (new, not an accepted BEP): `announce_signed_peer` stores a public key + timestamp + signature under an infohash instead of IP:port. Draft of 24 Oct 2025, number unassigned. — [draft text](https://github.com/Nuhvi/mainline/blob/main/beps/bep_signed_peers.rst)
- [V] In n0-mainline 0.4.0 it was behind an `unstable` feature and only the crate's own version tag was treated as supporting it. The latest docs page does not list it. — [core.rs](https://docs.rs/crate/n0-mainline/0.4.0/source/src/core.rs), [latest docs](https://docs.rs/n0-mainline/latest/n0_mainline/struct.Dht.html)

### Inferences
- Signed peers fits "find who is under this key" well, but too few nodes are likely to support it to depend on in 2026.

### Gaps
- BEP 32 (IPv6 DHT) was not studied. The Rust crates' IPv4-only peer type matters on IPv6-first mobile networks.

## Can a node behind NAT announce and be found?

### Takeaway
Yes, it can announce and it will be listed, with the NAT's external IP and, with `implied_port`, the external port of the DHT socket's mapping. Being listed does not mean being reachable: the mapping was opened towards DHT nodes, not towards the other member.

### Cited Findings
- [V] With `implied_port`, libtorrent, jech/dht and n0-mainline store the packet's source port; the IP is always the packet's source IP. — [node.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/kademlia/node.cpp), [dht.c](https://raw.githubusercontent.com/jech/dht/master/dht.c), [n0-mainline server.rs](https://docs.rs/n0-mainline/0.4.0/src/n0_mainline/core/server.rs.html)
- [V] **BEP 43**: a read-only node adds `ro=1` to its queries and does not answer queries. Others should keep it out of their routing table but still answer it normally. Made for nodes behind restrictive NATs and for mobile devices. — [BEP 43, Draft, Oct 2014 [OLD]](https://www.bittorrent.org/beps/bep_0043.html)
- [V] libtorrent honours `ro` when received; jech/dht has no code for it. — [node.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/kademlia/node.cpp), [dht.c](https://raw.githubusercontent.com/jech/dht/master/dht.c)
- [V] Rust `mainline` client mode stores and queries but accepts no incoming requests. Its default adaptive mode starts as client and becomes a server after 15 minutes at a publicly reachable address. — [mainline README](https://github.com/pubky/mainline)
- [V] n0-mainline's current default is client mode **without** automatic promotion. — [config.rs](https://docs.rs/crate/n0-mainline/latest/source/src/actor/config.rs)
- [V] iroh's author wrote that a node that "frequently switches networks or is behind a NAT can not" usefully announce itself directly as a content provider. — [iroh blog, Jul 2024](https://www.iroh.computer/blog/iroh-content-discovery)
- [V] About 30% of nodes did not respond to queries in a 2010 to 2013 study, and the authors lean towards firewalls as the cause. — [Wang & Kangasharju, P2P 2013 [OLD]](https://www.cl.cam.ac.uk/~lw525/publications/P2P2013_13.pdf)

### Inferences
- Read-only does not hinder this use: get, put and announce are all outbound request/response exchanges. It only means the node gives no service back.
- `implied_port` is useful only if **the DHT and the app's transport share one UDP socket**. With two sockets, the DHT publishes the wrong port. n0-mainline exposes `send_datagram` and `set_datagram_hook` ([docs](https://docs.rs/n0-mainline/latest/n0_mainline/struct.Dht.html)), which look usable for sharing its socket; whether that suits a libp2p QUIC transport was not checked.
- Behind a symmetric NAT (some mobile carriers), each DHT node sees a different port, so different nodes store different, mostly useless ports.
- Members on the same home network appear with the same external IP and may not reach each other through it; local discovery (mDNS) is needed too.
- A UPnP/PCP port mapping plus an explicit `port` makes the stored address truly reachable.

### Gaps
- Exact NAT/firewall proportions among today's nodes: not found.

## Lookup and announce latency; network size

### Takeaway
Published lookup figures range from under 200 ms (tuned research clients, 2011) to 1 to 20 s (stock Transmission, 2019). No 2025-2026 measurement was found. Size is probably about 10 million or more nodes, but the last peer-reviewed figure is from 2013.

### Cited Findings
**Latency**
- [V] 1 to 20 s, roughly uniform, for Transmission lookups of the top 100 torrents. — [VPN0 paper, Oct 2019 [OLD]](https://arxiv.org/pdf/1910.00159)
- [S] Tuned node implementations: median under 200 ms, 99th percentile just above 500 ms. — [Jimenez, KTH licentiate thesis, 2011 [OLD]](https://people.kth.se/~rauljc/lic/111101-jimenez2011licentiate-A4.pdf)
- [S] uTorrent (about 60% of nodes then): median about 650 ms, 75th percentile about 1 s. — [thesis slides, 2011 [OLD]](https://people.kth.se/~rauljc/lic/jimenez2011licentiate_slides.pdf)
- [S] A 2007 study found medians around one minute for the then most popular implementation. — quoted in [the same thesis [OLD]](https://people.kth.se/~rauljc/lic/111101-jimenez2011licentiate-A4.pdf)
- [V] iroh says DHT lookups are slower than its DNS lookup, without numbers. — [iroh docs, read Dec 2026](https://docs.iroh.computer/connecting/dht-address-lookup)

**Size**
- [V] 15 to 27 million concurrent users with ~10 million daily swing; stable 2012 to 2013. Earlier methods undercounted heavily. — [P2P 2013 [OLD]](https://www.cl.cam.ac.uk/~lw525/publications/P2P2013_13.pdf)
- [V] `mainline` authors: about 10 million nodes, undated; their estimator is expected to underestimate on the real network. — [censorship-resistance.md](https://raw.githubusercontent.com/pubky/mainline/main/docs/censorship-resistance.md), [dht_size_estimate.md](https://raw.githubusercontent.com/pubky/mainline/main/docs/dht_size_estimate.md)
- [V] pkarr README: over 10 million active nodes (no method given). — [pkarr](https://github.com/pubky/pkarr)
- [S] In 30 days to Sept 2025, IPinfo saw 3.15 million DHT IPs at Rostelecom, 1.14 million at Korea Telecom, 0.38 million at Comcast. The article repeats 20 to 30 million peers as earlier researchers' estimate. — [TorrentFreak, 27 Sep 2025](https://torrentfreak.com/bittorrents-dht-and-how-customers-of-major-isps-help-keep-it-vibrant-alive-250927/)

### Inferences
- Plan for seconds, not milliseconds: show "searching", stream results as they arrive, and try cached addresses first. A cold start adds DNS and bootstrap time.
- An announce needs a lookup first (for tokens), then one more round trip, so it costs slightly more than a lookup.

### Gaps
- No figures from `mainline` or pkarr authors on lookup or publish time were found. No announce-only measurement was found.
- The KTH pages returned 404; those figures come from search extracts.

## Bootstrap

### Takeaway
Four or five public hosts, run by three or four separate parties, serve as entry points. They are needed only on first start; saving the routing table is standard practice and part of the spec.

### Cited Findings

| Host | Operator | Notes |
|---|---|---|
| router.bittorrent.com:6881 | BitTorrent Inc. (2013 post) | also port 8991 in 2013 |
| router.utorrent.com:6881 | BitTorrent Inc. (2016 post) | port from [S]; absent from the Transmission and n0-mainline lists read |
| dht.libtorrent.org:**25401** | libtorrent project (2016 post) | libtorrent's only default |
| dht.transmissionbt.com:6881 | Transmission project (inferred from the domain) | |
| relay.pkarr.org:6881 | pkarr project (inferred from the domain) | default in n0-mainline |
| dht.aelitis.com:6881 | Vuze/Azureus | [S], current state unknown |

Sources: [BitTorrent engineering blog, Dec 2013 [OLD]](https://engineering.bittorrent.com/?p=55), [libtorrent blog, Sept 2016 [OLD]](https://blog.libtorrent.org/2016/09/dht-bootstrap-node/), [settings_pack.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/settings_pack.cpp), [tr-dht.cc](https://raw.githubusercontent.com/transmission/transmission/main/libtransmission/tr-dht.cc), [n0-mainline config.rs](https://docs.rs/crate/n0-mainline/latest/source/src/actor/config.rs), [anacrolix/dht docs](https://pkg.go.dev/github.com/anacrolix/dht/v2)

- [V] The BitTorrent server software is open source, so anyone can run one. — [BitTorrent blog, 2013 [OLD]](https://engineering.bittorrent.com/?p=55)
- [V] Bootstrap nodes answer repeat requests from the same IP with fewer nodes. — [libtorrent blog, 2016 [OLD]](https://blog.libtorrent.org/2016/09/dht-bootstrap-node/)
- [V] "The routing table should be saved between invocations." — [BEP 5](https://www.bittorrent.org/beps/bep_0005.html)
- [V] Transmission saves up to 300 nodes per IP family and accepts a user `dht.bootstrap` file. — [tr-dht.cc](https://raw.githubusercontent.com/transmission/transmission/main/libtransmission/tr-dht.cc)
- [V] The Rust crates offer `to_bootstrap()` to export the routing table and `extra_bootstrap()` to add nodes. — [mainline CHANGELOG](https://raw.githubusercontent.com/pubky/mainline/main/CHANGELOG.md)

### Inferences
- An invite code could carry a few recently good DHT node addresses, or a member's own address, so that a new member can start even if all public hosts are blocked by DNS.

### Gaps
- No uptime statistics or confirmed 2025-2026 outage reports were found for these hosts.

## NAT traversal

### Takeaway
Mainline helps you learn your external address and find candidates; it does not connect two NATed peers. BEP 55 is a peer-wire extension needing a third peer already connected to both. The app must bring its own hole punching and a relay fallback.

### Cited Findings
- [V] **BEP 55**: a relaying peer already connected to the target sends `connect` to both sides, which then open uTP connections to each other. It rides on the peer extension protocol (BEP 10) and uTP (BEP 29), not on the DHT. — [BEP 55, Accepted, Dec 2018 [OLD]](https://www.bittorrent.org/beps/bep_0055.html)
- [V] BEP 42 responses should carry an `ip` field with the requester's IP **and port** as seen by the responder. A client should compare several nodes before trusting it. — [BEP 42](https://www.bittorrent.org/beps/bep_0042.html)
- [V] libtorrent sends `ip` in its responses and uses the received value to learn its own external address. — [node.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/kademlia/node.cpp)
- [V] Rust `mainline` exposes a best-estimate `public_address()` and a `firewalled()` flag. — [CHANGELOG](https://raw.githubusercontent.com/pubky/mainline/main/CHANGELOG.md)
- [V] For scale, libp2p's **relay-coordinated** hole punching on the live IPFS network: 82.9% success for port-restricted cone NAT, 39.7% for symmetric (small sample, authors doubt it). — [ProbeLab, 3 Aug 2026](https://probelab.io/blog/can-libp2p-punch-through-nats/)
- [S] Overall conditional success 70% ± 7.1%, once relay reservation and address discovery have succeeded. — [Trautwein et al., Nov 2025](https://arxiv.org/html/2510.27500v1)

### Inferences
- Comparing the port reported by several DHT nodes is a free STUN-like test: same port everywhere suggests hole punching is feasible; different ports mean symmetric NAT.
- **Uncoordinated punching by polling is possible but fragile**: both sides must send at the same time, while a UDP mapping often lasts only tens of seconds and a lookup takes seconds. If both members are online, they see each other's entry and can both keep sending from the shared socket. If only one side polls, it fails.
- A third group member that is reachable can act as relay/coordinator (libp2p relay + DCUtR). Groups where every member is behind a hard NAT need a public relay from elsewhere; Mainline offers none.

### Gaps
- No measurement of DHT-only (no relay) hole-punching success was found. No figures specific to phone hotspots were found.

## Abuse, rate limits and etiquette

### Takeaway
Non-BitTorrent use exists openly and no published objection was found, but no permission or policy was found either. Implementations limit by source IP; normal use by a small app stays well below the limits.

### Cited Findings
- [V] pkarr stores DNS records on Mainline by design, and iroh offers an opt-in Mainline lookup crate. — [pkarr](https://github.com/pubky/pkarr), [iroh docs](https://docs.iroh.computer/connecting/dht-address-lookup)
- [V] BEP 44, for storing arbitrary data, was written by libtorrent's author and a co-author. — [BEP 44](https://www.bittorrent.org/beps/bep_0044.html)
- [V] The 2013 paper already described Mainline as an ecosystem "not restricted to any particular type of content or application". — [P2P 2013 [OLD]](https://www.cl.cam.ac.uk/~lw525/publications/P2P2013_13.pdf)
- [V] pkarr's own etiquette: "for discovery, not storage", with aggressive caching. — [pkarr](https://github.com/pubky/pkarr)
- [V] **libtorrent**: a source sending 50 messages within 10 s is ignored for 5 minutes. DHT upload is capped at 8000 (bytes/s; unit not stated in the file). — [dos_blocker.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/kademlia/dos_blocker.cpp), [settings_pack.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/settings_pack.cpp)
- [V] **jech/dht**: a global (not per-IP) bucket of 400 requests refilled at 100/s, excess silently dropped; a 10-entry blacklist for nodes sending malformed replies. — [dht.c](https://raw.githubusercontent.com/jech/dht/master/dht.c)
- [V] **Rust mainline**: no built-in server rate limit. — [README](https://github.com/pubky/mainline)

**Network blocking and security software**
- [S] Suricata has a BitTorrent DHT parser, and an Emerging Threats rule "ET P2P BitTorrent DHT ping request" matches the first bytes of the bencoded packet. — [parser source](https://docs.rs/crate/suricata/8.0.0/source/src/bittorrent_dht/parser.rs), [Suricata issue 1534](https://redmine.openinfosecfoundation.org/issues/1534?tab=notes)
- [S] Some large European ISPs interfered with BitTorrent on **mobile** networks although most did not. — [TorrentFreak, 29 Aug 2019 (date from its URL) [OLD]](https://torrentfreak.com/isps-block-bittorrent-traffic-despite-eu-net-neutrality-regulation-190829/)
- [S] Microsoft, March 2021: "We detect torrent applications for enterprise machines per our PUA criteria"; other criteria may trigger on consumer PCs. This is about applications, not DHT traffic. — [TorrentFreak, 18 Mar 2021](https://torrentfreak.com/utorrent-continues-to-be-flagged-as-severe-threat-and-its-not-alone-210318)

### Inferences
- Mainline packets are unencrypted and trivially recognisable. On company, school or some hotspot networks they may be dropped or raise a "BitTorrent" alert against the user. The DHT must be one discovery path among several, with a setting to turn it off.
- Client mode sends mainly outbound UDP, so it should not normally need a Windows firewall inbound rule; a server-mode listener may trigger the prompt. Not tested.
- Good manners: announce every 15 to 25 min, republish BEP 44 hourly, cache results, back off, and run as a server node when publicly reachable.

### Gaps
- Tribler, Resilio Sync and others: current use of Mainline not confirmed from a primary source.
- No antivirus documentation about DHT traffic itself, and no recent (2024+) measurement of ISP throttling of DHT, was found.
- Absence of maintainer objections rests on a small number of searches.

## Privacy

### Takeaway
Treat every announced IP:port as public. The key is not secret either: storing nodes see it and BEP 51 hands out samples, so an outsider can learn the key without the invite, then list the group's addresses. BEP 44 with encryption hides the addresses in the record, but not the publisher's IP from the storing nodes.

### Cited Findings
- [V] `get_peers` has no access control: anyone with the infohash gets the stored addresses. — [BEP 5](https://www.bittorrent.org/beps/bep_0005.html)
- [V] BEP 51 exists so indexers can survey stored infohashes, and says passive observation of `get_peers` had encouraged node-ID spoofing. — [BEP 51](https://www.bittorrent.org/beps/bep_0051.html)
- [S] Commercial collection is real: IPinfo observes DHT IP addresses and their networks. — [TorrentFreak, Sept 2025](https://torrentfreak.com/bittorrents-dht-and-how-customers-of-major-isps-help-keep-it-vibrant-alive-250927/)
- [S] "I Know What You Download" harvests torrents and the IPs connected to them; the article says the data is not suitable for prosecuting users. — [TorrentFreak, Oct 2022](https://torrentfreak.com/i-know-what-you-download-overwhelmed-by-bogus-dmca-notices-221023/)
- [S] A security vendor markets detection of company IPs seen in DHT networks (title only; page returned 403). — [SOCRadar](https://socradar.io/blog/how-to-detect-if-your-ip-addresses-are-being-used-in-dht-networks/)
- [S] Researchers tracked 7.9 million IPs downloading 1.5 million torrents in 16 days by crawling the (separate) Vuze DHT. — [Wolchok & Halderman, WOOT 2010 [OLD]](https://usenix.org/legacy/event/woot10/tech/full_papers/Wolchok.pdf)
- [S] Indirect evidence such as tracker listings was shown to be weak proof of participation. — [Piatek et al., HotSec 2008 [OLD]](https://www.usenix.org/legacy/event/hotsec08/tech/full_papers/piatek/piatek_html/)
- [V] iroh publishes **only relay addresses, not direct IPs, to the DHT by default**, to avoid exposing IP addresses. — [iroh-mainline-address-lookup source](https://docs.rs/iroh-mainline-address-lookup/latest/src/iroh_mainline_address_lookup/lib.rs.html)
- [V] iroh's author warns that unencrypted published records exposed approximate region and a private LAN IP, and advises against publishing if you do not want global discovery. — [iroh blog, Feb 2024](https://www.iroh.computer/blog/iroh-global-node-discovery)

### Inferences
**Could the app's users appear in such data sets? Yes.** Any DHT use exposes the IP to the nodes contacted, and an announced random key looks like a torrent with no metadata.
- Likely consequence: the IP is labelled "BitTorrent DHT participant" in IP-reputation or company monitoring data. A copyright claim is improbable, since those need a named work and the key maps to none. This is reasoning, not a sourced fact.
- Crawlers may also try to connect to the announced port to fetch metadata, so expect unsolicited BitTorrent handshakes there.

**What the two approaches reveal**

| Observer | announce_peer | BEP 44, encrypted value |
|---|---|---|
| Storing nodes (~8 to 20) | key, every member's IP:port, times | key/target, publisher's IP, size, `seq`, update times; not the content |
| Anyone who learns the key | full list of member addresses | ciphertext, `seq` (activity pattern) |
| Members | all addresses | all addresses |
| Local network / ISP | that BitTorrent DHT is used, plus the key in clear | same |

- BEP 51 samples infohashes held for peers (libtorrent samples its torrent map, not its item tables: [dht_storage.cpp](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/kademlia/dht_storage.cpp)), so BEP 44 targets are less exposed to that route.
- Derive the key by a KDF from a high-entropy secret plus a date, so keys rotate and long-term tracking is cut; allow for clock skew by looking up the neighbouring period too.
- A former member keeps the secret and can keep locating the group until the invite secret changes.

### Gaps
- iknowwhatyoudownload.com returned 403: its current method and volumes were not verified at the source.
- No documented case was found of a non-BitTorrent app's users being listed or receiving notices.
