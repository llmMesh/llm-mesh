# M5: peers in the product — design

Date: 2026-12-24. Status: approved by the owner.

Builds on M3 (`2026-12-23-m3-proxy-activity-design.md`), M4
(`2026-12-23-m4-network-foundations-design.md`) and the look settled in
`2026-12-22-ui-remake-design.md`.

What the owner decided for M5: a machine **answers for its networks as soon as it joins one,
with a switch to turn that off**; and requests travel **inside the encrypted connection
between two machines**, one stream each. Everything marked *(my call)* is a proposal the
owner can overrule while reading.

## Intent

You make a network, send the code to a friend, and from then on each of you can use the
model loaded on the other's machine through the address your programs already use. That is
what the app is for; M1 to M4 built the parts. M5 is the first version somebody else can
use with you.

## Goals

- Create, join, invite to and leave a network from the app, with nothing else to set up.
- See who is there: name, model, state, queue, speed, and how the machine is reached.
- A request to your own endpoint that names a model loaded on another member's machine is
  answered by that machine, streamed as if it were local.
- Your own requests come before those of others on your machine.
- One switch stops your machine from answering for others.
- Both ends' Activity page tells what happened, with metadata only.

## Non-goals

- Conversations that stick to one machine, retrying on another machine, spreading load (M6).
- Making another member's machine load a model.
- Carrying a request when no direct connection can be made.
- Removing a member, or a new code for the same network. Removal is a new network.
- Remembering members across restarts of the app.
- Embeddings and other endpoints that do not generate text, on another member's machine.
- Hiding a prompt from the machine that answers it. That is not possible here; it is said.

## Anti-goals

- A member reaching anything but the loaded model: files, settings, the engine's other
  endpoints, the list of your networks.
- A request passed on twice. What comes from a member is answered here or refused.
- A prompt or an answer in a log, a snapshot, a status or an error.
- A network that touches the public internet before the user has joined one.
- An invite code on screen, in a log or in an error when nobody asked for it.

## Constraints

- `libp2p` stays at 0.56.0. **`libp2p-stream` is not used**: it fits (0.4.0-alpha resolves),
  but it opens a stream on a *random* connection to the peer, which can be the relayed one,
  dials by itself when there is none, and drops incoming streams when its one-place channel
  is full. Its job is small, and the node already has behaviours of its own.
- The node closes a member's lesser connection 5 s after a better one is up (M4). Without a
  change that would cut an answer in the middle when, say, a LAN path appears.
- Public relays cut a connection at 2 minutes or 128 KiB.
- The engine takes one request at a time. The phone cannot run the app.
- Ground rules of AGENTS.md: the UI draws snapshots and sends commands; `cargo check`
  clean; nothing about peers is proven by one side alone.

## Approaches considered

1. **HTTP inside a libp2p stream, one stream per request** (chosen by the owner). The code
   that reads the engine's answers, counts tokens and notices a client leaving is written
   for HTTP and is used again on both ends. Cost: that code knows only TCP sockets today and
   has to accept any stream.
2. **Our own messages** (request, piece, end, cancel). Full control, but it writes again
   what HTTP does.
3. **A local port per member.** The proxy hardly changes, but each member opens one more
   port here that must be guarded from other programs and web pages.

## Design

### Parts

```
crates/mesh-net/     + member streams (open, accept), + the peer protocol's shared types
crates/mesh-probe/   + `ask` and `answer`, to stand in for either side in checks
src/network/         new: the networks file, the node's life, peers' statuses
src/proxy/           choosing who answers, asking a peer, answering a peer
src/core/, src/ui/   networks and peers in the snapshot, the Network page
```

The core owns the state as before. A thread watches the node and puts its statuses on the
core's inbox. The proxy's thread runs everything that speaks HTTP, for peers too. The core
gives the proxy a table of who can answer what; the proxy reads it for each request, as it
reads `Serving` today.

### Member streams (`mesh-net`)

- **Open** a stream to a peer that is *verified* in at least one joined network. The node
  uses the best open connection, by M4's order. The caller says whether a relayed one will
  do: yes for a status, no for a request. Opening ends within 5 s, with a stream or with
  one of: not a member, no direct connection, refused, timed out.
