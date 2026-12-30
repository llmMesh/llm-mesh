# IPFS Amino DHT (`/ipfs/kad/1.0.0`) as a peer-discovery layer

Research date: 2026-12-23. Read-only: nothing was run against the network.
Labels: **[code]** = I read the source text on the `master`/`main` branch on 2026-12-23 (recent releases: go-libp2p-kad-dht v0.43.1 of 2026-11-21, kubo v0.43.2 of 2026-11-24, rust-libp2p v0.57.1 of 2026-10-15; master may be slightly ahead). **[primary]** = spec, official docs, project blog or operator's own report. **[page summary]** = read through a summarising fetch tool; figures reliable, wording not guaranteed verbatim. **[snippet]** = seen only in a search result.

## 1. What may a third-party node store on other people's nodes?

### Takeaway
Provider records for an arbitrary key are accepted: servers check only key length (go), or length plus multihash syntax (js), and never whether content exists. Arbitrary values are not: only `/pk/` and self-certifying `/ipns/` records pass. Use a key that is a valid sha2-256 multihash.

### Cited Findings
**Provider records**
- **[code]** go-libp2p-kad-dht `handleAddProvider` rejects a key that is empty or over 80 bytes, takes only a provider entry whose peer ID equals the sender's, and **rejects an entry with zero addresses** (`if len(pi.Addrs) < 1 { … "handleAddProvider no valid provider" }`). It does not check multihash validity or content. — [handlers.go](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/handlers.go)
- **[code]** js-libp2p (used by Helia) does the same and also requires the key to decode as a multihash (any hash function); over 80 bytes or invalid = error; providers without addresses are ignored. — [add-provider.ts](https://raw.githubusercontent.com/libp2p/js-libp2p/main/packages/kad-dht/src/rpc/handlers/add-provider.ts)
- **[primary]** Amino spec: the target node "verifies key is a valid multihash"; key must not exceed 80 bytes. — [IPFS Kademlia DHT spec, 2025-11-20](https://specs.ipfs.tech/routing/kad-dht/)
- **[page summary]** rust-libp2p discards an ADD_PROVIDER whose provider ID is not the sending peer. Default storage is `StoreInserts::Unfiltered`. — [behaviour.rs](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/kad/src/behaviour.rs)
- **[code]** rust-libp2p's default in-memory store keeps at most 20 providers per key (`K_VALUE`) and ignores a new one when full, 1024 value records, values up to 65 KiB. — [memory.rs](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/kad/src/record/store/memory.rs)
- **[primary]** A provider record is an append-only list per multihash; different servers may hold slightly different sets. — [IPFS spec §7.1](https://specs.ipfs.tech/routing/kad-dht/)
- **[code]** go-libp2p ships this exact pattern as `RoutingDiscovery`: `Advertise(namespace)` turns a string into a CID (`nsToCid`) and calls `Provide`; `FindPeers` calls `FindProvidersAsync`. It returns a TTL capped at 3 h, i.e. callers re-advertise at least every 3 h. — [routing.go](https://raw.githubusercontent.com/libp2p/go-libp2p/master/p2p/discovery/routing/routing.go)

**Value records**
- **[primary, quote]** "Records with other prefixes are not supported by the IPFS Kademlia DHT and MUST be rejected." Only `/pk/` and `/ipns/` exist. — [IPFS spec §8](https://specs.ipfs.tech/routing/kad-dht/)
- **[code]** go-libp2p-kad-dht refuses even to start under the `/ipfs` prefix unless there are "exactly two namespaced validators - /pk and /ipns". Unknown namespace → `ErrInvalidRecordType`. — [config.go](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/internal/config/config.go), [validator.go](https://raw.githubusercontent.com/libp2p/go-libp2p-record/master/validator.go)
- **[primary]** `/pk/` value must hash to the peer ID in the key. — [IPFS spec §8.2.1](https://specs.ipfs.tech/routing/kad-dht/)
- **[code]** js put-value runs `verifyRecord`. A validator bypass (CVE-2026-45783, advisory 2026-05-19) let arbitrary keys fill server disks; fixed in `@libp2p/kad-dht` 16.2.6. Any apparent acceptance of arbitrary values by old js nodes was a bug. — [put-value.ts](https://raw.githubusercontent.com/libp2p/js-libp2p/main/packages/kad-dht/src/rpc/handlers/put-value.ts), [GitHub advisory API](https://api.github.com/advisories?cve_id=CVE-2026-45783)
- The generic libp2p spec (r2, 2022-12-09) names no namespaces; the restriction is Amino-specific. — [libp2p kad-dht spec](https://raw.githubusercontent.com/libp2p/specs/master/kad-dht/README.md)

### Inferences
- `key = multihash(sha2-256, HMAC(invite secret, epoch))` is indistinguishable from a normal CID multihash and passes all three implementations. Raw non-multihash keys would work on go servers but fail on js servers.
- An IPNS record signed by a key *derived from the invite secret* is a second possible channel: one mutable signed record per group per key. Members would overwrite each other (highest sequence wins), so it is worse than provider records for many announcers. Not found described anywhere for this use; untested.
- ADD_PROVIDER has no response, so a publisher cannot tell acceptance from rejection. Verify by reading back.

### Gaps
- Share of Amino servers per implementation today not obtained (ProbeLab charts do not render as text).

## 2. Lifetimes and record contents

### Takeaway
48 h record validity, 22 h republish, and provider addresses served for 24 h; no change to these values was found for 2025-2026. A record holds peer ID plus the addresses sent at announce time, so a changed IP is stale until the member re-announces.

### Cited Findings
- **[page summary of code]** Amino constants: ProvideValidity 48 h; ReprovideInterval 22 h; **ProviderAddrTTL 24 h**; MaxRecordAge (values) 48 h; k = 20; alpha = 10; beta = 3. — [amino/defaults.go](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/amino/defaults.go)
- **[primary]** Same figures in the Amino spec: addresses kept 24 h "avoiding an additional DHT walk for the Client". — [IPFS spec §7.3](https://specs.ipfs.tech/routing/kad-dht/)
- **Conflict (stale text):** the older libp2p spec says kubo keeps addresses 30 min. Superseded by the 24 h constant above. — [libp2p spec r2, 2022](https://raw.githubusercontent.com/libp2p/specs/master/kad-dht/README.md)
- **[code]** go stores addresses in the peerstore separately from the record (`pstore.AddAddrs(…, providerAddrTTL)`). — [providers_manager.go](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/records/providers_manager.go)
- After address expiry only the peer ID is returned; the searcher then does a FIND_PEER walk. — [libp2p spec](https://raw.githubusercontent.com/libp2p/specs/master/kad-dht/README.md)
- **[code]** FIND_PEER returns the target's addresses if the queried server has them in its peerstore, even if the target is not a DHT server. — [handlers.go](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/handlers.go)
- **[primary]** Clients wanting to stay findable by FIND_PEER must keep their addresses in the peerstores of the DHT servers nearest their peer ID, and SHOULD reconnect to them every 10 minutes. — [IPFS spec §6.1.1](https://specs.ipfs.tech/routing/kad-dht/)
- **[page summary]** go filters provider addresses both on store and on return, and drops providers that would overflow the message size, in random order. — [handlers.go](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/handlers.go)
- js validity 48 h, reprovide when within 24 h of expiry. — [constants.ts](https://raw.githubusercontent.com/libp2p/js-libp2p/main/packages/kad-dht/src/constants.ts)
- **[code]** rust-libp2p defaults: record TTL 48 h, record publication 22 h, provider TTL 48 h, but **provider publication 12 h**. — [behaviour.rs](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/kad/src/behaviour.rs); its changelog says republish is 22 h since 0.46.0 — [CHANGELOG](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/kad/CHANGELOG.md). The code wins for provider records.

### Inferences
- Desktop use needs re-announce on every start, on every address/relay change, and periodically (hours rather than 22 h). There is no delete RPC: a departed member stays listed up to 48 h.
- The record's real value is the stable peer ID; addresses are a hint.

### Gaps
- No evidence of a 2025-2026 change to 48 h / 22 h / 24 h; absence of evidence only (release notes not read exhaustively).

## 3. Nodes behind NAT (DHT client mode)

### Takeaway
Yes, a client can announce and be found, and rust-libp2p can do it, but **only once it has at least one external address**. For a NATed node that means a relay reservation (or port mapping) first. Three rust-libp2p details can silently break it.

### Cited Findings
- **[primary]** "DHT Clients MAY Provide Content". Nodes behind NATs or with intermittent availability SHOULD be clients; clients are never put in routing tables; servers MUST discard routing-table candidates with only private/relay addresses. — [IPFS spec §2.2, §4.1](https://specs.ipfs.tech/routing/kad-dht/)
- **[code]** go comment in handleAddProvider: the length check precedes filtering so that "transient nodes with varying /p2p-circuit addresses" still "have their announcement go through". — [handlers.go](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/handlers.go)
- **[code]** go's `dual` WAN DHT keeps addresses for which `manet.IsPublicAddr` is true; that function judges the address by its leading IP/DNS component. — [dual.go](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/dual/dual.go), [private.go](https://raw.githubusercontent.com/multiformats/go-multiaddr/master/net/private.go)
- **Field evidence:** in 5.6 M CIDs' provider records, NATed peers were 35.57% of providers, and about 80% of them used a cloud-hosted relay. — [Balduf et al., IMC 2023, snippet](https://arxiv.org/pdf/2309.16203) (possibly outdated)

**rust-libp2p specifics [code]** ([behaviour.rs](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/kad/src/behaviour.rs), [relay priv_client.rs](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/relay/src/priv_client.rs))
- ADD_PROVIDER carries only `external_addresses`, captured when the closest-peers phase finishes; listen addresses are not sent.
- On a confirmed relay reservation the relay client emits `ExternalAddrConfirmed` for the circuit address. So relay addresses do go into the record.
- In automatic mode any confirmed external address switches Kademlia to **server** mode; there is no exemption for relay addresses in the code read.
- `get_providers` events return **peer IDs only**. Addresses reported by servers live in the query (`query.peers.addresses`) and are offered to dials only while that query is still running, or if the peer is in the k-buckets.
- The kad protocol name must be given explicitly since 0.46.0; default query timeout 60 s. — [CHANGELOG](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/kad/CHANGELOG.md), [query.rs](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/kad/src/query.rs)

**Relays and hole punching**
- **[code]** go relay defaults: reservation 1 h; relayed connection limited to 2 min and 128 KiB; 128 reservations total, 8 per IP, 32 per ASN. Enough to coordinate a hole punch, not to carry traffic. — [resources.go](https://raw.githubusercontent.com/libp2p/go-libp2p/master/p2p/protocol/circuitv2/relay/resources.go)
- DCUtR hole punching succeeds about 70% ± 7.1% **given** a relay reservation and public address discovery; 4.4 M attempts, 85,000+ networks. — [Trautwein et al., IMC 2026, abstract/snippet](https://arxiv.org/abs/2604.12484)
- By NAT type on the live network: port-restricted cone 82.9% (3,042/3,669); symmetric 39.7% (213/536, authors doubt it). About 36% of NATed peers advertising DCUtR never get a relay reservation. No CGNAT/mobile breakdown. — [ProbeLab, 2026-08-03](https://probelab.io/blog/can-libp2p-punch-through-nats/)
- bootstrap.libp2p.io nodes are not public relays. — forum statement seen as [snippet, discuss.libp2p.io](https://discuss.libp2p.io/t/minimal-public-network/1651)

### Inferences
- A NATed Rust client with no external address sends an empty address list, which go and js servers drop. Rust reports success anyway because there is no reply. This is the most likely silent failure.
- Required sequence: bootstrap → find a public relay → reserve → wait for `ExternalAddrConfirmed` → `start_providing`; re-announce when the relay changes.
- Force `set_mode(Some(Mode::Client))`. Otherwise a relay-only desktop would advertise itself as a server, against the spec and harmful to the network.
- Dial providers inside the FoundProviders event, or do a follow-up `get_closest_peers(peer_id)`.
- Symmetric NAT / phone hotspots remain the weak case; discovery works there, direct connection may not.

### Gaps
- No kubo-style AutoRelay (automatic finding of public relays) was verified in rust-libp2p; assume the app must pick relays itself, and check.
- End-to-end test of a rust client's relay-only record on live Amino: not found and not run.

## 4. Lookup and publish latency

### Takeaway
Lookups are fast (average about 0.3 s in 2026). Classic publishing takes 10-20 s typically with a tail over a minute; sub-second publishing requires Optimistic Provide, a go/kubo feature. **No measurement from ordinary home connections was found**: published figures come from AWS.

### Cited Findings
| When | What | Figure | Vantage | Source |
|---|---|---|---|---|
| 2026-07-13 | DHT lookup, average, May-June | just over 0.3 s | ProbeLab, four AWS regions | [week 29](https://discuss.ipfs.tech/t/probelab-s-notable-ipfs-performance-results-week-29-2026/20276); [method](https://probelab.io/ipfs/dht/) |
| Feb-Mar 2026 | DHT lookup | 0.3 → 0.4 s | same | [week 10](https://discuss.ipfs.tech/t/probelabs-notable-ipfs-performance-results-week-10-2026/20064) |
| 2026-07-13 | Publish with kubo ≥ 0.39 | < 1 s, was ~14 s average | same | [week 29](https://discuss.ipfs.tech/t/probelab-s-notable-ipfs-performance-results-week-29-2026/20276) |
| 2026-03-20 | Publish before optimisation, Europe | median ~20 s; ~80% ≤ 20 s; ~95% ≤ 60 s; worst > 2 min | not stated | [ProbeLab](https://probelab.io/blog/optimistic-provide/) |
| 2026-03-20 | Publish after | ~0.7-1 s average; sub-second for 90% in N. America and Europe | not stated | same |
| 2022 (old) | Publish, all regions | median 33.8 s, p90 112.3 s, p95 138.1 s | AWS, DHT *servers* | [SIGCOMM 2022](https://ar5iv.labs.arxiv.org/html/2208.05877) |
| 2022 (old) | Retrieval (includes 1 s Bitswap wait) | median 2.90 s, p90 4.34 s, p95 4.74 s; single DHT walk median 0.622 s | AWS | same |

- ProbeLab counts only successful operations; no success rate is published. — [ProbeLab](https://probelab.io/ipfs/amino)
- Optimistic Provide: estimates network size, returns after 15 of 20 confirmations, ~40% less overhead. — [ProbeLab](https://probelab.io/blog/optimistic-provide/)
- Provide Sweep is kubo's default since v0.39 (22 h interval, 16 workers); it batches very large numbers of keys. — [kubo config](https://raw.githubusercontent.com/ipfs/kubo/master/docs/config.md)
- Joining cold: 11-22 s to reach 100 routing-table peers, about 2 s with a persisted routing table (go v0.43.0, 2026-10-28). — [release notes](https://github.com/libp2p/go-libp2p-kad-dht/releases/tag/v0.43.0)

### Inferences
- Sweep and the accelerated client solve publishing thousands of keys; irrelevant to one or a few keys per group.
- The rust-libp2p code read does a full closest-peers walk then sends to those peers; plan for classic publish times (tens of seconds, in background). Lookup by key is the user-visible path and is fast.
- Persist known DHT peers between runs: speeds start-up and removes most bootstrap dependence.
- The ProbeLab CDF is internally odd (median ~20 s and ~80% within 20 s); treat it as "10-20 s typical".

### Gaps
- Home/mobile latency; current p50/p90 lookup values (exist only in [interactive charts](https://probelab.io/ipfs/amino)); negative-lookup time (nobody announced), which must exhaust the search and is slower.

## 5. Bootstrap, operators, network size and health

### Takeaway
The bootstrap nodes work today and their peer IDs are long-lived, but 2026 changed who runs them: Shipyard, the main IPFS maintainer, stopped on 2026-09-30. New stewards were named in October. No policy forbids or grants third-party use; they are "best-effort" and not meant for production.

### Cited Findings
**Nodes**
- **[primary, DNS queried 2026-12-23]** `_dnsaddr.bootstrap.libp2p.io` lists sg1 (QmcZf59b…), sv15 (QmNnooDu…), ny5 (QmQCU2Ec…), am6 (QmbLHAnM…). — [DNS answer](https://dns.google/resolve?name=_dnsaddr.bootstrap.libp2p.io&type=TXT)
- kubo's AutoConf file also lists va1.bootstrap.libp2p.io (12D3KooWKnDd…) and the fixed IP 104.131.131.82:4001 TCP + QUIC (QmaCpDMG…, "Mars"). — [autoconf.json](https://conf.ipfs-mainnet.org/autoconf.json). kubo's default is `Bootstrap: ["auto"]`, i.e. this file. — [kubo config](https://raw.githubusercontent.com/ipfs/kubo/master/docs/config.md)
- Mars and the four DNS nodes were UP when fetched 2026-12-23. — [ProbeLab](https://probelab.io/ipfs/bootstrappers/)
- ny5 runs a rust-libp2p implementation, va1 js-libp2p. — [IPFS docs](https://docs.ipfs.tech/concepts/public-utilities/)

**Operators**
- Docs: "The IPFS Foundation provides several public bootstrap nodes", on a "best-effort basis", "not intended to be part of your critical path or production infrastructure". No bootstrap-specific usage policy. — [IPFS docs](https://docs.ipfs.tech/concepts/public-utilities/)
- 2026-08-24: Shipyard announced that Protocol Labs would not renew funding; work and infrastructure operation, bootstrap nodes included, ends 2026-09-30; Protocol Labs owns the domains and decides their future. — [Cointelegraph, snippet](https://cointelegraph.com/news/shipyard-winds-down-ipfs-protocol-labs-funding) (Shipyard's own post could not be fetched)
- 2026-10-14: the IPFS Project will keep running "the bootstrappers"; infrastructure from the IPNI/Compass team; ProbeLab does measurements. No funding duration given. — [IPFS blog](https://blog.ipfs.tech/2026-10-new-stewards-public-network-services/)
- 2026-11-19: kubo now maintained by two ProbeLab people; go-libp2p-kad-dht has one named maintainer. — [IPFS blog](https://blog.ipfs.tech/2026-11-inside-the-ipfs-stack/). Releases continued: kad-dht v0.43.1 on 2026-11-21, kubo v0.43.2 on 2026-11-24. — [kad-dht](https://github.com/libp2p/go-libp2p-kad-dht/releases), [kubo](https://github.com/ipfs/kubo/releases)

**If they vanish**
- **[primary]** A node needs the address of *any* one participant to join. — [IPFS spec §2.1.3](https://specs.ipfs.tech/routing/kad-dht/)
- go now redials saved peers when its routing table is empty. — [v0.43.0 notes](https://github.com/libp2p/go-libp2p-kad-dht/releases/tag/v0.43.0)

**Size: three different metrics, often confused**
| Metric | Value | Date | Source |
|---|---|---|---|
| Servers reached in one crawl | 2,866 (−4% on the week) | 2026-11-30 | ProbeLab via search summary; exact page not opened, [topology page](https://probelab.io/ipfs/topology/) |
| Servers online, approx. | ~3.5k, "very high churn" | 2026-05-26 | [ProbeLab guide, snippet](https://probelab.io/blog/libp2p-dht-configuration-guide) |
| Servers generally online | ~4,000+, declining | Feb 2026 | [week 7, snippet](https://discuss.ipfs.tech/t/probelabs-notable-ipfs-performance-results-week-07-2026/20048) |
| Distinct servers over a week | ~20k+ (not simultaneous; ProbeLab confirmed) | 2026-04-29 | [week 18](https://discuss.ipfs.tech/t/probelabs-notable-ipfs-performance-results-week-18-2026/20107) |
| Distinct server IPs over a week | 23-25k | 2026-07-13 | [week 29](https://discuss.ipfs.tech/t/probelab-s-notable-ipfs-performance-results-week-29-2026/20276) |
| Distinct clients over a week | ~400k, after a 525k peak in April | 2026-07-13 | same |

- About 80% of servers were cloud-hosted, top three providers 51.9%. — [Balduf 2023, snippet](https://arxiv.org/pdf/2309.16203) (possibly outdated)

### Inferences
- The number that matters is ~3k simultaneous servers, falling through 2026 (~4k+ → ~3.5k → ~2.9k, if the sources use comparable definitions). The often-quoted 20-25k is weekly distinct.
- Bootstrap addresses are stable in *peer ID*; IPs behind DNS may change, so use the dnsaddr names (needs a DNS TXT-capable transport) plus Mars's fixed IP and a cached peer list.
- Main risk is institutional, not technical: the network survives loss of the bootstrappers for nodes with cached peers, but new installs would need another entry point (e.g. addresses embedded in the invite).

### Gaps
- Who physically hosts each bootstrap node in December 2026; whether Protocol Labs transferred the domains.

## 6. Usage policy, rate limits, precedents

### Takeaway
No written rule for or against non-IPFS apps using Amino for discovery was found. Project guidance steers separate networks and peer-discovery overlays to their own protocol ID; that does not serve an app with no servers. Real apps do use public Amino purely for discovery, one with a design almost identical to the one proposed.

### Cited Findings
**Policy**
- **[primary]** Spec: nodes on Amino MUST implement the IPFS spec; public swarms MUST use a unique protocol identifier; two swarms sharing one "will merge". — [IPFS spec §1.2, §2.1](https://specs.ipfs.tech/routing/kad-dht/)
- ProbeLab guide: peer-discovery overlays and private clusters should use a custom prefix. — [2026-05-26](https://probelab.io/blog/libp2p-dht-configuration-guide)
- Known harm: Avail light clients accidentally used `/ipfs/kad/1.0.0`; the DHTs merged (observed 2023-12-04), adding many apparently offline *servers* and raising latency on both. IPFS response: a separate network "should use a different protocol ID". — [incident report, 2023-12](https://discuss.ipfs.tech/t/incident-report-increased-latency-on-the-amino-dht/17338). (The ProbeLab guide says "early 2023"; the incident report's December date is better.)

**Limits**
- **[code]** kubo sets no protocol- or service-level limits; it caps inbound connections at 1 per MB of allowed memory (default half of RAM) and leaves per-peer inbound connections/streams at scaled go-libp2p defaults. No provider-record quota per peer appears in `handleAddProvider`. — [rcmgr_defaults.go](https://raw.githubusercontent.com/ipfs/kubo/master/core/node/libp2p/rcmgr_defaults.go), [handlers.go](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/handlers.go)
- Connection manager trims to 32-96 connections with a 20 s grace period. — [kubo config](https://raw.githubusercontent.com/ipfs/kubo/master/docs/config.md)
- Routing tables admit at most 3 peers per IP group, 2 per bucket. Affects servers only. — [amino/defaults.go](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/amino/defaults.go)

**Precedents**
- **EdgeVPN** (Go, 2,106 stars, last push 2026-12-18) **[code]**: DHT used "for use in peer discovery"; announces under a **rendezvous string rotated by TOTP from a shared secret**, handles several keys at once, default bootstrap = the public list. — [dht.go](https://raw.githubusercontent.com/mudler/edgevpn/master/pkg/discovery/dht.go)
- **Hyprspace** (Go VPN, last push 2026-12-06) **[code]**: DHT in client mode, static bootstrap peers. — [node.go](https://raw.githubusercontent.com/hyprspace/hyprspace/master/p2p/node.go)
- **Substrate/Polkadot SDK** `sc-network` publishes provider records on `/ipfs/kad/1.0.0`, up to 2 M keys: a third-party stack using it for content rather than peers. — [ipfs_dht.rs](https://docs.rs/crate/sc-network/0.57.0/source/src/litep2p/ipfs_dht.rs)

### Inferences
- A client-mode app announcing one or two keys per group behaves like a tiny kubo node, and does not repeat the Avail harm, which came from unreachable *servers*. "Tolerated in practice" is fair; "permitted" is not documented.
- A separate DHT with its own prefix would hold only the app's own, mostly NATed nodes and need its own bootstrap servers, so it conflicts with "no servers we run".

### Gaps
- No maintainer statement specifically on discovery-only use found. Asking on discuss.ipfs.tech would settle it.

## 7. Privacy

### Takeaway
Anyone who knows the key can list every announcer's peer ID and addresses. The servers nearest the key see that without knowing the secret. Deriving the key from a secret and rotating it prevents outsiders from looking up a group, but does not hide co-membership from those servers. No provider-privacy protection is deployed on Amino.

### Cited Findings
- **[code]** GET_PROVIDERS returns peer ID + addresses to any requester with the key; no authentication. The k = 20 nearest servers hold the record. — [handlers.go](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/handlers.go), [IPFS spec §7.3](https://specs.ipfs.tech/routing/kad-dht/)
- Collection at scale is demonstrated: provider records gathered for 5.6 M CIDs over 28 days, including provider addresses and NAT/relay status. — [Balduf et al. 2023, snippet](https://arxiv.org/pdf/2309.16203) (possibly outdated)
- Double hashing ("reader privacy upgrade", 2023-04): encrypts provider records with the CID so servers cannot read them, adds prefix lookups. **Writer privacy "has not been a design goal for now".** Planned for 2023. — [forum, 2023-04-14](https://discuss.ipfs.tech/t/the-ipfs-dht-reader-privacy-upgrade/16279)
- The Amino spec of 2025-11-20 still uses plain multihash keys and unencrypted provider records under `/ipfs/kad/1.0.0`, and contains no privacy section. — [IPFS spec](https://specs.ipfs.tech/routing/kad-dht/)
- Private information retrieval for IPFS lookups exists as research (Peer2PIR, 2024). — [arXiv 2405.17307](https://arxiv.org/pdf/2405.17307)
- Rotation in practice: EdgeVPN's TOTP rendezvous. — [dht.go](https://raw.githubusercontent.com/mudler/edgevpn/master/pkg/discovery/dht.go)

### Inferences
- What each observer learns:
  - *Outsider without the key:* cannot query the group. A crawler can still see peers it reaches, but clients are not in routing tables.
  - *One of ~20 storing servers (or a Sybil placed near a key it knows):* the group's opaque key, every member's peer ID, addresses, announce and lookup times. It can also withhold or invent entries.
  - *Servers along the lookup path:* requester IP, peer ID and the key; a curious one can then query the key itself.
  - *Holder of an old invite:* everything, for as long as keys derive from that secret.
- A constant peer ID links a member across rotated keys and networks. Rotating the key moves it to different servers, limiting long-term observation, but an observer seeing the same peer IDs under two keys relinks them. Real unlinkability needs a rotating *DHT* peer ID as well, with the true identity proven after connecting.
- For relay-only records, the published address shows the relay's IP; the storing server still sees the announcer's real IP on the connection.
- Rotation needs clock tolerance: announce and search the adjacent epoch too. An epoch of 24 h or longer fits 48 h validity.
- Anything found is untrusted; peer-to-peer membership proof is mandatory. Avoid revealing the group key to an unproven provider.

### Gaps
- Formal announcement that double hashing was abandoned: not found. Absence from the 2025 spec is the evidence that it is not live.
- "Hydra" nodes: their current status was not verified in a source I opened.

## 8. libp2p rendezvous protocol

### Takeaway
It fits the use case better on paper (namespaces, TTL, signed addresses), but it is client-server and no public, usable deployment was found. Someone must run the rendezvous point.

### Cited Findings
- Protocol `/rendezvous/1.0.0`: peers REGISTER a signed peer record in a namespace at a rendezvous point; others DISCOVER. Default TTL 2 h, max 72 h; suggested caps 1000 registrations per peer, namespace 255 bytes. Working Draft, r3, 2021-07-12. — [spec](https://raw.githubusercontent.com/libp2p/specs/master/rendezvous/README.md)
- rust-libp2p still maintains it (0.19.0 changes on master, TTL and limit fixes). — [CHANGELOG](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/rendezvous/CHANGELOG.md)
- The one hosted service found, `ws-star.discovery.libp2p.io`, belongs to a deprecated, different JavaScript transport and was for demos only. — [js repo, snippet](https://github.com/libp2p/js-libp2p-websocket-star-rendezvous)

| | Amino provider records | Rendezvous |
|---|---|---|
| Who stores | ~20 strangers near the key | one chosen server |
| Entry lifetime | 48 h (addresses 24 h), no delete | 2 h default, 72 h max, can unregister |
| Addresses signed | no | yes |
| Needs a server run by someone | public bootstrap only | yes |

### Inferences
- One reachable group member could act as rendezvous point, but others must still find it first, so it complements rather than replaces a DHT.

### Gaps
- Absence of a public deployment is from searching, not proof.

## 9. Commonly believed versus verified

### Takeaway
Several widely repeated statements are wrong or outdated for December 2026.

### Cited Findings
| Belief | Verified state |
|---|---|
| "You can put any key/value in the IPFS DHT" | False: `/pk` and `/ipns` only ([spec](https://specs.ipfs.tech/routing/kad-dht/)) |
| "You can only announce real CIDs" | False: no content check ([handlers.go](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/handlers.go)) |
| "Provider addresses last 30 min" | Outdated: 24 h ([defaults.go](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/amino/defaults.go)) |
| "Provider records contain only a peer ID" | Addresses are required at announce and served for 24 h (same sources) |
| "Amino has 20-25k servers" | Weekly distinct; about 3k at once ([week 18](https://discuss.ipfs.tech/t/probelabs-notable-ipfs-performance-results-week-18-2026/20107)) |
| "Publishing is slow" / "now sub-second" | Both true: slow by default, sub-second with kubo's optimisation ([ProbeLab](https://probelab.io/blog/optimistic-provide/)) |
| "Double hashing protects the DHT" | Proposal; not in the 2025 spec, and never covered announcers ([forum](https://discuss.ipfs.tech/t/the-ipfs-dht-reader-privacy-upgrade/16279)) |
| "Protocol Labs / Shipyard run the bootstrap nodes" | Shipyard's exit was set for 2026-09-30; IPFS Project with the IPNI/Compass team since October ([blog](https://blog.ipfs.tech/2026-10-new-stewards-public-network-services/)) |

### Inferences
- Technically feasible for groups of 2-20. The deciding test is: a NATed rust client with a relay-only address announces, and a second NATed client on another network finds and dials it. Measure publish time, empty-lookup time and success rate from a home line and a phone hotspot.

### Gaps
- That test was outside this read-only assignment.
