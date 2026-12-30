# Public rendezvous networks other than the IPFS Amino DHT and BitTorrent Mainline DHT

Research date: 2026-12-23. Web pages were read through a summarising fetch tool. Items marked **[snippet]** were seen only in search-result summaries, not on the opened page, so treat them as weaker. Nothing was installed or tested. "Undated" means the page is a live page read on 2026-12-23.

## Which candidates are realistic, and which are ruled out?

### Takeaway
Three candidates survive. Nostr relays are the best fit as a rendezvous and signalling channel. HyperDHT is the closest functional match, because discovery and hole punching come together, but its Rust port is young. Tor onion services through arti can do rendezvous and transport with no NAT problem, at a speed cost. iroh is the most mature Rust stack, but its defaults rest on one company's servers, and its DHT mode is just Mainline. Public torrent trackers are usable only as a fallback.

### Cited Findings

| Candidate | Verdict | Deciding reason |
|---|---|---|
| Nostr relays | **Realistic (rendezvous + signalling)** | Many independent operators; Rust SDK; working precedents |
| HyperDHT / Hyperswarm | **Realistic, with maturity risk** | Public DHT with built-in hole punching; Rust port dates from April 2026 |
| Tor onion services (arti) | **Realistic (fallback, or transport)** | Volunteer network, pure Rust, no NAT traversal needed; slower |
| iroh | **Realistic as a library; fails the hard requirement by default** | Default lookup and relays are run by n0 |
| BitTorrent trackers | **Fallback only** | Returns IP:port pairs, but no payload, no privacy, off-purpose use |
| Veilid | **Watch, not now** | Rust-native, but wire and bootstrap breaks through December 2026 |
| I2P (emissary) | **Watch, not now** | Embeddable Rust router, low adoption |
| Public MQTT brokers | Ruled out | Test services with no guarantee |
| libp2p rendezvous | Ruled out | A protocol, not a network: no public points found |
| Waku / Logos Messaging | Ruled out | Stale Rust bindings; network still at testnet stage |
| Tox DHT | Ruled out | Rust implementation looks inactive |
| GNUnet | Ruled out | Windows support dropped; Rust bindings dead |
| Yggdrasil | Ruled out | Go, an overlay network rather than a lookup service |
| Matrix | Ruled out | Homeserver accounts needed |
| rift, Warren, "Predictive Rendezvous" | Ruled out | Experimental, tiny or not built |

