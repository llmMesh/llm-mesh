# M3: the real proxy and the Activity page — design

Date: 2026-12-23. Status: approved by the owner.

The app is "LLM Mesh" (a working title). "PolyStrata" in this document only ever means the
engine of that name. Read `AGENTS.md` and `PLAN.md` first; this document adds to them.

## Intent

The local endpoint (`127.0.0.1:<port>/v1`) is the product's surface: an OpenAI-shaped
address any client can be pointed at. Today it is a byte pump. It copies bytes between the
client and `llama-server` without reading them, so the app cannot say what is being asked,
by whom, of which model, or how fast it was answered; it cannot refuse a wrong model name;
and it cannot queue. Everything later in the plan (peers answering requests, routing by
model, sticky conversations) needs a proxy that understands HTTP.

M3 replaces the byte pump with a real HTTP server and gives its traffic a page: Activity.

## Goals

- An OpenAI client, streaming or not, works through `127.0.0.1:<port>/v1` unchanged.
- The proxy answers `/v1/models` and `/health` itself and knows, for each generation
  request, the model asked for and whether it streams. (Built: it does not read `stream`; a
  streamed answer is recognised by its content type.)
- **Strict model names (owner's decision, 2026-12-23):** a request that names a model this
  machine does not serve is refused with 404 and the list of models it does serve. Names
  are compared without regard to case.
- One generation at a time, first in first out, with a real count of waiting requests.
- Each request is recorded (metadata only) and shown live on a new Activity page: tiles for
  in flight, queued and average tok/s, and a table of recent requests.
- A changed port takes effect when it is saved; "Applies after restart" goes away.
- Only programs on this machine can use the endpoint; a web page on another site cannot.
- The old proxy's open problems in `TODO.md` ("M3 (proxy replacement)") end with it. The
  one exception is the engine-readiness test gaps named in that list: they are about
  `engine.rs`, which M3 changes by two arguments only, and they move to M7.

## Non-goals

- Sending a request to a peer, and the routing fingerprint (M5, M6). The proxy reads the
  body now so that those need no second rewrite, but M3 serves only the local engine.
- Loading a model because a request named it (rejected by the owner: strict 404).
- API keys, TLS, listening on anything but loopback.
- Keeping the request history across launches, or exporting it.
- Exposing the engine's own extra endpoints (`/completion`, `/tokenize`, `/props`,
  `/slots`, its web page).
- Per-token live display. A request in flight shows a token count that moves about twice a
  second, not every token.

## Anti-goals

These would make M3 a failure even if the checks pass:

- Any part of a prompt or an answer kept, logged or shown. Only metadata leaves the proxy.
- A request body or a response body changed on its way through. The proxy reads; it does
  not rewrite. (Headers are the proxy's own business, see below.)
- The window or the core waiting on the proxy, or the proxy on the window.
- A streamed answer that arrives in lumps: each piece the engine sends reaches the client
  without being held back.
- An abandoned request that keeps the engine busy and blocks the queue.
- The engine, or the proxy's threads, outliving the app.

## Constraints

- gpui only; views render snapshots and send commands, no I/O or logic in views
  (`AGENTS.md`).
- The core never blocks: not on the proxy, not on the network. Building a snapshot does no
  file I/O (M2's rule).
- No test uses the network beyond loopback, and none needs a real engine except the one
  that says so when it is skipped.
- Windows is where it is checked; nothing may be Windows-only without need.
- Implementation runs on Claude Opus 5.6; the builder has not seen the conversation behind
  this document. Look up `axum`, `hyper-util` and `tokio` in their current documentation
  (Context7) before writing against them.

## Approaches considered

1. **`axum` on `tokio` — chosen by the owner (2026-12-23).** A standard async web server;
   the same family (`hyper-util`) makes the call to the engine. HTTP parsing, streaming
   bodies and noticing a client that went away come ready-made. `hyper`, `hyper-util`,
   `http-body-util`, `tower` and `tokio` are already in `Cargo.lock` through other
   dependencies, so little is added. It is also the runtime that forwarding to peers needs
   in M5. Cost: the first async code in the app; it lives on its own thread and talks to
   the core by messages, as the downloader does.
2. **Plain `hyper`.** The same engine with fewer layers, but routing, shutdown and body
   handling written by hand for three routes. Buys nothing here.
3. **Threads and a small synchronous server library.** Matches today's style. Streaming
   and cancelling are clumsier, one thread per request stays, and M5 would need a bridge
   into async anyway.

Parsing HTTP by hand was not considered: that is where the old proxy's bugs come from.

## Design

### What was found in the engine (probe of 2026-12-23)

The owner's `llama-server` (build 13368) was started on a scratch port and asked directly:

- It serves any model name: a request for `gpt-4o` was answered by the loaded model. So
  strictness has to be the proxy's.
- It names the model by the **full path of the file**, in `/v1/models` and in the `model`
  field of every answer. A local path does not belong in an answer, least of all once
  peers exist.
- Without being asked, it puts a `timings` object in the final answer and in the last
  streamed event, with `predicted_n` (tokens produced), `predicted_ms` and
  `predicted_per_second`; a non-streamed answer also has `usage`.
- A streamed answer is `text/event-stream`, chunked, events of the form `data: {json}`
  separated by a blank line, ending with `data: [DONE]`.
- Its errors are `{"error":{"code":…,"message":…,"type":…}}`.
- It runs 4 slots by default and sends an empty `Access-Control-Allow-Origin` header.

### The engine is started a little differently

`engine.rs` adds two arguments when it starts `llama-server`:

- `--alias <name>`, where `<name>` is the model's **served name**: the file name without
  `.gguf`, with every comma replaced by `_` (the flag takes a comma-separated list, so a
  comma would make two names). The engine then reports that name, not the path. The served
  name is what `/v1/models` lists, what the 404 lists, and what a request must say; the
  Models page keeps showing the file's own name. (My call.)
- `--parallel 1`. The proxy sends one generation at a time, so one slot gets the whole
  context window instead of a quarter of it.

(Built with two more, after the final review found that the engine's own port answered any
web page: `--no-webui`, and a random key that is new at each start, given in the environment
variable `LLAMA_API_KEY` and not on the command line. The proxy sends the key with each
request. An engine that refuses it is reported as 502 `engine_unreachable`.)

Both flags exist in the probed build (`-a, --alias`, `-np, --parallel`). The second engine
(PolyStrata) will need the same two properties behind the `Engine` boundary; nothing for it
is built now.

### What the endpoint answers

Every answer the proxy writes itself is JSON in the OpenAI error shape,
`{"error":{"message":…,"type":…,"code":…}}`, except where a body is given below.

| Request | Answer |
|---|---|
| `GET /health` | 200 `{"status":"ok"}` whenever the proxy is up, whatever the engine does. |
| `GET /v1/models` | 200, an OpenAI list of the models this machine serves now: one entry `{"id":<name>,"object":"model","owned_by":"llm-mesh"}` while a model is Ready, an empty list otherwise. (Built: each entry also has `"created"`, the Unix time in seconds when the proxy started.) Answered by the proxy, never by the engine. |
| `POST /v1/<anything>` | A **generation request**: checked, queued, sent to the engine, recorded. See below. `chat/completions` and `completions` are the ones clients use; the proxy does not need to know them apart. `embeddings` is passed on like any other and gets the engine's own answer, which today is a refusal: the engine is not started for embeddings, and making them work is not part of M3. |
| `OPTIONS` on any of these | The preflight answer, see "Who may call". |
| Anything else | 404, type `invalid_request_error`, code `not_found`. |

A generation request goes through these steps, in this order:

1. **Who may call** (below). Refused → 403.
2. **Read the body**, at most 64 MiB (413 beyond; code `request_too_large`). It must be a
   JSON object (400 otherwise; code `invalid_json`). Two fields are read: `model` (a
   string, or absent, or `null`, or `""`) and `stream` (`true` means a streamed answer).
   Nothing else is looked at in M3. (Built: `stream` is not read; a streamed answer is
   recognised by its content type. A `model` that is not a string gets 400, code
   `invalid_model`; a body that stalls or breaks off gets 400, code `incomplete_body`.)
3. **Is a model being served?** A model on its way → 503, code `model_loading`, message
   `The model is still loading`, header `Retry-After: 5`. "On its way" is the engine state
   `Starting`, and also the moments at launch when the model saved last is about to be
   loaded but the engine program is still being checked (the engine state is `Stopped`
   then; the core has to say "loading" to the proxy all the same). (Built with a known limit:
   in the first moments of a launch that will load a model, a request can get
   `No model is loaded` before `still loading`.) No model Ready for any
   other reason → 503, code `no_model_loaded`, message `No model is loaded`.
4. **Is it the model asked for?** A missing, `null` or empty `model` means the loaded one.
   Otherwise the name must equal the loaded model's served name, **ignoring case** (owner's
   decision, 2026-12-23: `qwen3.5-2b-q4_k_m` finds `Qwen3.5-2B-Q4_K_M`; compare the
   lowercased forms, non-ASCII letters included). Nothing else is forgiven: no `.gguf`, no
   path, no partial name. If not: 404,
   type `invalid_request_error`, code `model_not_found`, `param: "model"`, message
   `The model '<asked>' is not served here. Served: <names, comma-separated>`, and an
   `available_models` array of the same names beside `message`.
5. **Wait for its turn** (below). Queue full → 429, code `queue_full`, `Retry-After: 5`.
6. **At its turn, steps 3 and 4 again**: the model may have changed while it waited.
7. **Send it to the engine**, body bytes unchanged, and pass the answer through as it
   arrives: status, body, and the content headers (`Content-Type`, and the encoding and
   caching headers that belong to the body). The engine cannot be reached, or closes before
   its status line → 502, code `engine_unreachable`. Once the status has gone out, a failure
   can only cut the stream; the row then says so.

Headers: the proxy sends the engine `Content-Type`, `Accept` and a `Content-Length` it sets
itself; nothing else the client sent, so `Authorization` (clients send dummy keys) never
reaches the engine or a log. (Built: the proxy adds an `Authorization` of its own, with the
engine's key.) Of the engine's answer, the `Server`, `Keep-Alive`, connection
and `Access-Control-*` headers are dropped. The connection to the engine is not reused
across requests (one request, one connection): the cost on loopback is nothing, and a
dropped connection is then how a request is cancelled.

Limits on the client side: a client has 10 s to send its headers and may be silent for at
most 30 s while sending its body; at most 64 connections at once (more are closed at once).
(Built: the 10 s are also the idle limit, so a kept-alive connection that is not used for 10 s
is closed.)
There is no limit on how long an answer takes or how long the engine may be silent: on a
CPU a long prompt is quiet for minutes, and the client can always go away.

**A client that stops reading** without going away is treated as gone: if a piece of the
answer cannot be handed to the client for 30 s, the request is cancelled exactly as if the
client had disconnected (row `Cancelled`, the engine is released, the next request starts).
Pieces are never piled up in memory to keep the engine going. (My call.)

**A refusal must arrive.** 403 is written before the body is read and 413 before all of it
is; on Windows, closing a socket that still has unread input resets the connection and can
lose the answer. The old proxy discarded the rest of the request for this reason, for at
most a second; the new one must do the same, and a test must hold it.

A client that closes its sending side while still waiting for the answer counts as gone
(the server library's default). The old proxy answered such a client; that behaviour and
its test are dropped knowingly.

### Who may call

The listener stays on `127.0.0.1` only. Two more checks stop a web page from using it:

- **`Host`** must be `127.0.0.1`, `localhost` or `[::1]`, with or without a port. Anything
  else → 403, code `forbidden_host`. (A page on another site that points its own name at
  127.0.0.1 arrives with its own name here.)
- **`Origin`**, when present, must be `http` or `https` on `localhost`, `127.0.0.1` or
  `[::1]`, any port. Anything else, `null` included → 403, code `forbidden_origin`. Absent
  means a program, not a page: allowed.

For an allowed origin the proxy answers with `Access-Control-Allow-Origin: <that origin>`
and `Vary: Origin`, and answers a preflight `OPTIONS` with 204, allowing `GET, POST,
OPTIONS`, the headers the page asked for, and a max age of 600 s. So a web UI served from
`localhost` works, and one served from anywhere else does not. Both checks apply to every
route, `/health` included.

### The queue

- One generation request is with the engine at a time. The others wait in arrival order.
- At most 32 wait; the next is refused (step 5).
- `GET /health`, `GET /v1/models` and every refusal before step 5 never wait.
- **A client that goes away gives up its place.** While waiting: it leaves the queue.
  While with the engine: the proxy drops its connection to the engine, which is how
  `llama-server` is told to stop. Either way the row reads `Cancelled` and the next request
  starts. (Built with one exception: a client that left after sending more than 64 KiB of
  extra bytes is noticed only on a failed write or when the engine finishes.)
- If the model is unloaded or replaced, the request with the engine ends however the
  engine ends it (a 502 or a cut stream), and each waiting one is answered at its turn by
  step 6.

### What is recorded

Every generation request that passed step 1 gets one row, whatever became of it, the
ones refused in step 2 (400, 413) included. Requests refused in step 1, unknown paths,
`/health`, `/v1/models` and preflights are not recorded: they are noise, or not the user's.

A row holds, and the proxy tells the core nothing more than this:

- when it arrived, as local wall-clock time (hour, minute, second), stamped by the core;
- the model name **as asked** (so a client asking for `gpt-4o` is visible), or the loaded
  one when none was named; cut to 80 characters. A request refused in step 2 has no name:
  its Model cell is a dash. (Built: a request that passed step 4 is recorded under the served
  name, whatever case the client used, so that one model has one spelling; one refused before
  that is recorded as asked, with control characters replaced, or with a dash if it named
  none);
- who served it: always this machine in M3;
- its state: `Queued`, `Generating`, or how it ended (below);
- tokens produced so far, and at the end; whether that number is exact;
- tok/s, when known;
- how long it took, from arrival to the last byte, once it has ended.

How it ended:

| Result | Meaning |
|---|---|
| `Done` | The engine answered with a 2xx and the answer was passed on whole. |
| `Cancelled` | The client went away, waiting or generating. |
| `Refused` with a status | The proxy refused it: 400, 404, 413, 429 or 503. |
| `Failed` with a status | The engine answered with an error (its status is passed on), or could not be reached (502). |
| `Failed`, cut | The answer started and broke off. |

**Tokens and speed** come from the engine's own figures, read from a copy of the answer as
it passes, never by changing the request:

- Exact: `timings.predicted_n` and `timings.predicted_per_second` of the final answer or
  the last event; else `usage.completion_tokens`, with speed left unknown.
- While a streamed answer is in flight, and at its end if the engine gave no figures: the
  number of events that carry output, marked approximate. An event carries output if any
  of its `choices` has a non-empty `delta.content`, a non-empty `delta.reasoning_content`,
  a `delta.tool_calls` entry, or (the older `completions` shape) a non-empty `text`. Speed
  is then that number over the time from the first such event to the last, also
  approximate.
- A non-streamed answer has no count until it ends.

The reader of that copy must never hold the answer back or grow without bound: a streamed
event longer than 1 MiB, or a non-streamed answer longer than 8 MiB, ends the reading for
that request (figures unknown); the bytes still go to the client.

The core keeps the newest 200 rows in memory. Nothing is written to disk. When a row has to
go, it is the oldest one that has ended: a request still waiting or generating keeps its
row. The tile numbers are counted from the events, never from the rows, and an event for a
row that is gone is ignored.

**The tiles:** *In flight* is 0 or 1. *Queued* is the number waiting. *Average tok/s* is
the mean of the speeds of all kept `Done` rows with an exact speed, each weighted by its
generation time (so a long answer weighs more than a short one); a dash when there is
none. With one such row the tile shows that row's own figure. (Changed during the build,
the builder's call: the first wording, tokens over generation time, gave 17.2 tok/s
beside a single row reading 16.9, because the engine's own speed does not count the
first token the same way.)

### Changing the port

- `SaveSettings` with a new port makes the core open a listener on it while it decides
  the save (a local bind is a system call that returns immediately; it is not waiting on a
  network). If that fails, the save is rejected like any other field: the Port field shows
  the reason, the old port keeps serving, nothing is written.
- A save can also be made to wait, for the engine program to be checked, and can still be
  rejected then. The new listener is held with the waiting save and is dropped unused if
  the save is rejected; the proxy gets it only when the save is applied. The port never
  moves for a save that was refused.
- The function that opens a listener is one of the core's dependencies, so the core's tests
  never open the ports they save.
- When the save is applied, the proxy takes the new listener, stops accepting on the old one,
  and lets requests already running on old connections finish. The footer, the Endpoint tile
  and Settings show the new port from the next snapshot.
- `pending_port` leaves the snapshot and "Applies after restart" leaves the UI.
- **A port that could not be opened at launch** is no longer always called "in use".
  `EndpointState` becomes `Listening { port }` or `Unavailable { port, reason }` with
  `reason` one of `InUse`, `NotAllowed`, `Other`; the words are `Port <n> is in use`,
  `Port <n> can't be opened here` and `Port <n> can't be opened`. From that state, saving
  another port in Settings opens it live, with no restart.
- **While the endpoint is unavailable, every save tries the port again**, changed or not:
  the usual way out is to close the other program and press Save. A save is never rejected
  because an *unchanged* port still cannot be opened; the rest of the save goes through and
  the endpoint stays unavailable. (My call.)
- As before, with no endpoint the model saved last is not loaded at launch (most likely
  another copy of the app holds the port). Once a port opens, it is not loaded
  automatically either; the user loads it.

### Where the code lives

- `src/proxy.rs` is deleted. `src/proxy/` replaces it: the server and its lifetime, the
  routes, the queue, the reader of answers (events and figures), and the Host/Origin
  rules, each in its own file with its own unit tests. The reader and the rules are plain
  functions over bytes and strings, tested without a socket.
- The proxy runs a `tokio` runtime on one thread of its own, named `proxy`. Nothing else
  in the app is async.
- **Core → proxy:** what is being served (`nothing`, `loading`, or `ready: name + engine
  port`, and since the build the engine's key), kept current by the core where the proxy can read it for each request without
  waiting on the core; and listeners handed over (at launch and on a port change). This
  replaces the `Arc<AtomicU16>` backend port.
- **Proxy → core:** request events (arrived, started, progress, ended), sent through a
  function the proxy is given, so `proxy/` does not know the core's message type. Progress
  for one request is sent at most twice a second.
- **Core:** an `activity` part beside `downloads`: applies events, keeps the 200 rows and
  the tile numbers, stamps arrival time. Tested without a proxy.
- `router.rs` stays parked (M6).

### App core contract (changes)

Snapshot gains `activity`:

- `in_flight` (0 or 1), `queued`, `average_tokens_per_sec` (optional);
- `recent`: rows newest first, at most 200, each as listed under "What is recorded".

A snapshot is cloned on every publish, and a download makes the core publish on every tick
(five times a second), so the rows must be cheap to clone (shared, not copied). Progress of
a request is published with the tick, as download progress is; its arrival, its start and
its end are published at once.

Snapshot loses `pending_port`. `EndpointState` changes as above. No new command: the page
only shows. `SaveSettings` keeps its shape.

On `Shutdown` the proxy stops accepting, drops what is in flight, and its thread ends
within the existing shutdown limit; the engine dies as before.

### Activity page

Fourth page, between Models and Settings in the sidebar: This machine, Models, Activity,
Settings. `Ctrl+1` to `Ctrl+4` follow that order (Settings moves from `Ctrl+3` to
`Ctrl+4`). Icon: the library's activity or chart icon, whichever exists.

```
Activity

┌ In flight ───┐ ┌ Queued ──────┐ ┌ Average speed ┐
│ 1            │ │ 2            │ │ 4.5 tok/s     │
└──────────────┘ └──────────────┘ └───────────────┘

 Time      Model               Served by     Duration   Speed       Result
 09:41:07  Qwen3.5-2B-Q4_K_M   This machine  —          —           Generating · 37 tokens
 09:41:02  Qwen3.5-2B-Q4_K_M   This machine  —          —           Queued
 09:40:31  Qwen3.5-2B-Q4_K_M   This machine  12.4 s     4.5 tok/s   Done · 52 tokens
 09:39:58  gpt-4o              —             0.0 s      —           Refused · 404
 09:38:12  Qwen3.5-2B-Q4_K_M   This machine  3.1 s      —           Cancelled
```

- Tiles are the same component as on This machine. The table is one white panel in the
  Paper style, rows 44 px, a header row in the muted label style, no zebra, no hover fill
  (rows do nothing when clicked).
- Time and numbers are monospace with tabular figures so columns hold still. An
  approximate figure is prefixed `~` (`~37 tokens`, `~4.4 tok/s`).
- Result colours: `Done` in the normal text colour; `Generating` with the busy colour's
  dot; `Queued` muted; `Cancelled` muted; `Refused` and `Failed` in the danger colour. A
  refusal shows its status (`Refused · 404`); a failure shows `Failed · 502`, the engine's
  status, or `Failed · cut off`.
- A model name too long for its column is cut with an ellipsis and has the whole name as
  its tooltip.
- At the minimum window width (760 px) the `Served by` column is dropped; nothing else
  may overlap or be cut, except the model name: it gives way to the other columns and keeps
  only a few letters there, with the tooltip for the rest.
- Empty state, in place of the table: "Requests to your endpoint show up here." with the
  endpoint address under it in monospace. If the endpoint is unavailable, the sentence is
  the port message from above with an `Open settings` link.
- The table scrolls with the page; the title row does not. 200 rows must scroll smoothly.
- The page's own content has no buttons. (The shell's failure line with `Retry` shows above
  it when the engine has failed, as on every page but This machine.) All words and number
  formats come from `present.rs`, with unit tests; the view decides nothing.

Elsewhere in the UI: the Settings port note goes; the footer and the Endpoint tile take
their words from the new endpoint state. Nothing else changes.

## Left to the builder

- The file split inside `src/proxy/`, the runtime's flavour and worker count, the exact
  shape of the shared "what is being served" value and of the event type.
- Which `axum` features are switched on, and whether the call to the engine uses
  `hyper-util`'s client or a hand-opened connection, as long as one request means one
  connection and dropping it cancels the request.
- How the answer is copied for reading (a wrapper around the body stream is the obvious
  way) and how the 200 rows are shared between snapshots.
- How local wall-clock time is obtained (`jiff` and `time` are already in `Cargo.lock`).
- The table's column widths, and whether it is the library's table or rows built by hand
  as on the Models page.
- Whether an existing proxy test is kept, rewritten or dropped: what matters is that every
  behaviour in this document has a test that fails without it.

## How it is checked

Automated, at every task: `cargo check` with no warnings; `cargo test` green; no test
needs a real engine or leaves loopback. The proxy is tested against a small stand-in
engine inside the tests (a local server that answers like the probe above, slowly when a
test needs it), including: a streamed answer passes byte for byte and piece by piece; the
figures are read from the last event and from a non-streamed answer; an event split across
two pieces; the strict model rule and its 404 body; no model, and a model loading; order
in the queue; a full queue; a client that goes away while waiting and while generating (the
stand-in sees its connection close, and the next request starts); the engine going away
mid-answer; the Host and Origin rules and the preflight; a body too large, and that its
refusal arrives; a client that stops reading; a port change with a request running on the old
port; a port change held by a save that is then rejected; shutdown with a request in flight.

By hand, on a Windows release build, with a scratch settings folder, the owner's
`llama-server` and a small model (read-only):

1. `curl` to `/v1/models` lists the loaded model by its name, not its path. A streamed chat
   completion arrives piece by piece, and its `model` field is the name.
2. The same request appears on the Activity page while it runs (`Generating`, tokens
   moving), then `Done` with duration and speed; the tiles follow.
3. Three requests started together: one generates, two are `Queued`, they finish in
   arrival order.
4. A request for `gpt-4o` gets 404 with the list, and a `Refused · 404` row.
5. A streamed request interrupted with Ctrl+C in `curl`: the row reads `Cancelled` within
   a second or two, the engine's CPU use drops, and the next request starts.
6. With no model loaded: 503 `No model is loaded`. While one is loading: 503 with
   `Retry-After`.
7. A request with `Origin: https://example.com` → 403; with `Origin:
   http://localhost:3000` → answered, with the allow header. A request with `Host:
   example.com` → 403.
8. Port changed in Settings: the new port answers at once, the old one refuses
   connections, the footer shows the new one, no restart. A port already taken (hold it
   with another program) is rejected in the field and the old one keeps working.
9. If the `openai` Python package is already installed on the machine, one streamed chat
   through it (base URL the endpoint, any API key). Nothing is installed for this check.
10. The Activity page at 960 × 640 and 760 × 520, with rows of every result, against the
    Paper tokens; the empty state; 200 rows scrolled.
11. M1's guarantees again: no `llama-server` left after closing while a request is in
    flight, and after a forced kill by process id.
