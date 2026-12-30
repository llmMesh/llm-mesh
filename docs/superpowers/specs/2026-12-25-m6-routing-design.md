# M6: routing — design

Date: 2026-12-25. Status: approved by the owner.

Builds on M5 (`2026-12-24-m5-peers-design.md`), whose table of who answers a request it
extends, and on M3 (`2026-12-23-m3-proxy-activity-design.md`).

What the owner decided for M6: **this machine remembers which member has a conversation**;
and whether a request may leave a machine that has the model but is busy is **a setting, off
at first**. Everything marked *(my call)* is a proposal the owner can overrule while reading.

## Intent

With M5 each request goes to the least busy member that has the model, and is tried once. A
conversation can so change machines at every message, and each new machine has to read all of
it again; and a member that is switched off costs an error. M6 makes several machines with the
same model feel like one: a conversation stays where it is known, and another machine steps in
when one fails.

Measured on 2026-12-25 with the owner's engine and `Qwen3.5-2B-Q4_K_M`, a conversation of about
1,360 tokens: 6.64 s to the first piece on a machine that does not know it, 0.24 s for the next
message on the one that does.

## Goals

- A conversation stays with one member for as long as it goes on and that member can answer.
- A request whose machine fails or refuses before its answer begins goes to another one, and
  the client notices nothing but time.
- New conversations still go to whoever is least busy.
- With the setting on, a machine that is busy lets a free member answer its owner's request.
- The Activity page names the machine that answered, and those that got the request before it.

## Non-goals