Evidence for the ruled-out and "watch" rows:
- **MQTT:** the MQTT wiki says its listed test brokers, with two exceptions, carry no guarantee of service **[snippet]** — [mqtt.org wiki](https://www.github.com/mqtt/mqtt.org/wiki/public_brokers). A HiveMQ forum user called connections to the public broker "flakey at best" **[snippet, undated]** — [HiveMQ forum](https://community.hivemq.com/t/public-broker-recently-overloaded/3668)
- **libp2p rendezvous:** any node can act as a rendezvous point **[snippet]** — [libp2p docs](https://docs.libp2p.io/docs/rendezvous/). The Rust crate defaults to a 2 h minimum and 72 h maximum TTL **[snippet]** — [libp2p-rendezvous 0.17.1](https://docs.rs/crate/libp2p-rendezvous/0.17.1/source/src/lib.rs). The search found no list of public points.
- **Waku:** `waku-bindings` last released as 0.6.0 in February 2024, and its docs build failed **[snippet]** — [docs.rs](https://docs.rs/waku-bindings). A third-party profile puts public testnet with incentives in 2026 and mainnet in 2027 **[snippet, aggregator]** — [RootData](https://www.rootdata.com/projects/detail/Waku?k=MTA0MjA%3D)
- **Tox:** the `tox` crate is at 0.0.6 with an unfinished feature list **[snippet]** — [docs.rs](https://docs.rs/crate/tox/0.0.6). Its README still says the client part is being worked on **[snippet]** — [tox-rs](https://github.com/tox-rs/tox)
- **GNUnet:** version 0.11.7 (2019) dropped win32/mingw support **[snippet, old]** — [gnunet.org](https://www.gnunet.org/en/news/2019-0.11.7.html). Version 0.27 came out in March 2026 with known major TRANSPORT issues **[snippet]** — [Phoronix](https://www.phoronix.com/news/GNUnet-0.27-Released)
- **Yggdrasil:** describes a testbed overlay with an optional TUN adapter; `yggstack` runs it over a userspace TCP/IP stack without TUN **[snippet]** — [yggstack](https://github.com/yggdrasil-network/yggstack). Listed public peers are not guaranteed to be online **[snippet]** — [public-peers](https://github.com/yggdrasil-network/public-peers/)
- **Matrix:** the spec says homeservers should rate-limit clients **[snippet]** — [Matrix spec](https://spec.matrix.org/latest/client-server-api/)
- **Newcomers:** `rift-dht` is a libp2p Kademlia wrapper released only on 10-11 February 2026 **[snippet]** — [lib.rs](https://lib.rs/crates/rift-dht). Warren's DHT-cover rendezvous is described as designed, not built **[snippet]** — [Warren](https://warren.lantern.io/)

### Inferences
- "DNS-based schemes" in practice means pkarr over a hosted DNS server (iroh's design) or the project's own DNS zone. Both need a server that somebody specific runs.
- Yggdrasil and Matrix were rejected mainly on fit. An embedded Go stack or per-user accounts are heavy for a lookup problem that Nostr solves with a WebSocket.
- MQTT has the same shape as Nostr (publish/subscribe through strangers) with fewer, less committed operators.

### Gaps
- No source confirms that zero public libp2p rendezvous points exist, only that none was found.
- Matrix registration rules and Yggdrasil embedding from Rust were not researched in depth.

## Nostr relays as rendezvous and signalling

### Takeaway
Members derive a key from the invite code and publish encrypted address records to several relays. It works over outbound WebSockets, so it survives any NAT, and it can carry the live exchange needed for simultaneous hole punching. Relays are individually unreliable, so redundancy is mandatory.

### Cited Findings
**Storage and retention**
- Relays are not expected to store ephemeral events (kinds 20000-29999). For addressable events (30000-39999) they keep only the latest per kind, pubkey and `d` tag — [NIP-01](https://raw.githubusercontent.com/nostr-protocol/nips/master/01.md) (undated)
- The sample configuration of strfry, a widely used relay, rejects ephemeral events older than 60 s and deletes them after 300 s. It rejects events dated more than 900 s ahead, caps an event at 64 KiB, and allows 200 subscriptions per connection — [strfry.conf](https://raw.githubusercontent.com/hoytech/strfry/master/strfry.conf) (undated)

**Limits and rules**
- Each relay sets its own policy and can advertise message size, subscription, authentication, payment and restricted-write limits — [NIP-11](https://raw.githubusercontent.com/nostr-protocol/nips/master/11.md). Its two live examples, nostr.wine and nostr.land, both require payment.
- Refusals use standard prefixes such as `rate-limited`, `pow`, `restricted` and `blocked` — [NIP-01](https://raw.githubusercontent.com/nostr-protocol/nips/master/01.md)
- Damus's `noteguard` plugin for strfry limits writes per IP; its example is 8 posts per minute **[snippet]** — [noteguard](https://github.com/damus-io/noteguard)

**Availability**
- A study of 712 relays from July to December 2023 found 20% of them down for more than 40% of the period **[snippet; data older than 2024, possibly outdated]** — [arXiv 2402.05709](https://arxiv.org/html/2402.05709v2)
- A blog claims about 95% of relays do not cover their costs and that 343 of 1,000+ tracked relays have gone dark **[snippet, low confidence]** — [DEV Community](https://dev.to/jonathan_greenallidoizc/95-of-nostr-relays-cant-cover-costs-heres-why-that-matters-189l)

**Precedents**
- Trystero, a browser P2P library, uses Nostr as its default strategy. It cites hundreds of active relays and calls this its most redundant option. It encrypts session descriptions with a key derived from app ID and room ID, or from a password — [Trystero 0.25.2 README](https://unpkg.com/trystero@0.25.2/README.md)
- `nostr-vpn` (Rust; Windows, Linux, macOS) has optional "Nostr-assisted discovery", connects directly when possible and otherwise routes through neighbours — [README](https://raw.githubusercontent.com/mmalmi/nostr-vpn/master/README.md). A news summary says discovery and NAT traversal use encrypted gift-wrapped messages on public relays **[snippet]** — [Yellow](https://yellow.com/news/satoshi-era-bitcoin-dev-vpn-spies-hate)
- `hashtree-webrtc` (Rust) signals over ephemeral kind 25050 **[snippet]** — [docs.rs](https://docs.rs/crate/hashtree-webrtc/0.2.6/source/README.md)
- `matchbox_socket_nostr` 0.6.4 is a self-described test fork — [docs.rs](https://docs.rs/matchbox_socket_nostr)

**Rust implementation**
- `nostr-sdk` 0.45.7 (2026-11-28), MIT, 2.2 million downloads. Versions 0.45.0 to 0.45.6 are all yanked — [crates.io](https://crates.io/api/v1/crates/nostr-sdk)
- Its maintainers label it ALPHA and warn of breaking API changes — [nostrdevkit/nostr](https://github.com/nostrdevkit/nostr)

### Inferences
- **Latency:** one WebSocket connect, a subscription and a push, so probably about 1-3 s. This is estimated, not measured.
- **Bootstrap:** a relay list shipped in the app, ideally refreshable and also carried in the invite code. No single operator is essential.
- **NAT help:** none directly. The relay carries candidate addresses and "punch now" messages, but the app still needs its own public address from STUN, UPnP or other peers, and there is no data relay when punching fails.
- **Good record design:** an addressable event under a per-group derived key for "where was I last", plus ephemeral events for live punching. Rotate the derived key by time period so relays cannot follow a group for long.
- **Observer view:** a relay sees each member's IP address, timing, and that these IPs use the same key or tag. It does not see addresses or names if the content is encrypted. This links group members to one another.
- **Clock dependence:** the 60 s ephemeral limit would reject a machine whose clock is over a minute slow.
- **Etiquette:** a few small events per member every several minutes should fit under a limit such as 8 per minute per IP. Reconnect storms, or several members behind one NAT, might not.
- **Biggest risk:** relay churn and policy drift. Relays can start demanding payment, authentication or proof of work without notice. Mitigate by publishing to 5 or more and treating any one success as enough.

### Gaps
- No current count of free, writable relays. The nostr.watch API returned HTTP 502.
- No current write limits found for the largest relays (Damus, nos.lol, Primal).
- The reason for the `nostr-sdk` yanks was not found.

## HyperDHT / Hyperswarm

### Takeaway
This is the only candidate where one public network does discovery, hole-punch coordination and handshake relaying. The reference is JavaScript. A wire-compatible Rust port, `peeroxide`, now exists, but it is eight months old, apparently single-author and little used.

### Cited Findings
**Discovery and storage**
- Peers announce a key pair under a 32-byte topic and look the topic up. An announce can list up to three relay nodes that speed up connecting — [hyperdht README](https://github.com/holepunchto/hyperdht) (undated)
- Announce records default to a 20-minute maximum age. Mutable and immutable values default to 48 hours — [index.js](https://raw.githubusercontent.com/holepunchto/hyperdht/main/index.js) (undated)
- Lookup replies carry at most 20 records per topic — [persistent.js](https://raw.githubusercontent.com/holepunchto/hyperdht/main/lib/persistent.js)

**Bootstrap**
- Three default nodes, node1 to node3.hyperdht.org, port 49737; they can be overridden — [README](https://github.com/holepunchto/hyperdht). The package README says they are served "on behalf of the commons" **[snippet]** — [unpkg](https://unpkg.com/hyperdht@6.20.5/README.md)

**NAT traversal**
- The DHT does UDP hole punching for both servers and clients — [README](https://github.com/holepunchto/hyperdht). A connection is set up through two intermediary nodes, one chosen by each side **[snippet]** — [Context7 copy of docs](https://context7.com/holepunchto/hyperdht/llms.txt?tokens=10000)

**Licence and Rust status**
- The JavaScript reference is MIT — [README](https://github.com/holepunchto/hyperdht)
- `peeroxide` 1.8.3 (2026-11-23), MIT OR Apache-2.0, first released 2026-04-25, 7,070 total downloads — [crates.io](https://crates.io/api/v1/crates/peeroxide)
- Its README claims live interoperability with Node.js, uses tokio, and has a `with_public_bootstrap()` setting. It lists macOS and Linux binaries and does not mention Windows — [README](https://raw.githubusercontent.com/Rightbracket/peeroxide/main/README.md)
- The author presented it as a solo project built with heavy AI assistance, and called it production-ready — [Show HN copy](https://hnshowcase.com/post/47907096/peeroxide-full-wire-compatible-rust-implementation-of-hypers) (April 2026)
- The changelog contradicts that early claim. Until 1.7.4 (November 2026) every attempt by a Node.js client to reach a firewalled Rust server timed out. Version 1.8.0 fixed four remote denial-of-service advisories — [CHANGELOG](https://raw.githubusercontent.com/Rightbracket/peeroxide/main/peeroxide/CHANGELOG.md)
- Older crates `hyperdht` 0.1.1 and `hyperswarm` 0.1.0 are marked work in progress and unstable **[snippet]** — [docs.rs](https://docs.rs/crate/hyperdht/0.1.1)

### Inferences
- **Latency:** likely a few seconds. The 1.8.1 changelog entry speaks of finding peers "within seconds" after a fix; no measurement was found.
- **Group size:** the 20-record cap sits exactly at the 20-member maximum. Stale entries from a rekeyed member, or junk announces by anyone who knows the topic, could crowd real members out.
- **Observer view:** storing nodes see the topic hash, member public keys and the announcers' IP addresses. The topic must be derived from the secret, not from a group name.
- **Integration cost:** its connections run over its own transport (UDX with Noise), not QUIC. An app on another transport would either adopt the whole stack or use only mutable records and lose the hole punching.
- **Centralisation:** the DHT is public, but the default entry points share one domain. A client with cached nodes could rejoin without them.
- **Biggest risk:** depending on a very young Rust port that must track an unversioned JavaScript reference controlled by one company.

### Gaps
- No source states who operates the bootstrap machines (Holepunch is the likely party), nor any terms of use.
- Network size, hole-punch success rate, value size limit and Windows behaviour of `peeroxide` were not found.

## iroh

### Takeaway
iroh reached a stable 1.0 in June 2026 and is the most mature Rust option. However, default lookup and the public relays belong to one company, n0, which says the relays are for development and hobby use only. Without n0, discovery is Mainline and relays must be found elsewhere.

### Cited Findings
**Maturity**
- 1.0 was announced on 2026-06-15 with stable wire protocol and APIs — [iroh blog](https://iroh.computer/blog/v1)
- Latest is 1.7.0 (2026-12-10), MIT OR Apache-2.0, 6.4 million downloads, with a minor release roughly every two to four weeks since August — [crates.io](https://crates.io/api/v1/crates/iroh)

**Discovery**
- By default, endpoints publish a signed record to n0's server and resolve through `dns.iroh.link` — [iroh docs](https://docs.iroh.computer/llms-full.txt)
- Source comments say this server does not interact with Mainline and is a more centralised service. Records are republished every 5 minutes with a 30 s DNS TTL — [pkarr.rs, iroh 1.0.0](https://docs.rs/crate/iroh/1.0.0/source/src/address_lookup/pkarr.rs)
- The Mainline option is off by default and in a separate crate, `iroh-mainline-address-lookup`. It can run alone, and lookups are slower than DNS — [DHT lookup docs](https://docs.iroh.computer/connecting/dht-address-lookup)
- mDNS for local networks is also available but off by default — [iroh docs](https://docs.iroh.computer/llms-full.txt)
- Lookup starts from an endpoint ID; you cannot find a peer without already knowing it — [iroh docs](https://docs.iroh.computer/llms-full.txt)
- A third-party crate, `distributed-topic-tracker`, adds shared-secret topic discovery over Mainline **[snippet]** — [docs.rs](https://docs.rs/crate/distributed-topic-tracker/0.3.5/source/README.md)

**Public relays**
- Run by n0; free, no account. "Development and hobby use only", no SLA, rate-limited with no published figure, and n0 may block abusers. Relays see IP addresses, times and volumes, not content — [public relay docs](https://docs.iroh.computer/iroh-services/relays/public)
- **Sources conflict on version support.** The 1.0 announcement says v1.0 relays run until end of life — [blog](https://iroh.computer/blog/v1). The docs say only the latest stable release is officially supported and older ones can be dropped at any time — [docs](https://docs.iroh.computer/iroh-services/relays/public)
- Relays for 0.35 end on 2026-12-31 — [blog](https://iroh.computer/blog/v1)
- The production alternative is $19/month with an account and API key: 100 GB egress and a 5 MB/s limit — [shared relays](https://docs.iroh.computer/iroh-services/relays/shared)
- The relay binary is open source and can be self-hosted — [relay docs](https://docs.iroh.computer/concepts/relays)

**NAT traversal**
- n0 says about 9 in 10 network configurations allow a direct connection — [iroh docs](https://docs.iroh.computer/llms-full.txt). This is a vendor figure. An independent study of libp2p's hole punching found about 70% ± 7.1% — [arXiv 2510.27500](https://arxiv.org/abs/2510.27500) (October 2025). The two measure different things.

### Inferences
- **Hard requirement:** default iroh meets "the developers run nothing", but not "public infrastructure" in the sense of many independent operators. It is one company's free tier.
- If n0 vanished, direct connections already open would survive. New ones would lose default lookup and hole-punch coordination, since peers exchange addresses through a relay first.
- **Latency:** probably under a second or so by DNS and slower by Mainline; no figures were found.
- **Combination worth noting:** iroh for transport, with Nostr or Mainline for lookup and n0 relays as a best-effort extra.
- **Biggest risk:** shipping a product on relays whose operator says not to.

### Gaps
- No numeric public-relay limit is published. No terms-of-use document for `dns.iroh.link` was found.

## Tor onion services through arti

### Takeaway
A key derived from the invite code gives each member a stable address reachable through any NAT, with no hole punching and no address exposure. It is the strongest option for reachability and privacy, and a credible last-resort path for low-bandwidth streams.

### Cited Findings
- As of January 2026, Arti is ready for embedding in Rust projects and can access and host onion services, but lacks some C Tor features — [Arti FAQ](https://arti.torproject.org/FAQs)
- `arti-client` 0.49.0 (2026-12-01), MIT OR Apache-2.0, released monthly — [crates.io](https://crates.io/api/v1/crates/arti-client)
- In February 2024 the project advised against Arti onion services for production **[snippet; superseded in part by the FAQ]** — [Arti 1.1.13](https://blog.torproject.org/arti_1_1_13_released). No explicit later "production-ready" statement for hosting was found.
- Service descriptors last 3 hours by default, 12 hours at most **[snippet]** — [tor-netdoc source](https://docs.rs/tor-netdoc/0.42.0/src/tor_netdoc/doc/hsdesc.rs.html)
- Tor's own measurements for November-December 2026 show median onion round trips of roughly 170-330 (Netherlands), 350-450 (US) and 650-750 (Hong Kong), excluding a mid-November spike. The file does not state units; milliseconds is assumed — [Tor Metrics CSV](https://metrics.torproject.org/onionperf-latencies.csv?start=2026-11-01&end=2026-12-20&server=onion)

### Inferences
- **Latency:** the figures above cover requests, not the first connection. Client bootstrap plus the first onion circuit probably takes tens of seconds from cold and a few seconds when warm.
- **Two uses:** (1) rendezvous, where members exchange addresses over an onion link and then punch directly; (2) fallback transport when punching fails, which no other candidate except iroh's relays offers.
- **Token streaming:** a few hundred milliseconds of delay is tolerable for text responses that last minutes.
- **Observer view:** the best of all candidates. Relays do not learn who the members are, though a local network observer sees Tor use.
- **Bootstrap:** directory authorities and relays run by many volunteers, coordinated by the Tor Project.
- **Biggest risk:** Tor is blocked or flagged on some networks and by some security software, which could make an ordinary desktop app look suspicious.

### Gaps
- Arti's Windows support level and first-connection time were not confirmed from a source.
- No usage policy for embedding applications was checked.

## Public BitTorrent / WebTorrent trackers

### Takeaway
Announcing a derived infohash to a tracker returns the IP and port of others who did the same. It is simple and fast, but offers no encryption, no payload and no hole-punch coordination.

### Cited Findings
- An announce sends an infohash, peer ID and port. The reply gives an interval and a list of IP and port pairs. Clients must not re-announce before the interval passes — [BEP 15](https://www.bittorrent.org/beps/bep_0015.html)
- Most trackers honour a client-supplied IP address only in limited cases — [BEP 15](https://www.bittorrent.org/beps/bep_0015.html)
- A daily-updated public list showed 20 "best" and 90 total trackers on 2026-12-12 **[snippet]** — [trackerslist](https://github.com/ngosang/trackerslist)
- OpenTrackr describes itself as a free torrent tracker — [opentrackr.org](https://opentrackr.org/). It lists takedown notices up to June 2026 — [transparency page](https://opentrackr.org/transparency.html)
- Trystero ranks BitTorrent trackers below Nostr and MQTT for robustness — [README](https://unpkg.com/trystero@0.25.2/README.md)

### Inferences
- **Latency:** about one round trip, so typically under a second.
- **NAT:** the tracker returns the announced port, not necessarily the NAT-mapped one. It works well only with a port mapping or a NAT that preserves ports.
- **Observer view:** anyone who learns the infohash can list members' IP addresses.
- **Etiquette:** light traffic, but not the operators' stated purpose, and legal pressure makes trackers unstable.
- **Biggest risk:** association with torrent traffic (ISP or antivirus flags) for a weak result. Mainline offers more for the same association.

### Gaps
- No announce interval, peer retention time or non-torrent policy was found for any specific tracker. OpenWebTorrent's status was not found.

## Veilid and I2P (watch list)

### Takeaway
Both are embeddable from Rust and do rendezvous plus transport, but neither is stable or widely used enough to depend on now.

### Cited Findings
**Veilid**
- `veilid-core` 0.6.0 (2026-12-15), MPL-2.0, 44,220 total downloads — [crates.io](https://crates.io/api/v1/crates/veilid-core)
- 0.5.0 changed many wire encodings. 0.6.0 removed the old bootstrap method, empties routing tables once on upgrade, and requires bootstrap servers to be upgraded before clients. The default entry point is `bootstrap.veilid.net` with an operator-signed payload — [CHANGELOG](https://gitlab.com/veilid/veilid/-/raw/main/CHANGELOG.md)
- Its docs describe NAT-type detection, reverse connections and hole punching **[snippet; page now returns 404]** — [veilid.com](https://veilid.com/docs/networking/)

**I2P**
- `emissary-core` 0.4.0 (2026-04-12), MIT, 5,556 total downloads — [crates.io](https://crates.io/api/v1/crates/emissary-core)
- It is described as an embeddable router with Windows build targets **[snippet]** — [docs.rs](https://docs.rs/crate/emissary-core/0.4.0). The I2P project says it was developed independently of its team **[snippet]** — [i2p.net](https://www.i2p.net/en/blog/2025/10/16/new-i2p-routers/) (October 2025)

### Inferences
- Veilid's biggest risk is forced upgrades: a friend on an older build could lose the network. Its MPL-2.0 licence is file-level copyleft, compatible with a closed or permissive app if changes to its files are published.
- I2P offers what Tor offers here with a smaller Rust user base, so arti is preferable.

### Gaps
- Veilid's record lifetime, network size and latency were not found. I2P tunnel build time was not researched.

## How do the realistic candidates compare?

### Takeaway
No candidate alone gives independent operators, fast lookup, NAT help and mature Rust. The best-supported combination is Nostr for rendezvous and signalling beside a DHT, with hole punching in the app's own transport and Tor or volunteer relays as an optional fallback.

### Cited Findings
Sources for the facts below are in the sections above. This table repeats them; cells marked (est.) are inferences.

| | Nostr | HyperDHT | Tor (arti) | iroh defaults | Trackers |
|---|---|---|---|---|---|
| Operators | Many, independent | Public DHT; 3 default bootstrap hosts on one domain | Many volunteers | One company | Dozens |
| Stored for | Latest event kept; ephemeral about 5 min on strfry | 20 min announces, 48 h values | 3 h descriptors by default | Republished every 5 min | Not found |
| Lookup time | 1-3 s (est.) | Seconds (est.) | Tens of s cold (est.) | About 1 s (est.) | Under 1 s (est.) |
| NAT help | Signalling only | Hole punching built in | Not needed | Hole punching + relay | None |
| Hides member IPs from the infrastructure | No | No | Yes (est.) | No | No |
| Rust status | Alpha SDK, large use | Young port | Monthly releases, 0.x | Stable 1.x | Small protocol, easy to write (est.) |
| Main risk | Relay churn and policy | Young Rust port | Blocking, reputation | Single company | No privacy, off-purpose |

### Inferences
- Discovery and NAT traversal are separate problems. Only HyperDHT, iroh and Tor address the second. Using Nostr or trackers leaves the app needing its own punching plus some fallback for the share of pairs that cannot punch (about 30% in the libp2p study).
- Nostr complements a DHT well because the failure modes differ: outbound TCP/TLS on port 443 against UDP to random hosts. A phone hotspot that blocks one may allow the other.
- Suggested order to prototype: Nostr first (cheapest to test), then `peeroxide` on Windows as an experiment, then arti as fallback transport.

### Gaps
- None of these was tested. Real lookup times and hole-punch rates behind home routers and phone hotspots need a two-machine trial.
