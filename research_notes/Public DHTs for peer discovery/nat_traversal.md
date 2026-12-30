# NAT traversal by peer-to-peer ecosystem (state of December 2026)

Conventions: dates in brackets are source dates. **[OLD]** = older than 2022, possibly outdated. "EIM" = endpoint-independent mapping (cone, "easy" NAT); "EDM" = endpoint-dependent mapping (symmetric, "hard" NAT). Pages were mostly read through a summarising fetch tool; the IMC '26 paper was checked in its own extracted text. Living documents (config reference, changelogs, source on the main branch) were read 2026-12-23.

## 1. libp2p on the public IPFS network

### Takeaway
libp2p is the only ecosystem here with large independent measurements: hole punching succeeds about 70% of the time, but only once a relay reservation and address discovery have already worked, and those fail in about 29% of attempts. Public kubo nodes offer relaying by default, but at 2 minutes / 128 KiB per connection, so they can introduce peers and cannot carry inference streams. In Rust the protocols exist, but the app must find and manage relays itself.

### Cited Findings

**Who relays, and the limits**
- kubo has `Swarm.RelayService.Enabled` default `true` (circuit relay v2 for other peers) and `Swarm.RelayClient.Enabled` default `true` (automatically uses public relays when unreachable). — [kubo config reference](https://raw.githubusercontent.com/ipfs/kubo/master/docs/config.md) [living]
- Default limits, same source:

| Setting | Default |
|---|---|
| ConnectionDurationLimit | 2 min, then the relayed connection is reset |
| ConnectionDataLimit | 131072 bytes (128 KiB), in each direction, then reset |
| ReservationTTL | 1 h (new or refreshed) |
| MaxReservations | 128 per relay |
| MaxCircuits | 16 open relayed connections per peer |
| MaxReservationsPerIP / PerASN | 8 / 32 |

  — [kubo config reference](https://raw.githubusercontent.com/ipfs/kubo/master/docs/config.md)
- Hole punching is on by default in kubo and requires RelayClient; UPnP port mapping is also on by default. AutoNAT service runs V1+V2; `legacy-v1` is deprecated. — [kubo config reference](https://raw.githubusercontent.com/ipfs/kubo/master/docs/config.md)
- The measurement paper describes DCUtR relays as "limited to signaling", unlike TURN's high-bandwidth fallback: the system trades guaranteed connectivity for less infrastructure. — [IMC '26 paper](https://arxiv.org/pdf/2604.12484) [Apr/Oct 2026]

**Finding relays**
- go-libp2p's AutoRelay design: use connected peers that support the relay HOP protocol, then query the network (DHT) for more. — [js-libp2p #699](https://github.com/libp2p/js-libp2p/issues/699) **[OLD]**
- Early DHT-provider-based relay discovery overloaded the network ("95% of DHT find provider requests are trying to find relays") and many discovered relays were dead. — [go-libp2p #694](https://github.com/libp2p/go-libp2p/issues/694) **[OLD]**
- Peers by default request reservations with two relays. — [IMC '26 paper](https://arxiv.org/pdf/2604.12484)
- About 36% of NATed peers advertising DCUtR never obtain a relay reservation, so no punch can be attempted; the authors say this is concentrated in specific operator fleets. — [ProbeLab](https://probelab.io/blog/can-libp2p-punch-through-nats/) [3 Aug 2026]

**Measured success: Trautwein et al.** (data 1 Dec 2022 – 1 Jan 2023; preprint Nov 2025, IMC Oct 2026)
- 6.25 M reported hole punches; about 4.43 M (70.9%) usable; 859 client networks and 86,769 remote networks. — [IMC '26 paper](https://arxiv.org/pdf/2604.12484)
- Hole-punch stage success 70% ± 7.1%, counting only runs with no existing port mapping. This is *conditional*: relay reservation and address discovery "themselves fail for approximately 29% of attempts", so end-to-end success is lower. — [IMC '26 paper](https://arxiv.org/pdf/2604.12484)
- 97.6% of successes came on the first attempt. TCP and QUIC each succeed near 70%; about 80% of unrestricted connections end up on QUIC because it establishes faster. Success does not depend on relay location. — [IMC '26 paper](https://arxiv.org/pdf/2604.12484)
- Coordination costs about two round trips and under 500 bytes per direction over the relay. — [IMC '26 paper](https://arxiv.org/pdf/2604.12484)
- An active UPnP/PMP mapping clearly raises "connection reversal" (direct without punching); the authors advise helping users enable it. — [IMC '26 paper](https://arxiv.org/pdf/2604.12484)
- The data cannot classify remote NAT types or separate CGNAT from single NAT. Volunteers were probably on better networks than average, which may inflate the result. — [IMC '26 paper](https://arxiv.org/pdf/2604.12484), [preprint](https://arxiv.org/html/2510.27500v1)

**Measured success by NAT type: ProbeLab honeypot** [3 Aug 2026], peers holding a relay reservation:

| Class | Probed | Success |
|---|---|---|
| Port-restricted cone | 3,669 | 82.9% |
| Symmetric | 536 | 39.7% (see caveat) |
| Port-dependent filtering, mapping unresolved | 3,042 | 37.0% |
| Unresolved, no signal | 1,048 | 49.5% |
| Full cone | 23 | 52% |

- — [ProbeLab](https://probelab.io/blog/can-libp2p-punch-through-nats/)
- Caveat: the authors call the symmetric figure surprising and suggest misclassification or a network change between classification and probing. — [ProbeLab](https://probelab.io/blog/can-libp2p-punch-through-nats/)
- In a testbed, go-libp2p and rust-libp2p interoperated at 100% across every *punchable* NAT. — [ProbeLab](https://probelab.io/blog/can-libp2p-punch-through-nats/)

**State of rust-libp2p**

| Piece | State | Source |
|---|---|---|
| Circuit relay v2, client and server | Implemented; 0.22–0.23 fix panics, stale reservations and limit off-by-one | [relay changelog](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/relay/CHANGELOG.md) |
| DCUtR | Implemented; no functional entry since 0.11, latest section 0.16.0 | [dcutr changelog](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/dcutr/CHANGELOG.md) |
| QUIC hole punching | Done, Q3 2023 | [roadmap](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/ROADMAP.md) (stale page) |
| AutoNAT v2 | Client and server since libp2p-autonat 0.13; multi-address bug fixed in 0.16 | [autonat changelog](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/autonat/CHANGELOG.md) |
| UPnP | Implemented over igd-next, retries with backoff since 0.6; NAT-PMP/PCP not mentioned | [upnp changelog](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/upnp/CHANGELOG.md) |
| AutoRelay | No entry in the relay changelog; a downstream project wrote its own and refers to an upstream PR not yet merged when it was written | [connexa PR #16](https://github.com/dariusc93/connexa/pull/16) |

- AutoNAT v2 servers dial back from a newly allocated port, which avoids mistaking an accidental hole punch for real reachability; v2 also tests individual addresses. — [autonat changelog](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/autonat/CHANGELOG.md)
- The official Rust tutorial (0.56.0) requires you to run your own public relay on a VM and pass its address by hand. — [hole punching tutorial](https://docs.rs/libp2p/0.56.0/libp2p/tutorials/hole_punching/index.html)
- Security: libp2p-quic before 0.13.1 lets a remote peer crash a listener (CVE-2026-61544, CVSS 8.2). — [OSV](https://osv.dev/vulnerability/CVE-2026-61544) [15 Sep 2026]
- docs.rs lists libp2p 0.57.1 (2026-10-15); the main-branch changelog is at 0.58.0. — [docs.rs](https://docs.rs/libp2p/latest/libp2p/tutorials/hole_punching/index.html), [changelog](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/libp2p/CHANGELOG.md)

### Inferences
- End-to-end success from cold start is very roughly 0.71 × 0.70 ≈ 50% for random IPFS peers. This is my arithmetic; the paper gives no such figure, and some of the 29% excluded data was ambiguous rather than failed.
- Summing the ProbeLab table gives 4,940 / 8,354 ≈ 59% raw success, below the 70% it says it matches; the gap presumably comes from weighting.
- 128 KiB in 2 minutes fits signalling and perhaps a tiny request. A several-minute LLM stream would be cut by the time limit whatever its bandwidth.
- **App must build (Rust):** relay discovery (walk the Amino DHT, keep peers advertising relay HOP), reservation with 2–3 relays, renewal and replacement, publishing relayed addresses to friends, moving streams off the relay before 2 minutes, UDP keepalive and reconnect.
- The rate limits are enforced by the relay itself, so brief signalling use stays within what operators chose to offer by default. That is an argument for tolerance, not a stated policy.

### Gaps
- No policy found, for or against, on non-IPFS apps using public IPFS relays. The libp2p docs relay page could not be fetched (certificate error).
- No measured absolute time to establish (seconds) found for DCUtR.
- Neither study reports mobile or IPv6 results.
- Upstream merge status of a rust-libp2p AutoRelay was not confirmed.

## 2. iroh

### Takeaway
iroh has the most complete off-the-shelf Rust stack and claims about 9 in 10 connections go direct, but that is a vendor figure with no published method. It depends by design on relays for introduction as well as fallback, and the free relays are run by one company for development and hobby use only.

### Cited Findings
- Peers first connect through a relay, exchange public addresses over it, then punch simultaneously; the relay carries traffic if that fails. — [iroh docs](https://docs.iroh.computer/llms-full.txt) [living]
- "roughly 9 out of 10 connections go direct". — [iroh FAQ](https://docs.iroh.computer/about/faq) [living]
- Public relays are free with no setup or authentication, rate-limited, without SLA or uptime guarantee, and "suitable for development and hobby use only". Only the latest stable release is officially supported, and support for older versions can be removed at any time. — [public relays](https://docs.iroh.computer/iroh-services/relays/public) [living]
- The limiter is per connection, and clients from 1.0.4 receive a one-time `RateLimited` notice. No bytes-per-second figure is published there. — [rate limiting](https://docs.iroh.computer/relays/rate-limiting) (from search extract)
- `RelayMode::Disabled` exists but "is usually the wrong choice": about one connection in ten would fail for lack of fallback, the relay can no longer introduce peers behind firewalls, and "network changes turn into outages". — [iroh FAQ](https://docs.iroh.computer/about/faq)
- When an address includes direct addresses, iroh tries them with or without a relay. — [iroh FAQ](https://docs.iroh.computer/about/faq) (from search extract)
- iroh 0.98.0 lets an app tell the endpoint its own public address (#4098). — [iroh 0.98.0](https://www.iroh.computer/blog/iroh-0-98-0-getting-back-to-traversing-nats) [2026]
- Mainline DHT address lookup (BEP 44) is optional and off by default; the default lookup is `dns.iroh.link`, run by the same company. — [iroh docs](https://docs.iroh.computer/llms-full.txt)
- UPnP, NAT-PMP and PCP port mapping are on by default. — [iroh docs](https://docs.iroh.computer/llms-full.txt)
- Relays are stateless with failover between instances, open source and self-hostable. Before a direct path exists a relay can see endpoint IDs, IP addresses and byte counts, not content. — [iroh FAQ](https://docs.iroh.computer/about/faq)

### Inferences
- If all public relays are down, peers with a public address, a port mapping, or the same LAN should still connect; two NATed peers lose their introducer. No documented relay-free NAT-to-NAT path was found.
- A relay-free variant looks possible: publish the external address in Mainline, have both sides dial each other's direct address together. It is unproven, and would need a prototype.
- The FAQ's "one in ten" loss without relays seems to count only the missing fallback. Loss of the introducer would hit more pairs.
- **App must build:** little if public relays are accepted; explicit DHT lookup, plus relay-free signalling if they are not. "Hobby use only" is a real constraint for a distributed app.

### Gaps
- No independent measurement of iroh's direct rate, and no breakdown by NAT type.
- Numeric rate limit of the public relays not found.

## 3. HyperDHT / Hyperswarm

### Takeaway
HyperDHT fits "no servers" best: ordinary DHT nodes introduce the peers, and it handles one symmetric side with a birthday attack. It gives up when both sides are symmetric, publishes no success rate, and is JavaScript.

### Cited Findings
- `connect()` does UDP hole punching; a server can announce up to 3 DHT nodes that relay messages (signalling) to it. — [HyperDHT README](https://raw.githubusercontent.com/holepunchto/hyperdht/main/README.md) [living]
- Behaviour by NAT pair, from source — [holepuncher.js](https://raw.githubusercontent.com/holepunchto/hyperdht/main/lib/holepuncher.js) [living]:

| Pair | What it does |
|---|---|
| Consistent + consistent | Up to 10 rounds, 1 s apart, to every known address |
| Random (symmetric) + consistent | Random side opens 256 sockets, first packets with TTL 5; consistent side sends up to 1,750 probes to random ports, 20 ms apart (about 35 s) |
| Random + random | No probes; may reopen its socket up to 3 times hoping for a consistent mapping |

- Double-random fails with an explicit `HOLEPUNCH_DOUBLE_RANDOMIZED_NATS` error. — [connect.js](https://raw.githubusercontent.com/holepunchto/hyperdht/main/lib/connect.js) [living]
- Random punches are throttled; the README gives a default `randomPunchInterval` of 20 s. — [README](https://raw.githubusercontent.com/holepunchto/hyperdht/main/README.md)
- Data relaying is opt-in: with `relayThrough` set, the relayed connection runs alongside punching and is replaced if a direct path appears. — [connect.js](https://raw.githubusercontent.com/holepunchto/hyperdht/main/lib/connect.js)
- The relay is a separate TURN-like package that some host must run. — [blind-relay](https://npmjs.com/package/blind-relay)

### Inferences
- Ordinary HyperDHT nodes relay signalling only; no free public data relay was found.
- The 256-socket / 1,750-probe settings should give a probability above 99% in theory (see section 5), if the NAT assigns ports randomly on one public IP and tolerates the burst.
- **App must build:** a Rust implementation or a JavaScript sidecar. Regardless of ecosystem, its algorithm is the best reference design found for a relay-free app.

### Gaps
- No published or independent success rate found, on fixed or mobile lines.
- Rust ports were not assessed here.

## 4. BitTorrent Mainline: do it yourself

### Takeaway
Mainline tells you your external address and stores it for friends, but does not introduce peers. Hole punching is feasible in principle because the external port observed by DHT nodes is the one friends need, provided the NAT is EIM and the DHT and QUIC share one UDP socket. All punching logic is the app's.

### Cited Findings
- BEP 42 responses carry an `ip` field with "a compact binary representation of the requestor's IP **and port**". Nodes can't be trusted singly, so the BEP suggests voting across several. — [BEP 42](https://www.bittorrent.org/beps/bep_0042.html) **[OLD]**
- BEP 55 defines hole punching: a peer already connected to both sides sends each the other's endpoint and both open uTP. It is an extension of the torrent peer protocol, not of the DHT. — [BEP 55](https://www.bittorrent.org/beps/bep_0055.html) [2019] **[OLD]**
- `mainline` 8.0.1 (Rust): BEP 44 mutable items, automatic switch to server mode after 15 minutes with a public address. — [docs.rs](https://docs.rs/mainline/latest/mainline/)
- It exposes `port` and `bind_address`; no option to pass in an existing socket was found. `announce_peer` without a port uses `implied_port`, so nodes record the source port they saw. — [mainline source](https://docs.rs/mainline/8.0.1/src/mainline/dht.rs.html)
- `n0-mainline` 0.8.1 (2026-12-01): async fork used by iroh, BEP 5/42/43/44, UDP through `noq-udp`; usable without iroh. No socket sharing is documented. — [docs.rs](https://docs.rs/crate/n0-mainline/latest)
- `irontide-dht` 1.x: BEP 5/42/44/51 with an "external IP voter". — [docs.rs](https://docs.rs/irontide-dht) (from search extract)
- QUIC connection migration restores a broken punched path 2 RTTs faster than re-punching over QUIC. — [arXiv 2408.01791](https://arxiv.org/pdf/2408.01791) [2024]

### Inferences
- **Do-it-yourself recipe:**
  1. One UDP socket; separate DHT packets (bencoded, start with `d`) from QUIC.
  2. Compare the `ip` port reported by several nodes. Same port everywhere = EIM; different = symmetric.
  3. Publish an encrypted, signed record (external IPv4:port, IPv6, UPnP mapping, NAT class, timestamp) for friends.
  4. Both sides poll each other's record and send small packets every second or so to all candidates. Repeated sending removes the need for precise synchronisation when both are EIM.
  5. Start QUIC on the first path that answers; keepalive about every 15–20 s.
- Signalling is slow because a DHT lookup takes the place of a live channel. Small groups that stay online can hold paths open between friends, and use a friend already connected to both sides as introducer (the BEP 55 idea). The same friend could relay data as a later feature, with no developer server.
- Expected outcome by pair (reasoning, not measurement):

| Pair | Simple punch | With birthday probing |
|---|---|---|
| EIM + EIM | Usually works | Not needed |
| Symmetric + EIM, port-restricted filtering | Fails | Usually works within about 35 s |
| Symmetric + EIM, address-only filtering | Works | Not needed |
| Symmetric + symmetric | Fails | Fails in practice |

- **App must build:** everything above except the DHT client, and probably a patched DHT crate for socket sharing and for reading the `ip` field.

### Gaps
- No measured success rate exists for this approach.
- Whether any of these crates exposes the external port publicly was not confirmed (`Info` docs could not be read).
- No ready-made Rust crate for relay-free, DHT-signalled punching was found.

## 5. NAT facts needed to judge all of the above

### Takeaway
Home NATs are mostly punchable; mobile CGNAT is the weak point, but the only solid mapping measurement is from 2016. A home-to-hotspot pair normally has at most one hard side, which birthday probing can handle.

### Cited Findings

**NAT types and CGNAT**
- Over 90% of cellular networks (ASes) used carrier-grade NAT. — [Richter et al.](https://ar5iv.labs.arxiv.org/html/1605.05606) [2016] **[OLD]**
- About 40% of cellular CGNAT networks were symmetric even at their most permissive, and about 20% full cone. Fixed-line CGNAT: about 11% symmetric. Home routers: under 2%. — [Richter et al.](https://ar5iv.labs.arxiv.org/html/1605.05606) **[OLD]**
- Port allocation in cellular CGNAT: 44.7% random, 27.9% port-preserving, 26.0% sequential. — [Richter et al.](https://ar5iv.labs.arxiv.org/html/1605.05606) **[OLD]**
- Idle UDP mappings: 74% of detected NATs expire within 1 minute; median 65 s cellular CGNAT, 35 s fixed CGNAT. — [Richter et al.](https://ar5iv.labs.arxiv.org/html/1605.05606) **[OLD]**. A common firewall UDP timeout is 30 s. — [Tailscale](https://tailscale.com/blog/how-nat-traversal-works) [2020] **[OLD]**
- About 91% of IPFS DHT peers are behind NAT; 3.9% of classified peers symmetric, with 42.5% having unresolved mapping. — [ProbeLab](https://probelab.io/blog/can-libp2p-punch-through-nats/) [Aug 2026]
- Tailscale describes CGNAT as typically symmetric with short timeouts: two phones on different carriers "often" fall back to a relay, while a laptop on home Wi-Fi usually connects directly. — [Tailscale](https://tailscale.com/blog/nat-traversal-improvements-pt-1) [15 Oct 2025]

**Overall success rates**
- Tailscale: internal metrics "well north of 90% in typical conditions" (vendor figure, not independent). — [Tailscale](https://tailscale.com/blog/nat-traversal-improvements-pt-1) [2025]
- A 2011 study: about 64% of peers were behind a NAT/firewall that should allow punching, and over 80% of attempts between those succeeded; about 11% were EDM. — quoted in [IMC '26 paper](https://arxiv.org/pdf/2604.12484) **[OLD]**

**UPnP**
- 93.67% of 104 tested home NATs supported UDP punching, only 38.46% had working UPnP. — [Müller et al.](https://www.net.in.tum.de/fileadmin/bibtex/publications/papers/mueller_KB-NAT2008.pdf) [2008] **[OLD]**
- Many home routers support UPnP, but some ISP-supplied ones ship with it off. — [Tailscale](https://tailscale.com/blog/nat-traversal-improvements-pt-1) [2025]

**IPv6**
- Google measured 50.10% native IPv6 on 28 March 2026; APNIC Labs about 42%, Cloudflare 40.1% of requests. — [APNIC](https://blog.apnic.net/2026/04/28/google-hits-50-ipv6), [Internet Society](https://pulse.internetsociety.org/blog/18-years-later-ipv6-reaches-majority) [2026] (from search extracts; which page gives which figure was not checked)
- Very uneven: France near 73%, India 72%, Italy 17%, Spain 10% (press figures, 2026). — [WebProNews](https://www.webpronews.com/googles-ipv6-milestone-exposes-a-split-internet/) (secondary source, from search extract)
- IPv6 removes address translation but stateful firewalls remain. — [Tailscale](https://tailscale.com/blog/how-nat-traversal-works) **[OLD]**. RFC 6092 recommends stateful filtering on home gateways. — [IETF draft text](https://datatracker.ietf.org/doc/html/draft-ietf-v6ops-cpe-simple-security) **[OLD]**
- In practice "millions of home gateways lack a stateful firewall": 34% of 2.5 M residential /48s returned a response from an internal device. Mobile networks were excluded. — [arXiv 2509.04792](https://arxiv.org/html/2509.04792v1) [2025]

**Birthday-paradox probing**
- One hard side, 256 ports open there: 174 probes give 50%, 256 give 64%, 1,024 give 98%, 2,048 give 99.9%. At 100 packets/s that is under 2 s for half of cases and about 20 s for near certainty. — [Tailscale](https://tailscale.com/blog/how-nat-traversal-works) **[OLD]** (mathematics, not field data)
- Both hard: 0.01% after 20 s; 99.9% needs about 28 minutes and about 170,000 probes per side. A small router may hold only 64,000 sessions. — [Tailscale](https://tailscale.com/blog/how-nat-traversal-works)
- Risks: NAT session limits, and probing that looks like a port scan and may get the IP blocked. — [IMC '26 paper](https://arxiv.org/pdf/2604.12484)
- It is deployed in HyperDHT (section 3); in libp2p it is only proposed as future work. — [holepuncher.js](https://raw.githubusercontent.com/holepunchto/hyperdht/main/lib/holepuncher.js), [IMC '26 paper](https://arxiv.org/pdf/2604.12484)

### Inferences
- Judgement, not measurement:

| Pair | Simple punching | Adding birthday probing, IPv6 and UPnP |
|---|---|---|
| Home to home | About 80–90% | Slightly higher |
| Home to phone hotspot | About 50–70%, depends mostly on the carrier | Likely clearly higher |
| Hotspot to hotspot (different carriers) | Low to moderate | Limited gain without IPv6 |

  Basis: 82.9% for port-restricted cone, 93.67% of old home NATs, 40% symmetric cellular networks. The 40% counts networks, not subscribers.
- A single home-to-hotspot test proves little: the result is set by that carrier. Test several, and log the NAT class at each end.
- If both ends have IPv6, simultaneous sending should open both stateful firewalls without port guessing. Always offer IPv6 candidates. IPv6 through a hotspot depends on carrier and phone.
- A mapping can die in about 30 s, so silence while a model processes a prompt can kill the path. Keepalives of 15–20 s are needed during requests.

### Gaps
- No 2022–2026 measurement of NAT mapping type on mobile carriers found, nor any for hotspot tethering.
- No recent UPnP availability figure found.
- No field success rate for birthday probing found. CGNATs that spread one user over several public IPs would break it; prevalence unknown.
- Claims such as "85% of mobile carriers are symmetric" circulate in blogs without data and were not used.

## 6. Public, free, no-account relays

### Takeaway
None was found that an app can ethically rely on for minutes-long streams. Reporting "unreachable" in version 1 is the honest choice; relaying through a friend in the same group is the best later fallback.

### Cited Findings

| Service | Account | Limits | Suitable for fallback? |
|---|---|---|---|
| Public IPFS relays | No | 2 min / 128 KiB each way ([kubo](https://raw.githubusercontent.com/ipfs/kubo/master/docs/config.md)) | No, signalling only |
| iroh public relays | No | Rate-limited, no SLA, "development and hobby use only", abusers may be blocked ([iroh](https://docs.iroh.computer/iroh-services/relays/public)) | Technically the closest; terms advise against it |
| Open Relay (Metered) | Yes, free, with API key | 20 GB per month ([Metered](https://www.metered.ca/tools/openrelay/)) | No: one shared key and quota for all users |
| Cloudflare TURN | Commercial service, listed for comparison | Drops packets past its limits ([Cloudflare](https://developers.cloudflare.com/realtime/turn/), from search extract) | No |

- Metered also publishes a static shared secret, presented for services such as Nextcloud Talk. — [Metered](https://www.metered.ca/tools/openrelay/)

### Inferences
- An API key shipped inside a desktop binary can be extracted, and one abuser could exhaust the quota for everyone. The published static secret is not evidence of permission for arbitrary apps.
- Bandwidth is not the obstacle (a few KB/s for minutes is about 1 MB); duration limits, terms and dependence on one operator are.

### Gaps
- One guide mentions `freeturn.net` as account-free; its operator and terms were not verified.
- No formal terms found for public STUN servers. Mainline, HyperDHT and libp2p Identify can all report the external address, so STUN is avoidable.
- Tor, I2P and similar overlays were outside this research.

## 7. Side-by-side summary

### Takeaway
No ecosystem gives a Rust app everything with no third-party relay. libp2p has the best evidence and the most relay plumbing to write; iroh the least work and the greatest dependence on one company; HyperDHT the best relay-free design but in JavaScript; Mainline the most to build.

### Cited Findings
(Sources are in the sections above.)

| | libp2p / IPFS | iroh | HyperDHT | Mainline |
|---|---|---|---|---|
| Introducer | Any public relay node | Company-run relays by default | DHT nodes | None |
| Data fallback | 2 min / 128 KiB | Yes, hobby use only | Opt-in, you host it | None |
| Success rate | 70% ± 7.1%, conditional, independent | About 90%, vendor claim | None published | None |
| One symmetric side | No technique; 39.7% measured, doubtful | Not established | Birthday probing | Build it |
| Both symmetric | Fails | Relay | Fails with explicit error | Fails |
| Port mapping in Rust | UPnP | UPnP, NAT-PMP, PCP | JavaScript stack; not documented in README | Build it |
| App must build | Relay discovery and upkeep, keepalive | DHT lookup setting; relay-free signalling if required | Rust port or sidecar | Punching, signalling, socket sharing, keepalive |

### Inferences
- For the acceptance test (home + hotspot), one hard side is the case that matters. Only HyperDHT was confirmed to handle it without relaying data.
- Its probing can be added on top of any of the other stacks if the app controls the UDP socket.
- Suggested order for any choice: IPv6 direct, UPnP/PCP mapping, simple simultaneous punch, birthday probing if exactly one side is symmetric, then a clear "unreachable" message stating the NAT class of each side.

### Gaps
- Whether iroh does anything special for a symmetric side was not established.
- The home-to-hotspot rate must be measured by the project; nobody appears to have published it.
