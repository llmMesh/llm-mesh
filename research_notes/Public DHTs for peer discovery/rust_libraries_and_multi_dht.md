# Rust libraries for public-DHT peer discovery, and combining two discovery networks

State as of 2026-12-23. Release dates come from the crates.io API, read that day. Nothing was built, installed or run.

**How the dependency counts were made.** "Resolved crates" is a count computed by the researcher from the crates.io index: newest semver-compatible version of each dependency, stated features, normal and build dependencies, duplicate versions counted separately, filtered per target (`x86_64-pc-windows-msvc` / `x86_64-unknown-linux-gnu`). It approximates `cargo tree`; expect an error of a few crates. No binary was built, so there are **no measured binary sizes or build times** anywhere in these notes.

| Library | Latest release | Resolved crates, Windows / Linux | C code compiled on Windows | Licence |
|---|---|---|---|---|
| libp2p (kad, tcp, noise, yamux, dcutr, identify, relay, dns, tokio, macros) | 0.57.1, 2026-10-15 | 194 / 186 | ring | MIT |
| libp2p, same + quic, autonat, upnp | same | 262 / 253 | ring + aws-lc-sys | MIT |
| mainline (default) | 8.0.1, 2026-09-30 | 48 / 49 | none | MIT |
| pkarr, `dht` feature only | 9.0.0, 2026-11-09 | 64 / 65 | none | MIT |
| pkarr, default (DHT + HTTP relays) | same | 143 / 143 | aws-lc-sys | MIT |
| iroh (default) | 1.7.0, 2026-12-10 | 256 / 244 | ring | MIT or Apache-2.0 |
| iroh + iroh-mainline-address-lookup | 1.7.0 + 0.6.1 (2026-10-20) | 262 / 250 | ring | MIT or Apache-2.0 |
| librqbit-dht | 9.1.0, 2026-10-29 | 118 / 117 | none seen | Apache-2.0 |
| peeroxide-dht (HyperDHT) | 1.8.3, 2026-11-23 | 63 / 63 | none | MIT or Apache-2.0 |
| hyperdht (cowlicks) | 0.3.0, 2026-12-15 | 174 / 173 | libsodium | MIT |
| nostr-sdk | 0.45.7, 2026-11-28 | 137 / 135 | ring, secp256k1 | MIT |
| arti-client + onion services | 0.49.0, 2026-12-01 | 417 / 408 | sqlite, lzma, zstd (openssl on Linux by default) | MIT or Apache-2.0 |
| veilid-core | 0.6.0, 2026-12-15 | 293 / 300 | aws-lc-sys, sqlite | MPL-2.0 |