- **Accept** streams from verified peers only, each with the peer's id. The two sides do
  not verify each other at the same instant, so a stream from a connected peer that is not
  verified yet waits up to 10 s for that, then is dropped. Waiting ones are bounded per
  peer and in all.
- **A connection that carries a request is not closed for being lesser or extra** until its
  request streams have ended. New streams go to the better one meanwhile. A status stream
  does not hold a connection; it is opened again on the better one.
- Dropping a stream at either end is seen at the other end as an end or an error, at once.
- The protocol is `/mesh-net/http/1`. The node knows nothing of what is inside.

### Peer protocol

HTTP/1.1 on each stream, one request per stream. The types and limits are in `mesh-net`, so
that the app and `mesh-probe` cannot drift apart. Two things can be asked; anything else is
404. This is a router of its own, not the local endpoint's.

**`GET /peer/v1/status`** — an answer that stays open: one JSON object per line, one at
once, one on every change (at most one a second) and one after 15 s without a change.

| Field | Meaning |
|---|---|
| `name` | display name |
| `sharing` | whether this machine answers for others |
| `model` | `null`, or its `name` and whether it is `loading` or `ready`. `null` when not sharing |
| `running`, `waiting` | requests with the engine and in the queue, its owner's included |
| `tokens_per_sec` | the average its Activity page shows, or `null` |

Unknown fields are ignored; a line over 4 KiB or one that is not this ends the stream. A
display name is cut to 64 characters. A model's name is sent whole, because requests are
matched on it; one over 255 characters makes the status invalid. Whatever comes from a member
is shown with control and text-direction characters replaced, as M3 does with the names
clients ask for; a model whose name holds such a character cannot be asked for and counts as
none (added while building). A status older than 45 s is stale. A closed stream is opened again after
2 s, then less often, up to 30 s, and at once on a new connection. After a status nothing more is
read for 1 s, and of what has come by then only the newest counts (added while building).

A status says nothing about networks: a member of one does not learn of the others.

**`POST` on `/v1/chat/completions`, `/v1/completions`, `/v1/responses` and `/v1/messages`** —
as at the local endpoint: body and answer unchanged, streamed. Of the client's headers only
`Content-Type` and `Accept` go along. The asker adds one of its own, `Mesh-Model`: the name,
from the member's status, of the model it chose. That is how a request that names no model can
be answered elsewhere without touching its body, and never by a model swapped in since. Of the
headers of the answer only `Content-Type` and `Retry-After` reach the client (added while
building). The answering side:

1. refuses with 503 `not_sharing` when the switch is off;
2. looks at its *own* engine only: `Mesh-Model` must be there and be the model that is ready,
   and so must the name in the body if there is one; otherwise 404, or 503 while loading;
3. puts the request in its queue, below;
4. passes the engine's answer back, and frees the engine as soon as the stream ends.

### Whose turn it is

One queue per machine, with two lines *(my call: the numbers)*:

- Your own requests: up to 32 waiting, as today.
- Members' requests: up to 16 waiting, at most 4 of them from one member; one more gets
  429. They have places of their own, so they never take yours.

When the engine is free, the oldest of your own goes first, then the oldest of the members'.
**An answer that has started is never interrupted**, so you can wait for a friend's request
to finish. If you keep your machine busy, members wait; accepted.

Bodies from members are at most 16 MiB. All bodies held at once, local ones included, are at
most 256 MiB; beyond that a request gets 503. (This closes a leftover of M3.) Of those, members'
bodies together have at most 128 MiB (added while building). A member's body must be whole
within 120 s of its request's head, whatever its pace (added while building).

A member that takes nothing of an answer although there is some for it may do so for 60 s in all;
then the request is given up, so that a slow reader does not keep the engine. A status stream ends
the same way, and the member opens it again. What a member still sends after its request is thrown
away; after 1 MiB of it, it counts as having left (added while building).

### The switch

