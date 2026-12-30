# Choose IPFS Amino, keep Mainline ready

**Use the IPFS Amino DHT through rust-libp2p as the one public network in the first release, and upgrade from libp2p 0.55 to 0.57.1.** It lists a group's members under a shared key, gives each member's cryptographic identity, and comes with strangers' relays that can introduce two machines behind home routers. HyperDHT is the only other DHT compared that does all three, and its Rust ports are too young to depend on. Pair it with three things that are not public networks: addresses carried in the invite, a cache of known peers, and local-network discovery (mDNS). Put it behind the planned `Discovery` boundary and make BitTorrent Mainline the named second network, built only if the tests below or field failures call for it. Three weaknesses come with this choice. Amino is small and shrinking, its infrastructure changed hands in October 2026, and rust-libp2p leaves the app to find and keep its own relays. The public relays found are either too limited for minutes-long inference streams or offered for hobby use only, and Tor, which could carry them, is slower and untested here. Some pairs, mostly those involving phone hotspots, will be unreachable in version 1. Nobody has published the success rate for a home-to-hotspot pair, so the choice stays provisional until the six two-machine tests at the end have been run.

**How to read the evidence.** This is desk research dated 23 December 2026; nothing was built or run. In tables, **V** means read in a specification, source code, official documentation or a measurement study. **C** is a claim by a vendor or project about itself. **S** was seen only in a search extract, so it is weaker. **E** is an estimate or reasoning by the researchers or by this report. **U** is unknown. In prose, estimates and claims are named as such. Most pages and source files were read through a summarising tool, so re-check any constant before hard-coding it.

## Amino supplies a member list and an introducer in usable Rust

The app needs two separate services: a place to find members, and a third party to introduce two machines that are both behind routers. Most candidates provide only one, or provide both through one company or a very young library.

| Criterion | IPFS Amino + libp2p | BitTorrent Mainline | iroh (defaults) | HyperDHT | Nostr relays | Tor onion (arti) |
|---|---|---|---|---|---|---|
| **1. Stored for us** | Provider record under any hash key: peer ID and addresses (V) | IPv4 and port; or a signed value up to 1000 bytes (V) | Signed address record per known endpoint, not per group (V) | Public key under a 32-byte topic; small values (V) | Encrypted event; latest one kept (V) | Service descriptor (S) |
| **How long** | 48 h, addresses 24 h (V) | Peers about 30–45 min in two clients read; values may expire at 2 h (V) | Republished every 5 min (V) | 20 min announces, 48 h values (V) | Set by each relay; short-lived events up to 5 min in one sample config (V) | 3 h default (S) |
| **2. Lookup** | About 0.3 s from AWS (V); home U | 1–20 s in a 2019 paper (V); current U | About 1 s (E) | Seconds (E) | 1–3 s (E) | Tens of seconds cold (E) |
| **Announce** | 10–20 s typical, tail over 1 min (V); home U | A lookup plus one round trip (E) | U | U | Same as lookup (E) | U |
| **3. Bootstrap** | IPFS Project, best effort (V) | 4–5 hosts, 3–4 separate parties (V, partly inferred) | One company, n0 (V) | 3 hosts on one domain, operator unstated (V) | List shipped in the app (E) | Tor directory authorities (E) |
| **4. NAT help** | Public relays introduce; relayed data stops at 2 min or 128 KiB (V) | Reports your external address; no introducer (V) | Introducer, hole punching and data relay (V) | DHT nodes introduce; handles one symmetric side (V) | Message channel only (E) | Not needed (E) |
| **5. Observer sees** | About 20 nodes see key, peer IDs, addresses | Same with IPs; signed values can be encrypted | n0 relays see IDs, IPs, volumes (V) | Topic hash, public keys, IPs (E) | IPs sharing a key, timing (E) | Tor use, not membership (E) |
| **6. Rules** | No policy for or against found | None found; per-IP limits in clients | "Development and hobby use only" (V) | None found | Per relay, can change without notice | Not checked (U) |
| **7. Rust** | 0.57.1, two listed maintainers (V) | `mainline` 8.0.1, no C code (V) | 1.7.0, stable since June (V) | Port first published April 2026 (V) | SDK labelled alpha (V) | 0.49, monthly releases (V) |
| **8. Value as a second network** | It is the first choice | Best second DHT | A replacement, not an addition | Low, also UDP | Most different failure modes | Possible last-resort transport |

