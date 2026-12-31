# Three machines, two of them behind a VPN, 2026-12-31

Two Linux machines that go out through Mullvad, each through a server of its own, and a Windows PC on the home line, with the
published 0.5.0: first the server, then the app with a window. **All three pairs met and connected directly, in every run, and every
request was answered whole.** A relay was only used to agree on the direct link.

- **Programs:** the archives of the release `v0.5.0`, their SHA-256 checked, on all three machines.
- **A and B:** virtual machines with Ubuntu 26.10 (GNOME on Wayland), copies of one another with their own machine id, name and
  network card. A went out in Paris, B in Zurich, through two companies' data centres.
- **PC:** Windows 10, home line, not through Mullvad. A copy of the programs of its own, with its own settings.
- **Engine:** a small stand-in for llama.cpp on each machine, with one model named after it: 20 words in 2 s, streamed. So an answer
  says which machine it comes from.
- **Mullvad:** its WireGuard servers, set up in Ubuntu's NetworkManager with IPv4 and IPv6. Not Mullvad's own app.

## Closed off from the home network

A and B ran on one host in the home network. Had they met there, the runs would prove nothing. A firewall in each let out only
the packets to its Mullvad server, DHCP, and SSH answers to the PC. Seen before the runs:

| Check | A | B |
|---|---|---|
| Public address | Mullvad's | Mullvad's, another one |
| The PC, the other machine, the router, the host: ping and five TCP ports each | nothing | nothing |
| The other machine at its address inside Mullvad | nothing | nothing |
| Multicast, IPv4 and IPv6 | refused | refused |
| Tunnel taken down | no connection, IPv4 or IPv6 | the same |

The three public addresses differ. In the captures of all six runs there is no packet to the home address of the PC or of the other
machine.

**The three NATs are of the kind that can be passed:** asked from one port, four or five STUN servers saw the same port, the
one it had inside, on all three lines and over IPv6 as well. A call that is not expected does not get through
Mullvad: the first tries of B at A's address never arrived at A.

## Results

Every run began with new settings, new identities and a new network. One machine made the network and the other two
joined with its invitation at about the same moment. The times are seconds from joining until the other machine is *ready*, as
seen from both ends; those of the app are good to about a second.

| Run | Made by | A – B | A – PC | B – PC | Requests whole |
|---|---|---|---|---|---|
| Server 1 | A | not timed | 0.7 (PC's side) | 6.9 (PC's side) | 6 of 6 |
| Server 2 | B | 1.7 / 1.8 | 7.3 / 7.1 | 1.3 / 1.0 | 6 of 6 |
| Server 3 | PC | 5.7 / 5.7 | 1.4 / 1.3 | 1.4 / 1.3 | 6 of 6 |
| Server 4, *router port* off on all three | A | 1.3 / 1.4 | 0.5 / 0.5 | 7.3 / 7.3 | 6 of 6 |
| App 1 | A | 0.7 / 0.8 | 0.1 / 0.1 | 4.5 / 4.5 | 6 of 6 |
| App 2 | B | 0.6 / 0.7 | 3.2 / 3.2 | 0.2 / 0.2 | 6 of 6 |

- **With the invitation:** about 0.1 to 2 s, for it says where its maker is.
- **Without:** the two that joined know nothing of each other and find each other through the DHT: 3 to 7 s.
- **Six requests** are one in each direction of each pair. The answer always named the machine that was asked for. In run 4 the
  script ended before B's two were noted; all six were asked again half a minute later, and those count.
- **Relay, then direct:** in both runs of the app the window of B showed the PC as *Connecting · Relayed*, and *Direct* in the next
  picture, about a second later. Pictures came too seldom to catch it for every pair. The server
  shows *connecting* for 0.2 to 0.5 s. No pair stayed on the relay, and none was seen to go back to it.
- **Really direct:** the captures inside the two tunnels show the packets go between the public addresses of the two ends, over
  QUIC. A and B sent each other their first packets within a few milliseconds, as a hole punch does.
- **IPv4 or IPv6:** both are tried at once and either can win. Of the 18 links 14 ended on IPv4 and 4 on IPv6.
- **The PC's port:** the router showed no port opened for the PC while the app ran, and switching *router port* off changed nothing. So
  the PC was reached by a hole punch as well.
- **How long a message takes there and back,** in the windows: A – B about 50 ms, A – PC 7 to 22 ms, B – PC about 45 ms.
- **Five minutes with no request,** after app 2: nobody was lost for a moment, all links still direct, and all six
  requests answered again.

## Seen on the way

- The app's texts have no name for accessibility: a screen reader finds the buttons, but not a machine, its state or its link. This was
  known from `reports/Update checks.md`.

## Not checked

- What the PC's own window says about the links: no pictures are taken on that PC. Its side was read from its endpoint and its
  requests.
- Mullvad's own app, with its settings (multihop, obfuscation, DAITA), and other VPNs.
- Two machines behind the *same* Mullvad server.
- A NAT that gives each destination another port, a line without UDP, and two real homes. All three NATs here were easy ones.
- A tunnel that drops or changes its server while the app runs.
- Real engines, long answers and many requests.