*Answer for my networks*: one switch for all networks *(my call)*, on by default, saved. Off:
members see that you do not share, new requests are refused, those waiting get 503, and one
that has started runs to its end. Unloading the model still ends that one, as today. Your
own requests to others work either way.

### Who answers a request

For each request at the local endpoint, on the four paths above:

| Case | Who |
|---|---|
| The model named is ready here | this machine, even if it is busy |
| Otherwise, a member has it | the least busy of those *available* |
| Loading here, and no member has it | 503 `model_loading`, as today |
| Nobody has it | 404 with everything that is served, here and by members |
| No model named, one ready here | this machine |
| No model named, one is loading here | 503 `model_loading`, as today |
| No model named, nothing here | the only model served by members; 400 `model_required` with the list if there are several; 503 `no_model_loaded` if none |

- *Available*: verified, connected directly, sharing, model ready, status not stale. Least
  busy counts running and waiting, plus what this machine has sent it since its last status;
  equal ones by round-trip time.
- Names compare without case. **The same name is taken for the same model**; the app does
  not check that two machines have the same file.
- Any other `POST /v1/…` goes to the local engine only, as today.
- **One try.** If the machine chosen cannot be reached, or goes away before its answer
  starts, the client gets 502 `peer_unreachable`. Its own refusals are passed on. An answer
  that breaks off is cut off, as with the engine. Another machine is tried from M6 on.
- As with the local engine there is no time limit on an answer; a peer that vanishes is
  noticed by the node's pings within about a minute.
- `/v1/models` lists every model that is ready here or available at a member, each once.

### The node's life

- **It runs only while at least one network is joined.** Before that the app contacts
  nobody. It starts when a network is created or joined, and at launch if there are any;
  it stops when the last one is left. (First run too: no question about networks.)
- The identity is `identity.key` in the settings folder, as M4 made it.
- **Two copies of the app must not run on one identity.** The node takes a lock on a file in
  the settings folder; a copy that cannot get it shows "Another copy of this app is using
  your networks" and runs without them.
- If the node cannot start, or ends by itself, the Network page says so with *Retry*. The
  local endpoint and engine carry on.
- A setting, *Ask the router to open a port*, on by default (owner, 2026-12-23).

### Networks on disk

`networks.json` in the settings folder: for each network its name, its invite code and its
place in the list. Written like the settings, through a temporary file, 0600 on Unix. A file
that cannot be used is set aside with a notice, as the settings file is, but replaces no older one
unless nine are there: codes cannot be had again (added while building). At most 8 networks
*(my call)*; each costs lookups on the public network.

In the program, the code goes from the core to the screen in one place only: the snapshot holds
it while the invitation is open, and at no other time. It, and the text typed into Join, are of
types whose debug output hides them.

On disk the code is kept readable: whoever can read your files can read it, like the identity key.
It is a file of its own so that a settings file can be shown to someone without it.

### Screens

The sidebar's first page is now **Network**. Its content depends on what is joined.

**No network yet** — titled "This machine", as today, with one card under the table:

```
┌──────────────────────────────────────────────────────┐
│ Share models with friends                            │
│ Create a network and send its code, or join one.     │
│ [Create network]  [Join network]                     │
└──────────────────────────────────────────────────────┘
```

**In a network:**

```
Friends ▾                      [Join] [Create] [Invite]
┌ Machines online ┐ ┌ Models served ┐ ┌ Requests now ┐
│ 3               │ │ 2             │ │ 1            │
└─────────────────┘ └───────────────┘ └──────────────┘
┌─────────────────────────────────────────────────────┐
│   Name    Model      State       Queue  Speed  Link │
│ ● You     Qwen 2B    Ready       0      41     —    │
│   Answer for my networks                      [on ] │
│ ● Anna    Qwen 9B    Answering   2      18     Direct · 24 ms │
│ ● Marc    —          No model    —      —      Local · 3 ms   │
│ ○ Léa     —          No direct link            —    │
└─────────────────────────────────────────────────────┘
```

- The title is the network's name; with more than one it opens a list to choose from. The
  choice is remembered. Tiles and table are about the network chosen. *Leave network* is in
  the same menu.