Amino accepts what the app wants to store. Servers check that the key is short and, in some implementations, that it is a valid multihash; **they never check that content exists** ([go handlers](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/handlers.go), [js handler](https://raw.githubusercontent.com/libp2p/js-libp2p/main/packages/kad-dht/src/rpc/handlers/add-provider.ts)). A sha2-256 multihash derived from the invite secret should therefore pass everywhere. Arbitrary values must be rejected: only `/pk/` and `/ipns/` records are allowed ([IPFS spec](https://specs.ipfs.tech/routing/kad-dht/)). That confirms the suspicion in PLAN.md and rules out the old approach in `presence.rs`.

The pattern has precedents. EdgeVPN announces on the public IPFS DHT under a string rotated from a shared secret ([source](https://raw.githubusercontent.com/mudler/edgevpn/master/pkg/discovery/dht.go)). Peer Copy does the same with 5-minute slots plus mDNS, although its authors reported in 2023 that lookups "can lie in the order of minutes" ([paper](https://arxiv.org/pdf/2305.02049)).

Mainline is the stronger network by size. An October 2026 crawl, which its author calls very early stage, got answers from **3.79 million nodes** ([issue 129](https://github.com/pubky/mainline/issues/129)); one Amino crawl reached **2,866 servers** on 30 November 2026, a figure seen in a search summary ([topology page](https://probelab.io/ipfs/topology/)). But Mainline's simple announce carries only an address and port, with no identity ([iroh blog](https://www.iroh.computer/blog/iroh-content-discovery)). Its signed values can hold an encrypted identity ([BEP 44](https://www.bittorrent.org/beps/bep_0044.html)), but each sits under its own key. This report's reading is that a group would need numbered slots and a rule for collisions, which Amino's provider list gives for free.

The rest fall short for specific reasons:

- **iroh** is the most finished Rust stack and claims roughly 9 in 10 connections go direct ([FAQ](https://docs.iroh.computer/about/faq)), a vendor figure with no published method. Its public relays belong to one company, carry no uptime guarantee and are "suitable for development and hobby use only" ([relay terms](https://docs.iroh.computer/iroh-services/relays/public)). It also looks up a known endpoint, not a group ([docs](https://docs.iroh.computer/llms-full.txt)).
- **HyperDHT** has the best relay-free hole punching found. Its most complete Rust port, `peeroxide`, had a bug until November 2026 that made every Node.js connection to a firewalled Rust server time out ([changelog](https://raw.githubusercontent.com/Rightbracket/peeroxide/main/peeroxide/CHANGELOG.md)).
- **Nostr** relays are run by many parties and are reached over ordinary outbound WebSockets, but give no NAT help beyond passing messages. Of 712 relays studied in 2023, 20% were down more than 40% of the time (S, [study](https://arxiv.org/html/2402.05709v2)).
- **Tor** needs no hole punching. Median onion round trips in late 2026 were roughly 170–750 depending on location, in what the researcher assumed were milliseconds ([Tor Metrics](https://metrics.torproject.org/onionperf-latencies.csv?start=2026-11-01&end=2026-12-20&server=onion)). The researchers disagreed on whether that suits token streaming.
- **Veilid** changed its bootstrap method in December 2026 so that servers must upgrade before clients ([changelog](https://gitlab.com/veilid/veilid/-/raw/main/CHANGELOG.md)). Revisit it later.
- **Not suitable now:** I2P's embeddable Rust router had only 5,556 downloads ([crates.io](https://crates.io/api/v1/crates/emissary-core)). Public torrent trackers return addresses with no privacy. No public libp2p rendezvous servers were found. MQTT test brokers, Waku, Tox, GNUnet, Yggdrasil and Matrix failed on guarantees, stale Rust support or fit.

## Lookups look fast, but nobody measured from home

ProbeLab reports an average Amino lookup of **just over 0.3 s** for May and June 2026 ([week 29 results](https://discuss.ipfs.tech/t/probelab-s-notable-ipfs-performance-results-week-29-2026/20276)). Those probes run in four AWS regions and count only successful operations ([method](https://probelab.io/ipfs/dht/), [Amino page](https://probelab.io/ipfs/amino)). A lookup for a group where nobody is online must exhaust the search, so it will be slower; no figure exists.

Announcing is the slow step. Before optimisation, European publishes had a median near 20 s and about 95% finished within 60 s; kubo's newer method cut the average to about 1 s ([ProbeLab](https://probelab.io/blog/optimistic-provide/)). The rust-libp2p code read does not appear to use that method, so **plan for tens of seconds, in the background** (E). Joining from cold took 11–22 s to reach 100 peers in the Go implementation and about 2 s with a saved routing table ([v0.43.0 notes](https://github.com/libp2p/go-libp2p-kad-dht/releases/tag/v0.43.0)).

Mainline evidence is older and wider: 1 to 20 s for stock Transmission in 2019 ([VPN0 paper](https://arxiv.org/pdf/1910.00159)), against a median under 200 ms for tuned research clients in 2011 (S, [KTH thesis](https://people.kth.se/~rauljc/lic/111101-jimenez2011licentiate-A4.pdf)). It also needs more upkeep. libtorrent drops an announced peer after 45 minutes ([source](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/kademlia/dht_storage.cpp)), so the researchers advise re-announcing every 15 to 25 minutes, where Amino records last 48 hours and their addresses 24 ([Amino constants](https://raw.githubusercontent.com/libp2p/go-libp2p-kad-dht/master/amino/defaults.go)).

Amino's long life has a downside: no delete exists, so a departed member stays listed for up to two days. The interface should show "searching", try cached addresses first and accept results as they arrive.

## Hotspots, more than the DHT, decide who connects

The best independent study covers 4.4 million libp2p attempts and found hole punching succeeds **70% ± 7.1%** of the time, once a relay reservation and address discovery have worked. Those earlier steps fail in about 29% of attempts ([IMC 2026 paper](https://arxiv.org/pdf/2604.12484), data from December 2022). Multiplying the two gives roughly 50% from cold start for random IPFS peers. That is the researcher's arithmetic, not a result in the paper.

| Pair | Evidence | Expected with simple punching |
|---|---|---|
| Home to home | 82.9% for port-restricted routers ([ProbeLab, Aug 2026](https://probelab.io/blog/can-libp2p-punch-through-nats/)) | 80–90% (E) |
| Home to hotspot | About 40% of cellular networks with carrier NAT were symmetric in [2016](https://ar5iv.labs.arxiv.org/html/1605.05606); nothing newer found | 50–70%, set by the carrier (E) |
| Hotspot to hotspot | Tailscale says two phones on different carriers "often" need a relay ([2025](https://tailscale.com/blog/nat-traversal-improvements-pt-1)) | Low to moderate (E) |

A symmetric NAT uses a different external port for every destination, which defeats simple punching. ProbeLab measured 39.7% success for that class, but its authors doubt the figure. HyperDHT has a documented technique for one symmetric side, sending up to 1,750 probes over about 35 s ([source](https://raw.githubusercontent.com/holepunchto/hyperdht/main/lib/holepuncher.js)); libp2p has none today. IPv6 is the cheapest improvement, because it removes port translation. Always offer IPv6 addresses.

Public IPFS relays cut a relayed connection after **2 minutes or 128 KiB in each direction** ([kubo reference](https://raw.githubusercontent.com/ipfs/kubo/master/docs/config.md)). They can introduce two peers and cannot carry inference. This matches the rule already in PLAN.md: report "unreachable" when punching fails, and let a reachable friend relay in a later release.

**What libp2p leaves the app to build is the largest engineering cost of this recommendation.** An upstream pull request to find relays automatically has been open since September 2025 and was still unmerged on 23 December 2026 ([PR 6156](https://github.com/libp2p/rust-libp2p/pull/6156), checked for this report). The app must therefore find relays among IPFS nodes, hold two or three reservations, renew them and replace dead ones. It also needs a keepalive every 15–20 s (E), because 74% of the NATs in the 2016 study dropped idle mappings within a minute, and a model can stay silent that long while reading a prompt.

Relays and announcing are also linked. Go and JavaScript servers drop an announce that carries no address, and a Rust client sends only confirmed external addresses ([kad source](https://raw.githubusercontent.com/libp2p/rust-libp2p/master/protocols/kad/src/behaviour.rs)). A machine behind a router must get its relay reservation first. If it does not, **the announce is dropped and the app is never told**, because this message has no reply. The code should also pin Kademlia to client mode; otherwise a confirmed relay address switches it to server mode.

## Strangers can see a group exists, but not enter it

On Amino, the roughly 20 servers nearest the key see the opaque key, each member's peer ID and addresses, and the timing. Anyone who learns the key can ask for the same list. Encryption of provider records was proposed in 2023, but hiding the announcer "has not been a design goal" ([forum post](https://discuss.ipfs.tech/t/the-ipfs-dht-reader-privacy-upgrade/16279)), and the current spec contains neither.

Four measures limit this, all of them design advice rather than tested results. Derive the public key from the invite secret with a separate derivation from the membership proof, as PLAN.md already specifies. Rotate it daily and also search the neighbouring day. Use a DHT identity that rotates with it, and prove the lasting identity only after connecting. Treat every result as untrusted, since anyone who sees the key can add false entries. An old invite still finds the group until the secret changes.

Mainline exposes IP addresses in the same way, and nodes can hand out samples of the keys they store ([BEP 51](https://www.bittorrent.org/beps/bep_0051.html)). Encrypted signed values hide the content but not the publisher's IP from the storing nodes. Its particular cost is reputation. The traffic is unencrypted and recognisable as BitTorrent, a security rule exists to detect it (S, [Suricata issue](https://redmine.openinfosecfoundation.org/issues/1534?tab=notes)), and some campuses block BitTorrent (S, [Denison](https://denison.edu/node/12363)). No case was found of a non-torrent app's users being flagged for DHT use alone.

**No rule permits or forbids this use of Amino.** The IPFS docs call the bootstrap nodes "best-effort" and not meant for production ([public utilities](https://docs.ipfs.tech/concepts/public-utilities/)). The known case of harm came from another project's many unreachable *servers* joining by accident ([incident report](https://discuss.ipfs.tech/t/incident-report-increased-latency-on-the-amino-dht/17338)); a client announcing one or two keys does not repeat it. A question on the IPFS forum would settle the policy point cheaply. Mainline clients set technical limits instead: libtorrent ignores a source for 5 minutes after 50 messages in 10 s ([source](https://raw.githubusercontent.com/arvidn/libtorrent/RC_2_0/src/kademlia/dos_blocker.cpp)).

## The Rust choice is workable, with 0.55 out of date

| Library | Latest release | Crates, Windows / Linux (E) | Main concern |
|---|---|---|---|
| libp2p with QUIC, AutoNAT, UPnP | 0.57.1, Oct 2026 | 262 / 253 | Two maintainers; open DHT bugs |
| mainline | 8.0.1, Sept 2026 | 48 / 49 | IPv4 peers only; two breaking releases in 2026 |
| iroh | 1.7.0, Dec 2026 | 256 / 244 | Open Windows bug that loses replies, with a workaround ([#4708](https://github.com/n0-computer/iroh/issues/4708)) |
| peeroxide-dht | 1.8.3, Nov 2026 | 63 / 63 | Months old, few users |
| nostr-sdk | 0.45.7, Nov 2026 | 137 / 135 | Alpha; seven releases withdrawn |
| arti with onion services | 0.49.0, Dec 2026 | 417 / 408 | Size; Windows support unconfirmed |

Release data comes from crates.io (for example [libp2p](https://crates.io/api/v1/crates/libp2p), [mainline](https://crates.io/api/v1/crates/mainline), [iroh](https://crates.io/api/v1/crates/iroh)). Crate counts are the researcher's calculation from the package index. Binary size and build time were not measured.

The app's libp2p 0.55 dates from January 2025 and is two breaking releases behind. The later QUIC crate fixed a flaw that let a remote peer crash a listener ([CVE-2026-61544](https://osv.dev/vulnerability/CVE-2026-61544)), so do not enable QUIC on the old version. Adding QUIC also brings in a second C cryptography library, which on Windows needs a C compiler and either NASM or prebuilt objects ([aws-lc-rs docs](https://aws.github.io/aws-lc-rs/requirements/windows.html)).

Several DHT bugs remain open upstream. `start_providing` can report success without saving the app's own record for republishing ([#6881](https://github.com/libp2p/rust-libp2p/issues/6881)), and lookups sometimes end with no closest peers ([#5418](https://github.com/libp2p/rust-libp2p/issues/5418)). Project activity is thin: 67 of the last 100 commits came from a dependency bot ([commits](https://github.com/libp2p/rust-libp2p/commits/master)).

On Windows, any program that listens can trigger the firewall prompt. For a non-administrator, **block rules are created whichever button they press** ([Microsoft](https://learn.microsoft.com/en-us/windows/security/operating-system-security/network-security/windows-firewall/rules)). Whether that also breaks hole-punched replies is unknown, and it matters for an app that runs unprivileged.

## A second network adds resilience, not reach

**Two public networks at once are not worth their cost in the first release.** No application running two public DHTs side by side with reported results was found, and no measurement of the gain exists. The researchers put the added dependency cost of Mainline at only about 13 crates beside libp2p. The real cost is a second announce schedule, a second place where the group is visible, and a doubled test matrix.

The benefit is also partial. In this design, introductions depend on relays found among IPFS nodes. If the IPFS network failed, Mainline would still find members, but two machines behind routers would lose their introducer unless the app built its own punching or a friend stepped in. If a network blocks all UDP, which 2016 studies put at 3–5% of networks ([RFC 9308](https://www.rfc-editor.org/rfc/rfc9308.html)), Mainline fails as well, while Amino works over TCP.

Mainline does protect against losing Amino's stewards, and that risk is real. Shipyard, which ran the IPFS bootstrap nodes, announced on 24 August 2026 that it would stop on 30 September ([Runtime Wire](https://runtimewire.com/article/ipfs-maintainer-shipyard-winds-down-protocol-labs-funding)). The IPFS Project took over on 14 October without stating how long funding lasts ([IPFS blog](https://blog.ipfs.tech/2026-10-new-stewards-public-network-services/)). The bootstrap nodes were up on 23 December ([ProbeLab](https://probelab.io/ipfs/bootstrappers/)). Mainline's default entry points sit under four independent domains ([source](https://github.com/pubky/mainline/blob/main/src/rpc.rs)).

Cheaper protection comes first. A node needs the address of only one participant to join, so saved peers and a few addresses inside the invite cover most of a bootstrap outage. mDNS covers friends on the same home network.

## Recommendation: build one, test two, defer the rest

| Decision | Choice |
|---|---|
| **Primary** | Amino DHT in client mode, rust-libp2p 0.57.1, QUIC and TCP, UPnP, AutoNAT, app-managed relays, DCUtR hole punching |
| **Pair with now** | Inviter's identity, addresses and a few good DHT peers in the invite; cached peers; mDNS |
| **Named second network** | Mainline signed values holding an encrypted peer ID and addresses. Test it now; ship it only on a trigger below |
| **Fallback if Amino fails its tests** | iroh for transport with Mainline for lookup, after the owner accepts n0's relay terms or arranges other relays |
| **Defer** | Relaying through a friend (first in line), probing for symmetric NATs, Nostr as a path for UDP-blocked networks, Tor as last-resort transport |
| **Watch** | `peeroxide` in 6–12 months; Veilid once its upgrades stop breaking clients |

Ship Mainline if any of these happens: Amino lookups fail in the field while UDP works, the IPFS Project announces an end to the bootstrap nodes, or crawls show the server count falling well below today's level.

The strongest argument against this recommendation is iroh. It needs far less networking code, and its relays would carry a hotspot user's stream when punching fails, which this design cannot do. If you see the app as a hobby project and accept one company's free tier, iroh is the faster route to a working product. It ranks second here because the plan asks for public infrastructure with no single operator, and n0's own terms advise against wider use.

### Main risks

| Risk | Why it matters | Mitigation |
|---|---|---|
| Hotspot pairs cannot connect | This is M4's acceptance test, and the carrier decides the result | Test several carriers; IPv6; clear "unreachable" message naming each side's NAT type |
| IPFS stewardship or size declines | New installs lose entry points, and relays shrink too | Configurable bootstrap list, cached peers, Mainline kept ready |
| Announces fail silently | Members look offline for no visible reason | Announce only after a relay reservation; read the record back; report "could not look" separately from "nobody found" |
| Relay upkeep in Rust proves hard | It is unwritten code on the critical path | Prototype it first; it is test 2 |
| Windows firewall blocks replies | Standard users cannot undo the block rule | Test 5; installer option to add a rule |

### Six tests before the choice is final

Use two machines on separate networks: a home line and a phone hotspot. The pass marks are proposals from this report, not figures from the research.

| # | Test | Record | Proposed pass mark |
|---|---|---|---|
| 1 | **Find each other on Amino.** Both run Rust clients behind NAT with relay-only addresses, starting from the invite secret alone. 20 cold and 20 warm runs, plus lookups when nobody is online | Announce time, lookup time, empty-lookup time, failures | 19 of 20 warm runs within 30 s |
| 2 | **Get and keep relays.** Find public relays, hold two reservations for 24 h | Time to first reservation, nodes tried, losses, recovery time | First reservation within 60 s; never without one for over 2 min |
| 3 | **Punch and hold.** Home to home and home to hotspot, on at least three carriers. Then a 10-minute stream with 90 s of silence. Run iroh on the same pairs as a control | NAT type per side, IPv6 or IPv4, direct or not, drops | Home to home mostly direct; hotspot results recorded per carrier for the owner to judge |
| 4 | **Same lines, Mainline.** Write and read encrypted signed values | Time, number of nodes that acknowledged, success rate | Sets whether Mainline is a usable second network |
| 5 | **Clean Windows 10 and 11, standard user, plus Linux.** Launch, dismiss the firewall prompt, repeat test 3 | Whether a prompt appears; whether replies still arrive | Punching works after the prompt is dismissed |
| 6 | **Remove the bootstrap nodes.** Block their names; try a returning user and a new user holding an invite. Repeat with all UDP blocked | Time to join, failures | Both users join from cached or invited peers |

Run tests 1 to 3 first, because they can overturn the primary choice. If test 1 or 2 fails for reasons in the network or library, move to the iroh fallback. If only the hotspot half of test 3 fails and iroh connects only by relaying, changing the DHT will not help, and the work should go to relaying through a friend.

## Conclusion

The question began as "which DHT?", but the research moves the difficulty elsewhere. Several networks can store a small group's addresses. Few can introduce two machines behind routers, and of the independently run ones only Tor could carry a long inference stream, at a speed nobody here has tested. The decision that shapes what users experience is what happens when punching fails, so relaying through a friend deserves an earlier place in the plan than "later, not scheduled".

Keeping discovery behind one boundary makes the DHT itself a cheap decision to reverse. The transport is not cheap to reverse, because identity, relays and hole punching all follow from it. Running iroh as the control in test 3 is therefore the most valuable part of the test plan: it is the one moment when switching still costs little.