Version and date source for every row: `https://crates.io/api/v1/crates/<name>`, for example [libp2p](https://crates.io/api/v1/crates/libp2p), [mainline](https://crates.io/api/v1/crates/mainline), [iroh](https://crates.io/api/v1/crates/iroh). Dependency source: [crates.io index](https://index.crates.io/).

## rust-libp2p: release state, maintainers, kad API, IPFS interoperability, Windows

### Takeaway
Alive but thinly staffed: two listed maintainers, a 14.5-month gap between 0.56 and 0.57, then two releases in autumn 2026. The kad API fits the need and targets the IPFS DHT directly, but a batch of kad correctness bugs was opened on 2026-12-16, and the organisation that ran the IPFS bootstrap nodes stopped on 2026-09-30.

### Cited Findings

**Releases**
- 0.55.0 on 2025-01-15, 0.56.0 on 2025-06-27, 0.57.0 on 2026-09-11, 0.57.1 on 2026-10-15; rust-version 1.88 for 0.57. Version 0.55 is therefore two breaking releases behind — [crates.io](https://crates.io/api/v1/crates/libp2p)
- Companion crates: libp2p-kad 0.49.0, libp2p-quic 0.14.0, libp2p-dcutr 0.15.0, libp2p-relay 0.22.0, libp2p-autonat 0.16.0 and libp2p-upnp 0.7.0, all 2026-09-11 — [kad](https://crates.io/api/v1/crates/libp2p-kad), [quic](https://crates.io/api/v1/crates/libp2p-quic), [dcutr](https://crates.io/api/v1/crates/libp2p-dcutr), [autonat](https://crates.io/api/v1/crates/libp2p-autonat), [upnp](https://crates.io/api/v1/crates/libp2p-upnp)
- 0.56 removed async-std; tokio is the only native runtime. An unreleased 0.58.0 section raises MSRV to 1.89 — [CHANGELOG](https://github.com/libp2p/rust-libp2p/blob/master/libp2p/CHANGELOG.md)
- Security fix: libp2p-quic 0.13.1 (2026-06-22) stopped a panic on certificate validation failure, GHSA-5hq8-qhww-jm7q — [quic CHANGELOG](https://github.com/libp2p/rust-libp2p/blob/master/transports/quic/CHANGELOG.md)

**Maintainers, activity, funding**
- The README lists two maintainers, Elena Frank (elenaf9) and João Oliveira (jxs) — [README](https://github.com/libp2p/rust-libp2p#maintainers)
- 186 open issues; 375 pull requests merged since 2026-01-01; last push 2026-12-21 — [GitHub search API](https://api.github.com/search/issues?q=repo:libp2p/rust-libp2p+is:issue+is:open)
- Of the last 100 commits (2026-10-22 to 2026-12-21), 67 are by dependabot and 13 by jxs — [commits](https://github.com/libp2p/rust-libp2p/commits/master)
- The libp2p 2025 annual report names Protocol Labs, Optimism, Filecoin, Ethereum Foundation and Celestia as financial supporters, and lists in-kind maintainer donors including Ethereum Foundation, Parity, SigmaPrime, Status, Nethermind and ChainSafe. It says the July–December 2025 Go/JS maintenance grant was terminated after two months. It sets no rust-libp2p-specific 2026 goals — [annual report](https://libp2p.io/reports/annual-reports/2025/)
- Same report: Polkadot switched its default networking to `litep2p`, a separate Rust implementation, in its 2503 release — [annual report](https://libp2p.io/reports/annual-reports/2025/)

**The IPFS side: Shipyard's exit**
- Shipyard announced on 2026-08-24 that it would wind down IPFS engineering and infrastructure on 2026-09-30 after Protocol Labs declined to renew funding. It maintained Kubo, Helia, Boxo and Rainbow, and operated gateways and bootstrap nodes — [Runtime Wire](https://runtimewire.com/article/ipfs-maintainer-shipyard-winds-down-protocol-labs-funding)
- On 2026-10-14 the IPFS Project said it will keep operating the bootstrappers, with the IPNI/Compass team providing infrastructure for delegated routing and resilient bootstrapping. No duration is stated and Kubo maintenance is not mentioned — [IPFS blog](https://blog.ipfs.tech/2026-10-new-stewards-public-network-services/)
- Kubo still ships: v0.43.1 (2026-09-15, published by lidel), v0.43.2 (2026-11-24, published by dennis-tra) — [Kubo releases](https://github.com/ipfs/kubo/releases)
- Forum users reported `dist.ipfs.tech` down and the `libp2p.direct` AutoTLS broker unhealthy in October 2026 (user reports) — [discuss.ipfs.tech](https://discuss.ipfs.tech/t/what-happens-to-ipfs-maintenance-and-public-infrastructure-after-september-30/20324)
- On 2026-12-23 `_dnsaddr.bootstrap.libp2p.io` still returned four bootstrap entries (am6, ny5, sg1, sv15). Only DNS was checked, not whether the nodes answer — [DNS query](https://cloudflare-dns.com/dns-query?name=_dnsaddr.bootstrap.libp2p.io&type=TXT)

**kad API** (source on master, [behaviour.rs](https://github.com/libp2p/rust-libp2p/blob/master/protocols/kad/src/behaviour.rs))
- `start_providing(key: record::Key) -> Result<QueryId, store::Error>`, `stop_providing(&key)`, `get_providers(key) -> QueryId`, `bootstrap() -> Result<QueryId, NoKnownPeers>`, `add_address(&PeerId, Multiaddr)`. Results arrive as `Event::OutboundQueryProgressed`.
- Client mode is the default. The node switches to server mode once it has a confirmed external address, unless `set_mode(Some(Mode::Client))` pins it.
- Provider records are republished periodically (`set_provider_publication_interval`), with a configurable TTL.
- `kad::Config::new(StreamProtocol)` requires a protocol name since 0.46; record defaults moved to 22 h republish and 48 h expiry — [kad CHANGELOG](https://github.com/libp2p/rust-libp2p/blob/master/protocols/kad/CHANGELOG.md)
- The official example joins the public network with protocol `/ipfs/kad/1.0.0`, four peer IDs and `/dnsaddr/bootstrap.libp2p.io`, over TCP + Noise + Yamux with DNS enabled. Those four IDs match the DNS answer above — [ipfs-kad example](https://github.com/libp2p/rust-libp2p/blob/master/examples/ipfs-kad/src/main.rs)

**Open kad bugs that matter here** (first three filed 2026-12-16 by a formal-verification project)
- `start_providing` can return `Ok` without storing the node's own record when its local list for that key is full (20 by default); the record is then never republished — [#6881](https://github.com/libp2p/rust-libp2p/issues/6881)
- `ADD_PROVIDER` can still be sent after `stop_providing` — [#6884](https://github.com/libp2p/rust-libp2p/issues/6884)
- A client-mode peer that a server node dialled can enter that node's routing table — [#6883](https://github.com/libp2p/rust-libp2p/issues/6883)
- `get_providers()` sometimes finishes with no closest peers; open since 2024 — [#5418](https://github.com/libp2p/rust-libp2p/issues/5418)

**NAT traversal and Windows**
- A study of over 4.4 million DCUtR attempts from 85,000+ networks found a 70% ± 7.1% hole-punch success rate, conditional on relay reservation and address discovery already succeeding, with no significant TCP/QUIC difference — [arXiv 2510.27500](https://arxiv.org/abs/2510.27500)
- CI includes `x86_64-pc-windows-msvc` on windows-latest; from the workflow lines read, Windows is an entry in a target matrix while other jobs run on Ubuntu — [ci.yml](https://github.com/libp2p/rust-libp2p/blob/master/.github/workflows/ci.yml)
- Only two issues have "windows" in the title, both closed (2018 and 2020) — [576](https://github.com/libp2p/rust-libp2p/issues/576), [1447](https://github.com/libp2p/rust-libp2p/issues/1447)

**Build requirements**
- libp2p-tls 0.7.0 (needed by QUIC) enables rustls's `aws-lc-rs` feature, so QUIC now compiles aws-lc-sys — [dependencies](https://crates.io/api/v1/crates/libp2p-tls/0.7.0/dependencies)
- aws-lc-rs on Windows x86_64 needs a C compiler and either NASM or its prebuilt objects (`prebuilt-nasm` feature or `AWS_LC_SYS_PREBUILT_NASM=1`); CMake only for FIPS — [aws-lc-rs docs](https://aws.github.io/aws-lc-rs/requirements/windows.html)
- ring requires a C toolchain. On Windows x86-64 that is the Visual Studio C++ build tools, with no assembler needed for the crates.io package — [ring BUILDING.md](https://github.com/briansmith/ring/blob/main/BUILDING.md)

### Inferences
- If libp2p is kept, move from 0.55 to 0.57.1. TCP + Noise + Yamux avoids aws-lc; adding QUIC, AutoNAT and UPnP costs about 68 more crates and a second C crypto library.
- No libp2p configuration tested here is free of C code, because ring is always present. With the MSVC C++ tools installed this works without OpenSSL, NASM or Perl.
- Few Windows issues may mean few problems or few Windows desktop users; it is not proof of quality.
- The main risk in choosing the IPFS DHT is stewardship of the network after Shipyard, more than the Rust code. Bootstrap addresses should be configurable and good peers cached.

### Gaps
- No source states who currently pays the two rust-libp2p maintainers.
- No published test of rust-libp2p provider records against a current Kubo was found. The shared protocol name and example indicate compatibility; a two-way test is needed.
- AutoNAT v2 and UPnP reliability on Windows: no evidence found either way.
- Binary size and build time: not measured.

## mainline, pkarr and other BitTorrent DHT crates

### Takeaway
`mainline` 8.0.1 is the lightest option (48 crates, no C code) and its `announce_peer` / `get_peers` match the need almost exactly. Its limits are IPv4 only, a small maintainer community and weaker reachability from some networks.

### Cited Findings

**mainline**
- Seven releases in 2026, including breaking 7.0.0 (2026-06-09) and 8.0.0 (2026-08-04) — [crates.io](https://crates.io/api/v1/crates/mainline)
- 107 stars, 11 open issues and PRs, last push 2026-09-30 — [repository](https://github.com/pubky/mainline)
- Async API: `announce_peer(info_hash: Id, port: Option<u16>) -> Result<Id, PutQueryError>` (`None` uses the source port of the request); `get_peers(info_hash) -> GetStream<Vec<SocketAddrV4>>`, a stream; `put_mutable(MutableItem, cas) -> Result<PutOutcome, _>`; `get_mutable`, `get_mutable_most_recent`, `put_immutable`, `get_immutable`, `bootstrapped`, `to_bootstrap` — [docs.rs](https://docs.rs/mainline/latest/mainline/async_dht/struct.AsyncDht.html)
- `get_peers` returns IPv4 addresses only (same page).
- The blocking methods were deprecated in 7.0.0 in favour of `as_async()` — [CHANGELOG](https://github.com/pubky/mainline/blob/main/CHANGELOG.md)
- The async layer uses `flume` and `futures-lite`; tokio is not a dependency — [dependencies](https://crates.io/api/v1/crates/mainline/8.0.1/dependencies)
- Supports BEP 5, 42, 43, 44. Default "adaptive" mode starts as a client and becomes a server after 15 minutes with a publicly reachable address; the server has no built-in rate limiting — [README](https://github.com/pubky/mainline)
- Default bootstrap nodes: `router.bittorrent.com:6881`, `dht.transmissionbt.com:6881`, `dht.libtorrent.org:25401`, `relay.pkarr.org:6881` — [rpc.rs](https://github.com/pubky/mainline/blob/main/src/rpc.rs). All four names resolved on 2026-12-23 (DNS only).
- The routing table can be exported and reused as bootstrap nodes in later sessions (since 5.0.0) — [CHANGELOG](https://github.com/pubky/mainline/blob/main/CHANGELOG.md)
- CI runs on Windows, macOS and Ubuntu — [workflows](https://github.com/pubky/mainline/tree/main/.github/workflows)

**Known problems**
- Poor reachability from cloud addresses: a relay on GCP found most packets missing, and the reporter's home network had similar, milder problems — [#56](https://github.com/pubky/mainline/issues/56), [#104](https://github.com/pubky/mainline/issues/104)
- "Could not bootstrap the routing table" recurring after long uptime, open since 2025-07 — [#61](https://github.com/pubky/mainline/issues/61)
- Packet loss with too many concurrent queries, open since 2024-11 — [#38](https://github.com/pubky/mainline/issues/38)
- ProbeLab crawl, 2026-10-20 (author says "very early stage", take with a grain of salt): 26.7 million addresses found, 3.79 million nodes answered, only 126 behaving like this crate in server mode — [#129](https://github.com/pubky/mainline/issues/129)

**pkarr**
- 9.0.0 on 2026-11-09; 14 releases in 2026 including pre-releases, with breaking 6, 7, 8 and 9 — [crates.io](https://crates.io/api/v1/crates/pkarr)
- Publishes signed DNS records (1,000-byte limit) as BEP 44 mutable items. Nodes drop records after hours, so republishing is needed — [README](https://github.com/pubky/pkarr)
- The default native client uses both the DHT and HTTP relays. `no_relays()` or `no_dht()` selects one. Its guide recommends relays for browsers and "firewall-restricted environments"; default timeouts are 2 s per DHT peer request and 5 s per relay request — [integration guide](https://github.com/pubky/pkarr/blob/main/docs/integration.md)

**Users**
- 19 crates on crates.io depend on mainline, including pkarr, pubky-homeserver, distributed-topic-tracker, atomic-server and gosh-dl — [reverse dependencies](https://crates.io/crates/mainline/reverse_dependencies)
- iroh no longer uses `mainline` directly: its lookup crate depends on `n0-mainline`, iroh's own fork — [dependencies](https://crates.io/api/v1/crates/iroh-mainline-address-lookup/0.6.1/dependencies)

**Alternatives**
- `n0-mainline` 0.8.1 (2026-12-01): native tokio async, BEP 5/42/43/44, usable without iroh, described as an iroh support crate; its CI lists Ubuntu only — [repository](https://github.com/n0-computer/n0-mainline)
- `librqbit-dht` 9.1.0 (2026-10-29), from the rqbit client: tokio-based, persists its routing table, about 118 crates — [repository](https://github.com/ikatson/rqbit/tree/main/crates/dht)
- `distributed-topic-tracker` 0.3.8 (2026-11-25): does nearly the job described (peers sharing a secret find each other over Mainline) with BEP 44 records encrypted under the shared secret and a per-minute record cap. Tied to iroh-gossip; 44 stars — [repository](https://github.com/rustonbsd/distributed-topic-tracker)
- `bip_dht`: last release 0.6.0 in 2017, abandoned — [crates.io](https://crates.io/api/v1/crates/bip_dht)
- `btdht`: the crates.io API returned no crate of that name — [lookup](https://crates.io/api/v1/crates/btdht)

### Inferences
- `mainline` adds about 13 new crate names on top of the libp2p set above (crc, flume, futures-lite, lru, serde_bencode, sha1_smol and similar), so using it for discovery beside libp2p for transport is cheap.
- `announce_peer` publishes only IP and port. libp2p needs a peer ID to verify whom it dials, so the app would either authenticate with the group secret after connecting or publish the ID in an encrypted BEP 44 record.
- With `port: None`, the announced port is the DHT socket's port, not the app's. It helps only if both share one UDP socket; otherwise announce the app's own mapped port.
- Four breaking pkarr versions in seven months argue for wrapping it tightly or using `mainline` alone.

### Gaps
- No Windows-specific bug report was found for mainline; absence of reports is weak evidence.
- Whether librqbit-dht exposes BEP 44 was not confirmed; none was seen in the exports read.
- No current latency measurement for `mainline` was found.

## iroh: 1.0, address lookup, independence from the vendor

### Takeaway
iroh reached 1.0 on 2026-06-15 and has the best-tested design for combining lookups. It can run without the vendor's servers, but by default its Mainline lookup publishes relay addresses only, so removing relays removes much of what makes it work. Adopting it means replacing libp2p, not adding a discovery crate.

### Cited Findings
- 1.0 on 2026-06-15; v1 endpoints interoperate across minor versions and languages, and wire-breaking changes will always come with a major release — [iroh 1.0](https://iroh.computer/blog/v1)
- Latest 1.7.0 (2026-12-10), rust-version 1.91 — [crates.io](https://crates.io/api/v1/crates/iroh)
- n0's public relays are rate-limited; for v1.0 they are promised until its end of life. Relay binaries are open source — [iroh 1.0](https://iroh.computer/blog/v1)
- `AddressLookup` trait: `publish(&self, &EndpointData)` and `resolve(&self, EndpointId) -> Option<BoxStream<Result<Item, Error>>>`. Built in: memory, DNS, pkarr over HTTP. Separate crates: mDNS and Mainline — [address_lookup.rs](https://github.com/n0-computer/iroh/blob/main/iroh/src/address_lookup.rs)
- Both separate crates are at 0.6.1 (2026-10-20), so they are not covered by a 1.x version number — [mainline lookup](https://crates.io/api/v1/crates/iroh-mainline-address-lookup), [mDNS lookup](https://crates.io/api/v1/crates/iroh-mdns-address-lookup)
- The `N0` preset uses n0's relays and DNS server; the `Minimal` preset sets neither — [presets.rs](https://github.com/n0-computer/iroh/blob/main/iroh/src/endpoint/presets.rs)
- The Mainline lookup republishes hourly and publishes relay addresses only unless `AddrFilter::unfiltered` is set — [source](https://github.com/n0-computer/iroh-address-lookups/blob/main/iroh-mainline-address-lookup/src/lib.rs)
- The default configuration publishes to and resolves from n0's servers; the DHT is opt-in — [docs](https://docs.iroh.computer/concepts/address-lookup)

**Windows bugs**
- Open, 2026-11-21: with segmentation offload on, replies on an accepted connection are silently lost when peers also connect the other way (246 of 300 rounds; 0 with offload off; not on Linux). Workaround: `enable_segmentation_offload(false)` — [#4708](https://github.com/n0-computer/iroh/issues/4708)
- Closed: `Endpoint` creation never finishing for roughly half of one game's players, on 0.96.1 — [#3968](https://github.com/n0-computer/iroh/issues/3968)
- Closed: certificate verification failure against default relays with the `platform-verifier` feature — [#4448](https://github.com/n0-computer/iroh/issues/4448)

### Inferences
- iroh looks up an *endpoint ID*, not a group key. A group still needs a way to learn member IDs, such as invites or a topic tracker.
- Without n0's relays, two peers both behind difficult NATs need a relay from somewhere. That conflicts with "no servers we run" unless a group member acts as one.

### Gaps
- No iroh-published hole-punch success rate was found.
- n0's funding was not researched.

## HyperDHT / Hyperswarm, Veilid, Nostr, Tor

### Takeaway
None beats Mainline or libp2p for a small team today. HyperDHT fits best functionally (topic lookup plus hole punching), but its Rust ports are months old with few users. Nostr is workable but relies on relay servers. Tor and Veilid are heavy.

### Cited Findings

**HyperDHT / Hyperswarm**
- `peeroxide` / `peeroxide-dht` 1.8.3 (2026-11-23), first published in 2026, 26 stars. Claims wire compatibility with the Node.js network, checked by live interop tests; pure-Rust UDX transport; CI includes Windows. Prebuilt CLI binaries are for macOS and Linux only — [repository](https://github.com/Rightbracket/peeroxide)
- `hyperdht` / `hyperswarm` 0.3.0 (2026-12-15), 4 stars, README says "Work in Progress", "Unstable"; uses libsodium — [repository](https://github.com/cowlicks/hyperswarm)

**Veilid**
- veilid-core 0.6.0 (2026-12-15), MPL-2.0, rust-version 1.95 — [crates.io](https://crates.io/api/v1/crates/veilid-core)
- 0.6.0 lists over ten breaking changes, including a new bootstrap method that requires bootstrap servers to upgrade before their clients — [CHANGELOG](https://gitlab.com/veilid/veilid/-/blob/main/CHANGELOG.md)
- About 166,000 lines of code in the crate by the crates.io count — [version data](https://crates.io/api/v1/crates/veilid-core/0.6.0)
- Windows appears in its platform tables; the rows read were for the `windows-gnu` and `gnullvm` targets, with community packages — [DEVELOPMENT.md](https://gitlab.com/veilid/veilid/-/blob/main/DEVELOPMENT.md)

**Nostr**
- nostr-sdk 0.45.7 (2026-11-28), 690 stars. All earlier 0.45.x releases are yanked, which signals churn — [crates.io](https://crates.io/api/v1/crates/nostr-sdk)
- It is a client of WebSocket relays (`async-wsocket`), so it uses outbound TLS connections rather than a DHT — [dependencies](https://crates.io/api/v1/crates/nostr-sdk/0.45.7/dependencies)

**Tor (Arti)**
- arti-client and tor-hsservice 0.49.0 (2026-12-01), released monthly — [crates.io](https://crates.io/api/v1/crates/arti-client)
- The README calls Arti a full-featured client that can run and connect to onion services and is suitable for general client use. It warns of frequent semver bumps — [README](https://gitlab.torproject.org/tpo/core/arti)
- Default features include `native-tls`: OpenSSL on Linux, SChannel on Windows — [features](https://crates.io/api/v1/crates/arti-client/0.49.0)

### Inferences
- Nostr is the most different second channel: outbound TLS on port 443 passes networks that block UDP. The cost is trusting third-party relays with metadata, though content can be encrypted.
- Arti would more than double the dependency tree of a libp2p build, and Tor latency suits request streaming poorly. It fits an optional privacy mode, not default discovery.
- `peeroxide` deserves another look in 6 to 12 months.

### Gaps
- Size of the public HyperDHT and Veilid networks: no figures found.
- Whether `x86_64-pc-windows-msvc` is officially tested by Veilid was not confirmed.
- Arti's Windows support level was not confirmed from a primary source.

## Windows Defender, SmartScreen and firewall prompts

### Takeaway
The library choice barely changes this. Any inbound listener can trigger the firewall dialog, and a non-administrator who sees it ends up with block rules whatever they click. SmartScreen depends on code signing and download reputation, not networking.

### Cited Findings
- With no matching rule, Windows prompts when an app first listens. For non-administrators who are prompted, block rules are created whatever option is selected; for administrators who cancel or say no, block rules are created. The rules must be deleted before the prompt appears again. Explicit block rules override allow rules — [Microsoft Learn, updated 2026-10-08](https://learn.microsoft.com/en-us/windows/security/operating-system-security/network-security/windows-firewall/rules)
- Microsoft recommends allowing outbound by default in most deployments (same page).
- SmartScreen warns on unsigned files, and on newly signed ones until reputation builds. EV certificates no longer bypass it. Unsigned builds restart from zero at every version. On Windows 11, Smart App Control can block unsigned files outright — [Microsoft Learn, updated 2026-08-17](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation)
- Defender's potentially-unwanted-application categories include "Torrent software (Enterprise only)", defined as software used to create or download torrents or other files used with peer-to-peer file-sharing technologies — [Microsoft Learn, updated 2026-12-05](https://learn.microsoft.com/en-us/defender-xdr/criteria)

| Library | Listening sockets by default (inference from design) | Prompt risk |
|---|---|---|
| mainline, pkarr DHT | one UDP socket, client mode by default | low to medium |
| libp2p kad client, no `listen_on` | none | low |
| libp2p with TCP/QUIC listeners, mDNS | TCP and/or UDP | high |
| iroh | UDP socket always | medium |
| HyperDHT ports | UDP | medium |
| Veilid | UDP and others | high |
| nostr-sdk, arti-client (including onion services) | none, outbound only | lowest |

### Inferences
- Work outbound-only by default: DHT client mode, hole punching and relays. Offer an installer option that adds a firewall rule while already elevated.
- An app embedding a BitTorrent DHT client is not a torrent downloader under Microsoft's wording, but a heuristic match on managed PCs is possible. This is a judgement, not a documented case.

### Gaps
- Microsoft's page does not separate a UDP socket bound for outbound use from a listening one, so whether `mainline` or iroh triggers the dialog must be tested on clean Windows 10 and 11 standard-user accounts.
- Whether an automatic block rule also breaks hole-punched UDP replies was not confirmed; test it.
- No report of Defender flagging any of these Rust crates was found.

## Which applications use more than one discovery network, and with what results

### Takeaway
Using several discovery mechanisms at once is common, but the examples confirmed here combine mechanisms with *different* failure modes (DNS or HTTP server, DHT, local network). **No application running two public DHTs side by side with reported results was found**, and no published measurement of the gain from any combination.

### Cited Findings
- **iroh**: DNS + pkarr HTTP by default, mDNS and Mainline optional. All services are queried concurrently and merged — [address_lookup.rs](https://github.com/n0-computer/iroh/blob/main/iroh/src/address_lookup.rs)
- **pkarr**: Mainline plus HTTP relays by default; the relays exist because browsers cannot open UDP sockets and some environments are firewalled. Both paths lead to the same DHT — [integration guide](https://github.com/pubky/pkarr/blob/main/docs/integration.md)
- **Berty**: its protocol document describes three systems: DHT ("fully distributed", hard to shut down, slow on mobile), rendezvous servers (faster, easier to shut down, unreachable offline) and local records over direct transports (near-instant, with privacy concerns). It gives no results — [Berty protocol](https://berty.tech/protocol). Its `tinder` package has drivers for discovery, local discovery and rendezvous servers, and queries all enabled drivers per topic — [weshnet source](https://github.com/berty/weshnet/tree/main/pkg/tinder)
- **Syncthing**: a manager asks each finder (global servers, IPv4 broadcast, IPv6 multicast) one after another and merges unique addresses, with positive and negative caching per finder. No DHT in this code — [manager.go](https://github.com/syncthing/syncthing/blob/main/lib/discover/manager.go)
- **Peer Copy (pcp)**: starts mDNS in parallel with the IPFS DHT. It derives the DHT key from a shared secret and a 5-minute time slot, and also queries the previous slot in parallel to avoid boundary misses. Its authors report DHT resolution "can lie in the order of minutes" against seconds for centralised tools (2023) — [arXiv 2305.02049](https://arxiv.org/pdf/2305.02049)
- **Tribler**: its IPv8 library has separate bootstrappers for known servers and UDP broadcast — [py-ipv8 source](https://github.com/Tribler/py-ipv8/tree/master/ipv8/bootstrapping). Tribler 8.4.3 was released 2026-06-18 — [releases](https://github.com/Tribler/tribler/releases)

### Inferences
- The recurring recipe is one global mechanism, one local mechanism, and optionally one fast or firewall-friendly server path.
- pcp's design (secret-derived, time-slotted key on a public DHT, plus mDNS) is the closest published precedent for this app.

### Gaps
- Briar: its wiki refused the request (403), so nothing is claimed.
- Tailscale and WebTorrent were not verified and are not used as evidence.
- "Not found" reflects a limited search, not proof that no dual-DHT application exists.

## What a second public network buys and costs

### Takeaway
A second public DHT buys real protection against one network's bootstrap or stewardship failing, and against BitTorrent-specific blocking. It buys little against UDP blocking if both use UDP, and it doubles exposure and testing. mDNS, cached peers and addresses inside invites give more for less.

### Cited Findings

**Benefits**
- Studies from 2016 found 3% to 5% of networks block all UDP — [RFC 9308, section 2](https://www.rfc-editor.org/rfc/rfc9308.html). A 2016 paper puts complete blocking at about 2–4% of terrestrial access networks, concentrated in enterprise networks — [arXiv 1612.07816](https://arxiv.org/abs/1612.07816)
- Some universities block BitTorrent specifically. UNCG announced a block from 2024-11-01 — [UNCG](https://its.uncg.edu/?p=36823) (search-result text only; the page returned 404 when opened). Denison states BitTorrent traffic is not permitted through its firewall — [Denison](https://denison.edu/node/12363) (search-result text only)
- One steward's exit can put bootstrap nodes at risk with five weeks' notice, as with Shipyard in 2026 — [Runtime Wire](https://runtimewire.com/article/ipfs-maintainer-shipyard-winds-down-protocol-labs-funding)
- Default Mainline bootstrap names sit under several independent domains — [rpc.rs](https://github.com/pubky/mainline/blob/main/src/rpc.rs)

**Latency (all dated)**
- Tuned Mainline lookups had a median under 200 ms in a 2011 thesis — [KTH](https://people.kth.se/~rauljc/lic/111101-jimenez2011licentiate-A4.pdf). A 2019 paper measured 1 to 20 seconds — [arXiv 1910.00159](https://arxiv.org/pdf/1910.00159). Both read from search-result text only.

**Privacy**
- Berty derives its rendezvous addresses from a resource ID and a time-based token from a 32-byte seed (RFC 6238 style), so they change over time — [Berty protocol](https://berty.tech/protocol)

### Inferences

| Failure | Mainline + IPFS DHT over TCP | Mainline + HyperDHT | Mainline + mDNS + cached peers |
|---|---|---|---|
| All UDP blocked | helps lookup | no help (both UDP) | helps on the LAN only |
| BitTorrent traffic blocked | helps | probably helps | LAN and known peers only |
| One network's bootstrap down | helps | helps | cached nodes usually suffice |
| First lookup slow | the faster one wins | the faster one wins | LAN and known peers near-instant |
| Added crates (Windows) | +13 names if libp2p is already present | about +63 at most | mDNS only |
| Group key exposed on | two networks | two networks | one network and the LAN |

- If libp2p stays as the transport, the second DHT is almost free in dependencies. The cost is in behaviour: two republish schedules, two client/server modes, two sets of Windows firewall behaviour, and a test matrix of two networks × two operating systems × each one failing.
- On a UDP-blocked network, finding a peer is not reaching it: a direct connection may still fail, so a TCP or relay path must exist for the second lookup to matter.
- Never publish the same key on both networks. Derive each as `HKDF(secret, network_name ‖ time_slot)` so an observer of both cannot link them, and rotate it. IP addresses remain visible on both.
- **Suggested order:** (1) one DHT behind the trait, plus addresses in invites and a cache of last-known peers; (2) mDNS; (3) a second public network only if field data shows lookups failing where it would have helped.

### Gaps
- No measurement was found of how often BitTorrent DHT is blocked while other UDP works, nor of IPFS being blocked or shaped.
- No post-2016 figure for UDP blocking was found.
- No data shows how much racing two DHTs reduces lookup time.

## Design patterns for a discovery abstraction that races backends

### Takeaway
Copy iroh's contract: query all backends at once, return a merged stream, let callers act on the first usable result, and never let one backend's error hide another's results.

### Cited Findings
- **Streaming merge (iroh)**: each item is yielded as soon as it is produced; errors are passed inline and buffered; a final `NoResults` carrying all errors is emitted only if nothing was found; dropping the stream cancels pending work; "no service configured" is a distinct error — [address_lookup.rs](https://github.com/n0-computer/iroh/blob/main/iroh/src/address_lookup.rs)
- **Late-added services (iroh)**: a newly added service immediately publishes the last known data (same source).
- **Per-backend publish filter (iroh)**: each service can be limited in which addresses it publishes (same source).
- **Debounce (iroh)**: a 50 ms delay before publishing absorbs bursts of address changes — [mainline lookup source](https://github.com/n0-computer/iroh-address-lookups/blob/main/iroh-mainline-address-lookup/src/lib.rs)
- **Caching (Syncthing)**: each finder has a positive and a negative cache time; global servers are cached for five minutes and not asked again for one minute after a failure — [manager.go](https://github.com/syncthing/syncthing/blob/main/lib/discover/manager.go)
- **Partial success (Berty)**: a lookup fails only if no driver could start — [service_subscription.go](https://github.com/berty/weshnet/blob/main/pkg/tinder/service_subscription.go)
- **Publish confirmation (mainline)**: `PutOutcome` reports how many nodes acknowledged — [CHANGELOG](https://github.com/pubky/mainline/blob/main/CHANGELOG.md)

**Pitfalls reported**
- Missing data mistaken for absent data when DHT reachability is low — [mainline #104](https://github.com/pubky/mainline/issues/104)
- An `Ok` from an announce call that does not mean the record will be republished — [rust-libp2p #6881](https://github.com/libp2p/rust-libp2p/issues/6881)
- Records still announced after a stop — [rust-libp2p #6884](https://github.com/libp2p/rust-libp2p/issues/6884)
- Peers in adjacent time slots missing each other unless both slots are queried — [pcp](https://arxiv.org/pdf/2305.02049)

### Inferences
- Trait shape (illustrative, not compiled):

```rust
trait Discovery: Send + Sync {
    fn name(&self) -> &'static str;
    fn announce(&self, topic: Topic, me: &Announcement); // starts background republish
    fn withdraw(&self, topic: &Topic);
    fn lookup(&self, topic: &Topic) -> BoxStream<'static, Result<Candidate, DiscoveryError>>;
    fn health(&self) -> watch::Receiver<Health>; // bootstrapped, nodes answering, last error
}
```

- `Candidate` should hold addresses, an optional peer ID and its source, because Mainline returns bare IPv4 addresses while libp2p returns peer IDs.
- Treat every candidate as untrusted until it proves knowledge of the group secret: anyone can add entries under a public DHT key.
- Expose three states to the UI: found, looked and found nothing, could not look.
- Remove duplicates by peer ID after the handshake, not by address before it.

### Gaps
- No published post-mortem on racing several discovery backends was found; the pitfalls above come from issue trackers and one paper.