- "Requests now" is running and waiting on all its machines, yours included. *(My call: the
  M1 design had "Speed now", which would need a live speed that nobody measures.)*
- Rows: you, then the others by name. Only a peer that has proved membership is ever a row.
  One that goes away stays as *Offline* until the app closes. Two of the same name get the
  end of their id behind it.

| State shown | When |
|---|---|
| Ready / Answering | sharing, model ready / with a request running |
| Loading | its model is loading |
| No model | sharing, nothing loaded |
| Not sharing | its switch is off |
| Connecting | verified, no direct connection yet, none failed |
| No direct link | the hole punch failed the last time the two met; it cannot answer you, nor you it |
| Not responding | connected, its status is stale |
| Offline | no connection, and *No direct link* does not apply |

- A pair without a direct link is mostly not connected at all: the node drops the relay and
  tries again after 30 s, up to 30 minutes. It stays *No direct link* until a later try reaches
  nobody, and is *Offline* from then on. So a machine that was switched off can be shown wrongly
  for up to half an hour; accepted. `mesh-net` has to report how the last try ended, which it
  does not today.
- *No direct link* has a tooltip: "Your routers don't let these two machines connect."
- Under the table, while no other machine has been seen: "Nobody else is here yet. Send the
  code to a friend." or, while the node is looking: "Looking for others. This can take up to
  a minute."; without any connection beyond the members': "No internet connection".
- The engine's and the endpoint's state stay in the sidebar's footer on every page; a
  failure of the engine keeps its reason and *Retry* on every other page, as today, and shows
  them under your own row here.

**Create** asks for a name and goes on to the invitation. **Invite** shows it:

```
Invite to Friends
0400-20G3-0G2G-C1R8-1450-P30D-1R7M-WRRP      [Copy invitation]
Anyone with this code can use the models of every machine in this
network, and any machine that answers can read the question.
To remove someone, create a new network.
```

What is copied is `Friends: 0400-20G3-…`. **Join** takes that text or the bare code, fills
in the name from it, and lets you change it: a network's name is each person's own label and
is never sent. A code that is wrong says how, under the field, in the words of
`InviteError`. Joining one you are in already goes to it. The two sentences about who can use and
read what are shown on Join as well.

**Leave** asks first: "You need the code to come back." It ends what is in flight with those
machines.

**Models** — a model that members serve but this machine lacks is listed under "On your
networks", with who has it. No action: a request that names it is enough.