- Going on with an answer that broke off. What the client has got cannot be taken back.
- Moving a request that already waits at a member, or in this machine's own queue.
- A time limit on a member that is connected and slow. Reading a long prompt can take minutes.
- Preferring fast machines. Speed is known (M5's status), but how to weigh it against a queue is
  a question of its own.
- Helping when this machine's *own* engine fails during a request: 502, as today.
- Remembering conversations across a restart of the app.
- Any change to what machines say to each other: a member with M5 works with one with M6.

## Anti-goals

- A request passed on twice. What comes from a member is answered here or refused, as in M5;
  the setting does not apply to it.
- A request sent to a member although the setting is off and this machine has the model.
- Text of a conversation, or its fingerprint, in a log, a snapshot, an event or a status.
- A request refused, or changed, because its conversation could not be recognised.

## Constraints

- The engine sends its `200` and headers at once and the first piece only when it has read the
  prompt (measured: 0.00 s and 6.64 s). The status alone says nothing about whether a machine
  will answer.
- While it reads a long prompt the engine sends a comment line every 30 s
  (`--sse-ping-interval`), which keeps clients from giving up.
- A member that vanishes without a word is noticed by the node's pings, within about a minute.
- Statuses come on each change and at least every 15 s; one older than 45 s is stale.
- Bodies count towards the proxy's memory limits for as long as they are kept.

## Approaches considered

1. **This machine remembers** (chosen by the owner): a small table in memory, from the
   conversation to the member that has it. It sees who is busy, and nothing changes between
   machines. Cost: closing the app loses the table; a fixed order among equals makes up for most
   of that.
2. **A computation alone** (rendezvous hashing). Nothing to keep, but it does not see who is
   busy, so conversations pile up on one member while another is idle.
3. **Members say which conversations they have.** The most exact, but every member would see
   traces of the others' conversations, and the protocol would change.

## Design

### Recognising a conversation

From the parsed body of a request of this machine's own, on the four generation paths:

| Path | What the fingerprint is made of |
|---|---|
| `/v1/chat/completions` | `messages`, up to and including the first whose role is `user` |
| `/v1/messages` | `system`, then `messages` in the same way |
| `/v1/responses` | `instructions`, then `input`: its text, or its items up to and including the first whose role is `user` |
| `/v1/completions` | the first 1,024 characters of `prompt`, if it is a text at least that long |

- The model's name, compared as everywhere (trimmed, without case), is part of it. If the
  request names none, it is the name of the model that was chosen.
- Of a message only its role and its content count. A content that is a text is the same as a
  list with that one text. Of any other part of a content (a picture) its JSON counts, without a
  field `cache_control`. All other fields are left out: some clients move that mark from message
  to message. A message before the first user's may have no content, or `null`, as one of the
  assistant's that only calls tools: then its role counts.
- `tools` is left out *(my call; the plan had it in)*: if they change, the machine has to read
  everything again anyway, and changing the member as well gains nothing.
- It is SHA-256 over these, each with its length in front, so that two different beginnings
  cannot run together.
- **Anything unexpected means: no fingerprint.** No `user` message, a first one without content,
  another shape, a short `prompt`. Such a request is served like any other; it is just not remembered.
- Two conversations that begin with the same words count as one. That is right: what the
  machine knows of the one helps with the other.

### What is remembered

- A table from fingerprint to member, with the time it was last used. In memory only.
- An entry is written when a member's answer begins with a status of success. It is renewed when
  that answer ends, so a long answer does not use up its time.
- It is forgotten 10 minutes after its last use. At most 1,000 entries; the oldest goes first
  *(my call)*.
- When a member fails or refuses a request, or its answer breaks off, *this conversation's* entry is
  removed. Other conversations with that member keep theirs.
- An entry stays while its member cannot be asked for a moment. If another member answers meanwhile,
  the conversation is that one's from then on.

### Who answers

M5's table stays, except for the two rows in bold. *Available* is as in M5: verified, connected
directly, sharing, model ready, status not stale. *Load* is running plus waiting plus what this
machine has sent it since its last status.

| Case | Who |
|---|---|
| The model is ready here, and the setting is off or this machine is free | this machine |
| **It is ready here, this machine is busy, the setting is on** | a member with that model, a load of 0 and no recent failure, in the order below; if there is none, this machine's queue |
| **It is not ready here, and members have it** | see below |
| Everything else | as in M5 |

Among members, for a request that has a fingerprint:

1. The one remembered, if it is available, unless its load is 2 or more above that of the least
   loaded that has not failed a short while ago *(my call, after the final review: with "2 or more
   and another has 0", six requests at once with one opening went 5 to 1; now 4 to 2)*.
2. Otherwise the one with the least load.
3. Among equals, a fixed order: the highest SHA-256 of fingerprint and peer id. The same
   conversation finds the same member again after a restart, and different ones spread.

A request without a fingerprint goes by load and then round-trip time, as in M5.

- **The model is settled once.** A request that names none keeps the model of its first choice for all
  tries.
- A body over 16 MiB is never sent to a member (M5). With the setting on it waits here; if the model
  is not here, it is refused with 413 as today.
- *Busy* means that this machine's engine has a request or one is waiting, whoever's it is.
- With the setting on, a conversation **comes home**: as soon as this machine is free, the next
  message is answered here, though a member knows the conversation *(my call: text leaves only
  when it saves waiting)*.
- The setting applies to a request without a model name too, if this machine has a model.

### When a machine fails

An answer has **begun** when the first bytes of its body have come, whatever they are. Until then
the proxy keeps the member's status and headers to itself. *(So the client gets the headers later
than today, together with the first piece.)*

| Before the answer has begun | Then |
|---|---|
| No stream, or it ends or breaks | the next machine |
| 404, 429 or 503 | the next machine |
| Any other 5xx | the next machine; but if the member asked just before gave the same status, nobody else is asked, see below *(my call, after the final review)* |
| Any other status: a success, or a 4xx about the request itself | passed on to the client; not a 4xx of a request that has a place in the queue here, see below |

- A success whose body ends without a byte is passed on as it is: it is an answer.
- **The next machine** is found by the same rules, among those that have not been tried, with things
  as they are by then. This machine counts too, if its engine has become ready meanwhile.
- **At most three members are tried** for a request, whether they could be reached or not.
- When nobody is left to try, the client gets the last refusal that a member gave, with its
  `Retry-After`; if none gave one, 502 `peer_unreachable`. A refusal is not kept, nor waited for, while
  the request has a place in the queue here and the model is still here: the answer comes from here then.
- **A request that leaves because of the setting keeps its place in the queue here.** It enters the
  queue first, and is refused with 429 if that is full, as today. While members are tried, others pass
  it; it is not counted as waiting. If the tries fail, it is next in the order in which it came. So
  the setting never makes a request fail that would have been answered here. It can make one slower:
  a member that vanishes without a word is noticed only after about a minute, and the member's own
  requests go before ours, so if its user starts working just then, ours waits there for as long as
  that lasts and does not come back *(both accepted for M6; my call)*.
  It also comes home, at once and without another member being asked, on a status that is neither a
  success nor one of 404, 429 and 5xx, as long as the model is still here: this machine's own answer
  is the one that counts, and its engine may take what a member's does not *(my call)*.
- **The same 5xx twice is about the request** *(my call, after the final review: the engine answers
  500 also to a picture that it cannot read, a bad JSON schema or a chat without a user message; such
  a request went to three members and marked each as failed)*. So a 5xx other than 503 is only a
  suspicion against the member, and what the next one does settles it:
  - the next one gives the same status: the request is the cause. Nobody else is asked, and neither
    has failed. The request comes home if it has a place in the queue here and the model is still
    here; else the client gets that refusal, as when nobody is left;
  - it does anything else, or nobody else is asked: the member has failed. If what the next one gives
    is another such 5xx, that is a suspicion against that one;
  - the client leaves before that: the member has not failed.

  The conversation's entry is removed in each case.
- **A member that failed comes last** for all requests for 30 s *(my call)*: one without a stream, one
  whose answer ended or broke off, and one whose 5xx was its own fault, as above. It is still asked if
  it is the only one, but not for a request that can wait here. 404, 429 and 503 are no failures: that
  machine works, and only has no place or no model just then.
- The client leaving ends everything at once. It is looked for between two tries as well, so that
  nobody gets the request of someone who has gone. It is no failure of the member.
- **Limit, accepted:** the engine's comment line after 30 s of reading is a first byte, so it
  begins the answer. A member that fails later than that, while still reading, cuts the answer off.
  Holding the line back would make clients with a time limit of their own give up instead
  *(my call)*.

### Privacy

Each machine that is tried can read the request. With M5 that was one member; now it can be
three. The row on the Activity page names every member that a stream was opened to, for each of them
can have read it; one that was not reached is not named. The text under the setting says who can read.

### Screens

**Activity.** One row for one request, as today. While it waits, *Served by* names the machine that
has it; at the end the one that answered, or a dash if nobody did, as today. If others got it too, the
tooltip there adds "Also sent to Anna, Marc"; with the dash it reads "Sent to Anna, Marc". The duration
runs from the start. A request that comes back to this machine counts as this machine's from then on,
in the tiles, in the average and in what members are told.

**Settings**, under the router switch, saved with the rest:

```
Let other machines help when this one is busy                [ off]
Your requests can then go to a free machine in your networks that
has the same model. Whoever runs it can read them.
```

It is a field of `config.json`, off when it is not there. A change applies to the requests that
come after it.

Nothing else on the screens changes, nor in what members are told.

### Parts

| Part | Job |
|---|---|
| `proxy/conversation.rs` (new) | the fingerprint of a body. Pure |
| `proxy/remembered.rs` (new) | the table: look up, write, renew, remove; time is given to it. Pure |
| `proxy/choose.rs` | stays the one place that picks; gets what is remembered, who has been tried, and the setting |
| `proxy/elsewhere.rs` (new) | the tries, and holding an answer until it begins |
| `proxy/statuses.rs` | which members failed in the last 30 s |
| the proxy's contract | an event that a request has gone to another machine; the setting |
| core, Activity and Settings pages | the row, its tooltip, the switch |

`router.rs`, the parked first attempt at this, is deleted. `PLAN.md`, "Prefix-affinity routing", differs
(tools in the fingerprint, hashing before load, a timeout) and is rewritten when M6 lands.

### Taken from the leftovers

- `TODO.md`, "No test has three members on real nodes": the tests of M6 need just that.

The M6 list in `TODO.md` (the Activity page's tests, the date in its Time column, the redrawing of
200 rows, the status rebuilt after each network event) is not taken *(my call)*: none has to do with
routing. It stays in `TODO.md` as "after M6".

## Left to the builder

- How a body is read for the fingerprint without a copy of it, and without changing which bodies
  are accepted. The fingerprint must not make a request of 64 MiB take several times its memory.
- Where the kept head and first bytes live, as long as an answer's bytes stay as they were.
- The names of events and types.

## How it is checked

**Automated** (no test leaves 127.0.0.1):

- Fingerprint: the same through ten turns of a growing conversation on each path; the same when
  `cache_control` moves, and when a text becomes a list of one text; different for another first
  message, system text or model; none for each unexpected shape; and never a refusal.
- Table: time runs out at 10 minutes and is renewed; entry 1,001 pushes out the oldest; an entry
  is removed when its member fails.
- Choosing: every row of the table; the load at which a conversation moves (2 and 0, 3 and 1, 9 and 3)
  and does not (1 and 0, 2 and 1, 9 and 8); six requests at once with one opening go 4 to 2; the
  fixed order is the same after a restart and spreads 1,000 conversations over three members with none
  below a fifth; one that failed comes last for 30 s; one that gave a 429 does not.
- Failing: no stream; an end before the status; an end after the status and before the first byte;
  404, 429, 500 and 503. Each goes on to the next machine, and the client gets one whole answer,
  byte for byte. A 400 is passed on and nobody else is asked. After three, no fourth. A 429 followed
  by one that cannot be reached: the client gets the 429.
- The same 5xx from two members: no third is asked, neither counts as failed, and the client gets it,
  or this machine answers if the request has a place here. Followed by anything else, or by nobody:
  the first has failed. The client leaves in between: it has not.
- An end after the first byte is cut off, and nobody else is asked.
- The client leaves between two tries: nobody else is asked.
- The setting: off, nothing leaves a busy machine that has the model. On, it goes to a member with
  a load of 0, to the queue here if there is none, and comes home when this machine is free. If
  every member asked fails, the engine here answers, before requests that came later. With the queue
  full, 429. A body over 16 MiB stays. A member's request never leaves.
- **Three real nodes, three proxies and stand-in engines in one process:** a conversation of
  several turns stays with one member while the other is idle; that member's node is stopped, and
  the next turn is answered by the other, with 200.
- A request without a model name does not change models between two tries.
- The rows: who answered, who else got it, a dash when nobody answered; a request that came home counts
  here.
- No event, log or snapshot has the text or the fingerprint of a conversation.

**By hand** (Opus runs these; no phone needed):

| Check | Set-up | Passes when |
|---|---|---|
| A conversation stays | three on this PC over the public network: the app without a model; the app with the real engine; `mesh-probe answer` with the same model name | five turns, all with one machine; with the app, the later ones start clearly sooner than the first |
| One machine goes | the same; the machine that has the conversation is stopped | the next turn is answered by the other, no error; the row names it |
| Busy here | the app with the real engine, its setting on, and the probe | a second request during a long answer goes to the probe; with the setting off it waits |

Not checked: two real PCs, as before.

## After M6

M7 puts the PolyStrata engine behind the engine boundary. It answers one request at a time as
well, so a load means the same thing for both.