**Activity** — a column *From* (You, or the member's name) and *Served by* (This machine,
the member's name, or a dash when nobody did). A request sent to a member reads *Waiting*
until its answer starts, since only the other machine knows its place in line. *In flight*
and *Queued* are about this machine's engine, members' requests included; what you have
waiting elsewhere is counted as in flight. The average is of answers given by this machine.
Below 860 px *Served by* goes first, then *From*.

**Settings** — the router switch. The sharing switch is on the Network page alone.

### Trust

| Who | Can | Cannot |
|---|---|---|
| A member | use your loaded model while you share, see the status fields, learn your address | see your networks, files, other people's prompts; load or unload |
| The machine that answers | read the prompt it answers | tell which program sent it |
| Someone without the code | see that your machine is on the IPFS network, delay two members finding each other | open a member stream |

One leak is accepted: the engine reports how much of a prompt it had already processed, so a
member can test whether a given opening was sent to that machine just before.

### Taken from the leftovers of M3 and M4

Because a user would now see them:

- Leaving is told to the members (a message on the member protocol), so that nobody stays
  listed who has left.
- After an unclean restart, the live relayed link is no longer closed in favour of a dead
  direct one; and the wait of about 10 s before the hole punch goes.
- A change of network (Wi-Fi to cable, sleep) is noticed: addresses, reachability and port
  mapping are looked at again, and a lookup starts at once, without the wait of 30 s.
- *Online* no longer counts a connection to a member: a machine with a friend on its LAN and no
  internet says so.
- A lookup asked for while one runs is done after it.
- Incoming connections are capped.
- The texts of `InviteError` are pinned; two copies making the first identity at once end
  with one.
- A client that closes right at the last event reads *Done* with its figures.
- "Served by" tells the truth for rows nobody served.
- `src/proxy/tests.rs` is split.

Left where they are, in `TODO.md`:

- against a hostile machine, before the first public release (M8): ranking announcers, and
  silent peers that hold their places;
- the LAN dial that happens once per proof, and the second held-back punch: rare, and the retry
  schedule recovers from both;
- web pages reaching `GET /v1/models` without an `Origin`: they cannot read the answer;
- why port mapping reads *unavailable* on the owner's router;
- the public DNS question, which is the owner's.

### The probe

- `mesh-probe ask --code … --dir … --model … --prompt …` joins, waits for a member that has
  the model, sends one streamed chat request and prints when the answer began and ended, the
  number of pieces and the text.
- `mesh-probe answer --code … --dir … --model <name>` is a member that says it has that
  model and answers with fixed text, a piece at a time. `--slow` makes it long.

## Left to the builder

- Names of types and files; how the core hands the table to the proxy; how streams are
  handed between the node's runtime and the proxy's.
- Dialogs or cards for Create, Join, Invite and Leave, with what the widget library has. All
  must work by keyboard.
- How "sent since its last status" is counted, and backoff details.
- Column widths, and what else gives way at 760 px, as long as name, model and state stay.

## How it is checked

**Automated** (no test leaves 127.0.0.1). The first needs the app and real nodes in one test,
which `mesh-net` does not allow today: its local test network and its loopback switches are
private to its own tests. An early task puts them behind a cargo feature that only tests turn
on, as `checks` is for the probe.

- Two real nodes, two proxies and two stand-in engines in one test process. A request to A's
  endpoint for B's model comes back byte for byte as B's engine sent it, streamed, and *only
  B's* engine saw it. The rows on both sides say who asked and who served.
- A's client leaves in the middle: B's engine is told to stop within a second, and B's next
  request starts.
- Queue: with a member's request running and others waiting, the owner's later one is next;
  a member's fifth is refused with 429; members at their limit do not take an owner's place.
- Every row of the "who answers" table; least busy of two; a stale, relayed, not-sharing or
  loading one is not chosen.
- The switch: a running answer ends whole, a waiting one gets 503, a new one is refused.
- A peer that is connected but not a member gets no stream. One that becomes a member within
  the 10 s does. A member of network X alone gets nothing after X is left.
- A better link appears during an answer: the answer arrives whole and the lesser link is
  closed afterwards.
- From a peer: a path not on the list, a model not loaded here, and one that only another
  member has are all refused, and nothing is passed on.
- Hostile status: too long, not JSON, a name with direction characters.
- No event, log or debug output contains the code or the prompt; a snapshot holds the code only
  while the invitation is open.
- A request without a model name is answered by a member with its body unchanged, and refused
  if that member has changed models meanwhile.
- A pair that cannot go direct reads *No direct link*, and *Offline* once a try reaches nobody.
- Files: networks survive a restart; a damaged file is set aside; a second copy is told.
- The Network page in each of its states, by its rows and by keyboard, as M1 to M3 did.

**By hand** (Opus runs these; the owner's phone for the last two):

| Check | Set-up | Passes when |
|---|---|---|
| Two apps | two copies here, own settings folders and ports, public network, the real engine in one | the one without a model gets a streamed chat through its own endpoint; both windows show it |
| Switch and leave | the same | the other window follows within seconds |
| Quiet | the same, 10 minutes idle | at most 60 connections each at five minutes; bytes recorded |
| The phone asks | `mesh-probe ask` on mobile data, the app here | a real answer from this PC's model, and a row naming the phone |
| The phone answers | `mesh-probe answer` on mobile data | a chat sent to the endpoint here is answered by the phone; closing the client stops it |

Two apps on one PC do not prove two apps on two PCs. If the owner finds a second PC, or a
friend, the first check is repeated there; otherwise the record says it was not done.
Not checked by anyone so far: Linux, and Windows' firewall switched on.

## After M5

M6 makes a conversation stay with one machine and tries another when one fails; the table of
who can answer, and the single place that picks from it, are what it builds on.
