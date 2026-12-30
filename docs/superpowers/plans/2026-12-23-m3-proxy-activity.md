# M3 Proxy and Activity Page Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The local endpoint becomes a real HTTP server that understands each request (model, streaming, result, speed), serves one generation at a time in arrival order, refuses unknown model names, and shows its traffic live on a new Activity page.

**Architecture:** A new `src/proxy/` runs `axum` on a `tokio` runtime on one thread of its own. It reads what is being served from a cell the core keeps current, and reports request events to the core's inbox. The core stays one thread that owns all state: it opens listeners (through a boundary tests can fake), keeps the last 200 requests, and publishes them in the snapshot. Views keep rendering snapshots.

**Tech Stack:** Rust 2024, gpui 0.3.0 + gpui-component 1.1.0, `axum` + `hyper-util` + `http-body-util` on `tokio` (the last three are already in `Cargo.lock`), `serde_json`.

**Spec:** `docs/superpowers/specs/2026-12-23-m3-proxy-activity-design.md`. The UI design `docs/superpowers/specs/2026-12-22-ui-remake-design.md` stays in force for everything visual.

**Who builds it:** Opus 5.6 agents, one task at a time, each reviewed before the next.

## Global Constraints

- The app is "LLM Mesh" (working title). "PolyStrata" is correct only for the engine.
- UI is gpui + `gpui-component` only. Views render snapshots and send commands: no I/O, no business logic. Every word, number format and presentation decision that needs no gpui goes in `src/ui/present.rs` with unit tests.
- Paper tokens only (`src/ui/theme.rs`, `paper.json`). No text below 12 px. Window 960 × 640, minimum 760 × 520.
- The core never blocks on the proxy, the network or a worker. Building a snapshot does no file I/O. A local `bind` is allowed on the core thread.
- **Nothing of a prompt or an answer is kept, logged, printed or shown.** Only the metadata named in the spec leaves `src/proxy/`. No `eprintln!` of a body, a header value or a URL query.
- **A request body and a response body pass through unchanged, byte for byte.** A streamed answer is passed on piece by piece as it arrives, never collected first.
- The engine never outlives the app; the proxy's thread ends with the app.
- Tests never leave loopback, never need a real engine (one test may use it and prints a line when it is skipped), never use the user's real settings folder or `E:\polystrata\models`, and never bind a fixed port (always port 0).
- `cargo check` shows zero warnings and `cargo test` is green at the end of every task.
- Before writing against `axum`, `hyper`, `hyper-util` or `tokio`, look the API up in current documentation (Context7). Use the versions already in `Cargo.lock` where the crate is there; add only what is used, with the smallest feature set that works.
- Windows is where it is checked. Nothing Windows-only without need.
- Exact strings in this plan and in the spec (error codes, messages, UI words) are used verbatim.

**Settled here, where the spec leaves it open:**

- A `model` field that is present and not a string, `null` or absent (a number, an object, a list) → 400, type `invalid_request_error`, code `invalid_model`, message `'model' must be a string`.
- A method other than the ones in the spec's table on a known path (for example `GET /v1/chat/completions`) → the same 404 `not_found` as an unknown path.
- Connect timeout to the engine: 1 s. Discarding the unread rest of a refused request: at most 1 s.

## Review Focus

Inputs the spec implies and that are most likely to bite, each pinned by a test in the task named:

1. **`Expect: 100-continue`.** `curl` sends it for any body over about 1 KB and waits for the go-ahead before sending the body. The request must be answered normally, without a one-second stall (Task 4).
2. **A request body sent chunked, with no `Content-Length`.** It is read, limited to 64 MiB all the same, and sent to the engine with a length (Task 4).
3. **A second request on the same connection after a refusal.** After a 404 or 503 whose body was read, the connection stays usable; after a 413 or 403 it is closed, and the refusal itself still arrives (Tasks 3 and 4).
4. **The engine answers a streamed request with an error that is not a stream** (JSON, status 400 or 500). Status and body pass through, the row reads `Failed` with that status, and the reader of figures does not treat it as events (Task 4).
5. **An answer the reader cannot follow:** an event of more than 1 MiB, bytes that are not UTF-8, a `data:` line that is not JSON, an event split across three pieces, `\r\n\r\n` between events. The reader gives up or skips as the spec says; the bytes always pass (Task 2).

---

### Task 1: The engine reports a name, not a path

**Files:**
- Modify: `src/core/scan.rs`, `src/engine.rs`

**Interfaces:**
- Produces: `scan::served_name(path: &Path) -> String`: the file name without its extension, every `,` replaced by `_`. `scan::model_name` (the name the Models page shows) is unchanged.
- Changes: `engine::server_args(model: &Path, port: u16) -> Vec<String>` also returns `--alias <served_name(model)>` and `--parallel 1`.

- [ ] **Step 1: Failing tests.** `scan.rs`: `the_served_name_is_the_file_name_without_commas` (`Qwen3.5-2B-Q4_K_M.gguf` → `Qwen3.5-2B-Q4_K_M`; `a,b.gguf` → `a_b`; a name without extension stays). `engine.rs`: extend the existing test of `server_args`: the result holds `--alias` followed by the served name, and `--parallel` followed by `1`, besides what it holds today.
- [ ] **Step 2:** Run; expected: fail. Implement. Run; expected: pass.
- [ ] **Step 3:** In the existing real-engine test (the one that prints `skipped: …` without `LLAMA_SERVER` and `LLAMA_TEST_MODEL`), once the engine is ready, request `GET /v1/models` from it and assert that the body contains the served name and does not contain the model's folder path. Run it once with the two variables set (they are set on this machine) and report the result.
- [ ] **Step 4:** `cargo check` (0 warnings), `cargo test`. Commit: `engine: it serves one request at a time and reports the model by name`.

---

### Task 2: The proxy's contract and its pure parts

No server yet. `src/proxy.rs` becomes a folder so that the new parts can be built beside the old pump, which keeps working until Task 5.

**Files:**
- Move: `src/proxy.rs` → `src/proxy/pump.rs` (unchanged, its tests with it)
- Create: `src/proxy/mod.rs`, `src/proxy/contract.rs`, `src/proxy/origin.rs`, `src/proxy/reader.rs`, `src/proxy/errors.rs`
- Modify: `src/main.rs` (calls `proxy::pump::bind` / `serve` until Task 5)

**Interfaces** (`contract.rs`, re-exported from `proxy`):
```rust
/// What this machine serves right now. The core writes it, the proxy reads it for each request.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Serving { #[default] Nothing, Loading, Ready { model: String /* served name */, engine_port: u16 } }

#[derive(Clone, Default)]
pub struct ServingCell(/* Arc<Mutex<Serving>> */);
impl ServingCell { pub fn set(&self, serving: Serving); pub fn get(&self) -> Serving; }

pub type RequestId = u64;

/// Something that happened to a generation request. `at` is when it happened, which can be
/// well before the core gets to it.
#[derive(Clone, Debug, PartialEq)]
pub struct Event { pub id: RequestId, pub at: Instant, pub kind: EventKind }

#[derive(Clone, Debug, PartialEq)]
pub enum EventKind {
    /// It waits for its turn. `model`: as asked, else the one served; at most 80 characters.
    Queued { model: String },
    /// Its turn came: it is with the engine.
    Started,
    /// Output events seen so far in a streamed answer. At most twice a second.
    Progress { tokens: u32 },
    /// Last event of a request that was Queued.
    Ended { outcome: Outcome, figures: Option<Figures> },
    /// A request refused before it could wait. Its only event. `model`: as asked if it was read.
    Refused { model: Option<String>, status: u16 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome { Done, Cancelled, Refused { status: u16 }, Failed { status: u16 }, CutOff }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Figures {
    pub tokens: u32,
    /// From the engine's own count; false when the proxy counted events.
    pub exact: bool,
    pub per_sec: Option<f32>,
    /// Time the engine spent producing them (`timings.predicted_ms`), when it said so.
    pub generation: Option<Duration>,
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PortProblem { InUse, NotAllowed, Other }
impl PortProblem { pub fn of(error: &std::io::Error) -> Self }   // AddrInUse, PermissionDenied, else

/// A listener that is open and not yet serving. Call it to serve on it from now on, in
/// place of the one before; drop it to close it unused.
pub type Opened = Box<dyn FnOnce() + Send>;

/// The core's view of the endpoint. The app's is the proxy; tests use a fake.
pub trait Endpoint: Send + Sync {
    /// Opens 127.0.0.1:`port`. Returns at once.
    fn open(&self, port: u16) -> Result<Opened, PortProblem>;
    /// Stops serving and drops what is in flight. Returns when the proxy has ended.
    fn stop(&self);
}
```

`origin.rs` (plain functions over header values):
```rust
pub fn host_allowed(host: Option<&str>) -> bool          // 127.0.0.1, localhost, [::1]; optional :port; any case
pub enum OriginCheck { Absent, Allowed(String /* echo this */), Forbidden }
pub fn check_origin(origin: Option<&str>) -> OriginCheck  // http or https on the three names, any port; "null" is Forbidden
```

`reader.rs` (fed the bytes of an answer as they pass; never holds them back):
```rust
pub struct StreamReader { /* line buffer capped at 1 MiB */ }
impl StreamReader {
    pub fn new() -> Self;
    /// Takes the next piece. Returns the number of output events seen so far.
    pub fn feed(&mut self, piece: &[u8], at: Instant) -> u32;
    /// What is known at the end: the engine's `timings` if the last events had them, else the
    /// count with `exact: false`, else `None` if no output event was seen or the reader gave up.
    pub fn finish(self) -> Option<Figures>;
}
/// Figures of a non-streamed answer: `timings`, else `usage.completion_tokens`. `None` if
/// `body` is not such an answer.
pub fn figures_of_answer(body: &[u8]) -> Option<Figures>
```

`errors.rs`: `pub fn error_body(message: &str, kind: &str, code: &str) -> String` (the OpenAI shape) and `pub fn model_not_found(asked: &str, served: &[String]) -> String` (adds `param` and `available_models`), plus `pub fn models_list(served: &[String]) -> String`.

Rules for the reader (spec, "What is recorded"): an event is the text between blank lines; only lines starting with `data:` count; `data: [DONE]` is not an event; an **output event** has, in any of its `choices`, a non-empty `delta.content`, a non-empty `delta.reasoning_content`, a non-empty `delta.tool_calls`, or a non-empty `text`. Exact figures are `timings.predicted_n`, `timings.predicted_per_second`, `timings.predicted_ms`; without `timings`, `usage.completion_tokens` with no speed. Counted figures: the count, and the count over the time between the first and the last output event (no speed if there was one event or no time between them).

- [ ] **Step 1:** Move the pump, add the empty modules, keep `main.rs` compiling. `cargo test`: the count is unchanged. Commit: `proxy: a folder, with the old pump in it`.
- [ ] **Step 2: Failing tests.**
  - `origin.rs`: `only_loopback_names_are_hosts` (`127.0.0.1`, `127.0.0.1:4010`, `localhost:80`, `LOCALHOST`, `[::1]:4010` allowed; absent, empty, `example.com`, `127.0.0.1.example.com`, `localhost.example.com`, `127.0.0.2`, `[::2]` refused); `a_page_on_this_machine_may_call` (`http://localhost:3000` and `https://127.0.0.1` → `Allowed` with the value as given; `http://[::1]:8080` allowed); `other_origins_and_null_are_refused` (`https://example.com`, `null`, `file://`, `http://localhost.example.com`, `http://localhost:3000/path`); `no_origin_is_a_program`.
  - `reader.rs`, with the bytes of the probe in the spec as fixtures: `the_last_event_gives_exact_figures` (8 tokens, 4.52 per second within 0.01, generation 1547 ms); `events_are_counted_until_then` (`feed` returns a rising count; the first event, which has `content: null`, and the last, which has an empty `delta`, are not counted); `reasoning_tool_calls_and_plain_text_count`; `an_event_split_across_three_pieces_counts_once`; `crlf_between_events_is_understood`; `without_timings_the_count_is_approximate_with_a_speed` (events fed at instants 0 s, 1 s, 2 s → 3 tokens, `exact: false`, 1.5 per second); `one_event_has_no_speed`; `a_line_that_is_not_json_is_skipped`; `bytes_that_are_not_utf8_are_skipped`; `an_event_over_the_limit_ends_the_reading` (`finish` → `None`, later `feed` calls keep returning the last count and allocate nothing); `done_is_not_an_event`.
  - `figures_of_answer`: `timings_of_a_whole_answer`; `usage_alone_gives_tokens_without_speed`; `an_error_body_has_no_figures`; `not_json_has_no_figures`.
  - `errors.rs`: `the_error_shape_is_openai_s` (parse it back); `model_not_found_lists_what_is_served` (message `The model 'gpt-4o' is not served here. Served: Qwen3.5-2B-Q4_K_M`, `param`, `available_models`; with nothing served the message ends `Served: none`); `a_name_with_quotes_is_escaped`; `the_models_list_is_openai_s` (`object: "list"`, one `data` entry with `id`, `object: "model"`, `owned_by: "llm-mesh"`; empty when nothing is served).
  - `contract.rs`: `port_problems_are_told_apart`; `the_cell_starts_with_nothing_and_keeps_what_is_set`.
- [ ] **Step 3:** Run; expected: fail. Implement. Run; expected: pass.
- [ ] **Step 4:** `cargo check` (0 warnings; `#[allow(dead_code)] // used from Task 3` on the new modules), `cargo test`. Commit: `proxy: the contract with the core, and who may call, what an answer says, how a refusal reads`.

---

### Task 3: The server: its lifetime, the routes it answers itself, who may call

**Files:**
- Create: `src/proxy/server.rs` (and `src/proxy/tests.rs` with the stand-in engine and a small HTTP client for tests, used again in Task 4)
- Modify: `src/proxy/mod.rs`, `Cargo.toml`, `Cargo.lock`

**Interfaces:**
```rust
pub struct Limits {
    pub body: usize,            // 64 MiB
    pub waiting: usize,         // 32
    pub connections: usize,     // 64
    pub headers: Duration,      // 10 s
    pub body_silence: Duration, // 30 s
    pub write_stall: Duration,  // 30 s
    pub connect: Duration,      // 1 s
    pub drain: Duration,        // 1 s
}
impl Limits { pub const APP: Limits; }

/// The running proxy. Cloning gives another handle on the same one.
#[derive(Clone)]
pub struct Proxy { /* … */ }
/// Starts the thread `proxy` with its runtime. Serves nothing until a listener is opened and called.
pub fn start(serving: ServingCell, events: Sink, limits: Limits) -> std::io::Result<Proxy>;
impl Endpoint for Proxy { /* open: bind 127.0.0.1:port now; the Opened hands it to the runtime */ }
```

Behaviour (spec: "What the endpoint answers", "Who may call", "Changing the port", shutdown):
- `GET /health` → 200 `{"status":"ok"}`. `GET /v1/models` → `errors::models_list` of what `ServingCell` holds (`Ready` → one name; otherwise empty).
- `POST /v1/<anything>` → in this task: 503 `no_model_loaded` (the real path is Task 4). Everything else → 404 `not_found`.
- Host and Origin rules on every route, before anything else; the allow headers and `Vary: Origin` on every answer to an allowed origin; preflight `OPTIONS` → 204 with `Access-Control-Allow-Methods: GET, POST, OPTIONS`, `Access-Control-Allow-Headers` echoing `Access-Control-Request-Headers`, `Access-Control-Max-Age: 600`.
- A 403 is written without reading the body; the rest of the request is then discarded for at most `limits.drain` before the connection closes, so that the answer is not lost to a reset.
- At most `limits.connections` at once; one more is closed at once. Headers must arrive within `limits.headers`.
- A called `Opened` replaces the listener: the old one stops accepting at once; requests on connections it already accepted go on to their end.
- `stop` (and dropping the last `Proxy`): stop accepting, drop every connection, end the thread. `stop` returns when the thread has ended.

- [ ] **Step 1:** Look up, and note in the report: how `axum` serves connections accepted by hand (so that the listener can be replaced, connections counted and limited, and a header timeout set), how a router's fallback and a body-less 403 are written, and how a std `TcpListener` is handed to `tokio`.
- [ ] **Step 2: Test tools** (`proxy/tests.rs`): `fn proxy(serving: Serving) -> (Proxy, u16, Receiver<Event>)` starting a proxy with short limits on port 0; `fn request(port, raw: &str) -> Answer { status, headers, body }` over a plain `TcpStream` (the tests write requests by hand so that headers and half-sent requests are exactly what the test says).
- [ ] **Step 3: Failing tests.**
  - `health_answers_whatever_is_served`; `models_lists_the_model_that_is_ready` and `models_is_empty_while_loading_and_with_nothing`
  - `an_unknown_path_is_404_in_the_error_shape`; `get_on_a_post_route_is_404`
  - `a_foreign_host_is_refused_on_every_route` (health, models, a POST); `a_foreign_origin_is_refused`; `a_local_origin_is_allowed_and_echoed` (`Access-Control-Allow-Origin` equals the origin, `Vary: Origin`); `a_program_without_origin_gets_no_cors_headers`; `a_preflight_from_a_local_page_is_answered`; `a_preflight_from_elsewhere_is_refused`
  - `a_refusal_arrives_although_the_body_was_not_read` (a POST with `Host: example.com` and 2 MiB of body still being written by another thread: the client reads a complete 403)
  - `two_requests_on_one_connection` (health twice)
  - `one_connection_too_many_is_closed` (limit 2 in the test)
  - `headers_that_never_end_are_given_up_on` (limit 200 ms in the test: the connection is closed)
  - `a_new_listener_replaces_the_old_one` (open a second port and call it: the second answers, a new connection to the first is refused)
  - `a_request_under_way_survives_the_change` (a client that has sent half its headers on the old port completes its request after the change)
  - `an_unused_listener_is_closed_when_dropped` (the port can be bound again at once)
  - `a_taken_port_is_in_use` (`open` on a port a test listener holds → `Err(PortProblem::InUse)`)
  - `stop_ends_the_thread_and_frees_the_port` (within 2 s; the port can be bound again)
- [ ] **Step 4:** Run; expected: fail. Implement. Run; expected: pass, three times in a row.
- [ ] **Step 5:** `cargo check` (0 warnings), `cargo test`. Commit: `proxy: a real server for health, models and who may call`.

---

### Task 4: A generation request, from the client to the engine and back

**Files:**
- Create: `src/proxy/generate.rs`, `src/proxy/queue.rs`
- Modify: `src/proxy/server.rs`, `src/proxy/tests.rs`

**Interfaces:**
- Consumes: `ServingCell`, `Sink`, `Limits`, `StreamReader`, `figures_of_answer`, `errors::*` (Tasks 2 and 3).
- Produces: nothing new outside `src/proxy/`. Every generation request sends events as `contract.rs` describes: `Refused` alone, or `Queued` … `Ended`.

The steps of the spec's "A generation request goes through these steps", with these additions:
- Request ids start at 1 and rise by one per generation request that passed "who may call".
- Step 2 failures send `Refused { model: None, status }`. Steps 3 and 4 before the queue, and a full queue, send `Refused { model: Some(asked or served), status }`. Model names in events are cut to 80 characters (on a character boundary).
- The stand-in for "the model served" in a name comparison is `Serving::Ready.model`; compare `to_lowercase()` forms.
- At its turn: `Started`, then steps 3 and 4 again. A refusal there ends with `Ended { Refused { status } }`.
- The engine call: `http://127.0.0.1:<engine_port><same path and query>`, method POST, headers `Content-Type` and `Accept` as the client sent them, `Content-Length` of the body read; a fresh connection, never reused; connect limit `limits.connect`.
- Of the engine's answer, pass on the status and the headers except `Server`, `Keep-Alive`, `Connection`, `Transfer-Encoding`, `Content-Length` (the server sets its own framing) and every `Access-Control-*`.
- An answer whose `Content-Type` starts with `text/event-stream` goes through a `StreamReader`; `Progress` at most every 500 ms and only when the count changed. Any other answer is copied for `figures_of_answer` up to 8 MiB (beyond: no figures); if its status is not 2xx no figures are looked for.
- Outcomes: status 2xx and the body ended cleanly → `Done`. Status not 2xx → `Failed { status }` (the body is still passed on whole). No connection, or it closed before a status → 502 `engine_unreachable`, `Failed { status: 502 }`. The body broke off after the status → `CutOff`. The client went away, waiting or generating, or did not take a piece for `limits.write_stall` → `Cancelled`, and the connection to the engine is dropped at once.
- Exactly one `Ended` per `Queued`, whatever happens, a panic in a handler included (a guard that sends on drop).
- The queue: one at a time in arrival order; `limits.waiting` may wait. `GET` routes never wait.

- [ ] **Step 1:** Look up, and note in the report: how the server notices a client that went away while a handler is still waiting (and that a handler future is dropped then), how to wrap a response body so that each piece is seen as it passes and its end or its drop is noticed, and how `hyper-util`'s client is told not to keep connections.
- [ ] **Step 2: The stand-in engine** (`proxy/tests.rs`): a server on port 0 scripted per test: answer whole or as events with a pause between them, hold the answer until the test releases it, close mid-answer, answer with a status and a JSON error, never accept. It records, per request, the path, the headers and the body it received, and whether its connection was closed by the peer before it finished. Fixtures are the probe's real bytes (spec, "What was found in the engine").
- [ ] **Step 3: Failing tests.**
  - Passing through: `a_whole_answer_passes_unchanged` (body and `Content-Type` equal; the engine got the same body bytes, `Content-Type`, a `Content-Length`, and no `Authorization` although the client sent one); `a_streamed_answer_arrives_piece_by_piece` (the client has read event 1 before the engine is released to send event 2); `the_engine_s_cors_and_server_headers_are_dropped`; `the_query_string_is_kept`
  - Review Focus 1 and 2: `expect_100_continue_is_honoured` (the client sends headers with `Expect: 100-continue`, waits for `100 Continue`, then the body; total time well under a second); `a_chunked_request_body_reaches_the_engine_with_a_length`
  - The body: `a_body_that_is_not_json_is_400`; `a_json_list_is_400`; `a_number_as_model_is_400_invalid_model`; `a_body_over_the_limit_is_413_and_the_refusal_arrives` (limit 1 KiB in the test); `a_body_that_stalls_is_given_up_on`
  - The model rule: `no_model_is_503`; `a_loading_model_is_503_with_retry_after`; `another_name_is_404_with_the_list`; `the_name_is_matched_ignoring_case`; `no_name_null_and_empty_mean_the_served_model`; `a_name_with_gguf_or_a_path_is_not_forgiven`
  - Review Focus 3: `a_connection_is_reused_after_a_404` (404, then a good request on the same connection); `a_connection_is_closed_after_a_413`
  - Review Focus 4: `an_engine_error_to_a_streamed_request_passes_with_its_status` (`Failed { status: 400 }`, body equal, no figures)
  - The queue: `requests_are_served_one_at_a_time_in_arrival_order` (three requests; the engine never has two at once; events `Queued` ×3 in order, then `Started`/`Ended` pairs in the same order); `the_queue_is_bounded` (limit 1 in the test: the third gets 429 `queue_full` with `Retry-After: 5`); `health_and_models_do_not_wait`; `a_request_is_checked_again_at_its_turn` (the cell is set to `Nothing` while it waits → 503, `Ended { Refused { status: 503 } }`)
  - Going away: `a_client_that_leaves_while_waiting_gives_up_its_place` (`Ended { Cancelled }`, the engine never sees it, the one behind it starts); `a_client_that_leaves_while_generating_frees_the_engine` (the stand-in sees its connection closed within 1 s; `Ended { Cancelled }`; the next request starts); `a_client_that_stops_reading_is_cancelled` (write stall 300 ms in the test; the stand-in keeps sending large pieces)
  - Failures: `an_engine_that_is_not_there_is_502`; `an_engine_that_closes_before_answering_is_502`; `an_answer_that_breaks_off_is_cut_off` (the client sees the connection end; `Ended { CutOff }`)
  - Events and figures: `a_streamed_request_reports_progress_then_exact_figures`; `progress_is_sent_at_most_twice_a_second`; `a_whole_answer_reports_its_timings`; `a_refused_request_sends_one_event`; `every_queued_request_ends_exactly_once` (run the cases above through one helper that asserts it); `ids_rise_by_one`; `a_long_model_name_is_cut_to_80_characters`
  - `a_generation_under_way_survives_a_port_change` (a streamed answer held half-way on the old port; a new listener is opened and called; the client still receives the rest)
  - `stop_with_a_request_in_flight_ends_it` (the thread ends within 2 s; the stand-in sees its connection closed)
  - One test with the real engine, skipped with a printed line when `LLAMA_SERVER` or `LLAMA_TEST_MODEL` is unset: `a_real_engine_answers_through_the_proxy` (start it with `LlamaFactory` on a scratch log path; a streamed chat with `max_tokens: 8` arrives as events ending with `[DONE]`; the `model` in the first event is the served name; `Ended { Done }` with exact figures).
- [ ] **Step 4:** Run; expected: fail. Implement. Run; expected: pass, three times in a row; the whole suite still takes seconds.
- [ ] **Step 5:** `cargo check` (0 warnings), `cargo test`. Commit: `proxy: generation requests are checked, queued, passed through and reported`.

---

### Task 5: The core opens the endpoint and says what is served; the app runs on the new proxy

**Files:**
- Modify: `src/core/mod.rs`, `src/core/state.rs`, `src/core/supervisor.rs`, `src/core/tests.rs`, `src/main.rs`, `src/ui/present.rs`, `src/ui/pages/machine.rs`, `src/ui/shell.rs`, `src/ui/tests.rs` (call sites and words only)
- Delete: `src/proxy/pump.rs`

**Interfaces:**
- `state.rs`: `pub use crate::proxy::PortProblem;` `EndpointState { Listening { port }, Unavailable { port, reason: PortProblem } }`. `Snapshot.pending_port` is removed. `pub fn port_sentence(port: u16, reason: PortProblem) -> String`: `Port <n> is in use` / `Port <n> can't be opened here` / `Port <n> can't be opened`.
- `CoreDeps`: `endpoint: EndpointState` is replaced by `endpoint: Arc<dyn Endpoint>` and `serving: ServingCell`. `CoreHandle::backend_port` is removed.
- `Supervisor::new(factory, bin, start_timeout, serving: ServingCell)`; `Supervisor::expect_load(&mut self)`.

Behaviour:
- **Serving.** The supervisor sets the cell itself, at the moment its state changes: `Ready { model: served_name, engine_port }` when the engine becomes ready; `Loading` when a start begins and in `expect_load`; `Nothing` in `stop` (before the engine is stopped, as the port was zeroed before) and on failure. The core calls `expect_load` wherever it stores a model in `launch` (at start-up when a model will be loaded; on `LoadModel` during the launch check). If that model is then not loaded (the engine program does not work, or the model is unloaded while waiting), the cell goes back to `Nothing`.
- **At launch** the core opens the saved port (the default one on first run) in `Core::new` and puts it in service at once: `Listening`, or `Unavailable` with the reason.
- **`SaveSettings`**, after `validate` and `may_change_folder`, and after the waiting save before it was dropped (its listener must be closed first, or its own port would be "in use"):
  - a listener is needed if the endpoint is `Unavailable`, or the new port differs from the one listening;
  - needed and `open` fails: if the new port differs from the saved one → reject, field `Port`, message `port_sentence(port, reason)`, nothing changes; if it is the saved one → go on without a listener, and the endpoint becomes `Unavailable` with the new reason;
  - the listener is kept with the save: applied at once, or held in `WaitingSave` while the engine program is checked;
  - when the save is applied: call the `Opened`, endpoint `Listening { new port }`; when it is rejected or replaced: drop it.
- **Shutdown:** `endpoint.stop()` first, then the downloads, then the supervisor (dropped) as today.
- `start_up` keeps its rule: the saved model is loaded only when not first run and the endpoint is `Listening`.
- **`main.rs`:** `proxy::start(serving.clone(), sink, Limits::APP)`; `sink` is a no-op until Task 6. If the proxy cannot start (no thread), the app runs with an endpoint whose `open` always fails with `Other` and prints the reason.
- **UI words:** `present::endpoint_text` and every place that named `PortInUse` use `port_sentence`; the `Open settings` links stay where they are. `present::field_note` no longer returns `Applies after restart`; the Settings form shows the saved port.

- [ ] **Step 1: Test tools** (`core/tests.rs`): `FakeEndpoint` — `open` fails for ports in a set the test controls, else returns an `Opened` that records "serving on <port>"; it records every `open`, every call, every drop unused, and `stop`. Every existing test's deps use it; none opens a real port.
- [ ] **Step 2: Failing tests.**
  - `the_saved_port_is_opened_at_launch`; `a_port_that_cannot_be_opened_is_reported_with_its_reason` (each `PortProblem`); `first_run_opens_the_default_port`
  - `the_saved_model_is_not_loaded_without_an_endpoint` (kept from before, on the new state)
  - `a_new_port_serves_as_soon_as_it_is_saved` (snapshot `Listening { 5000 }`, config written, the fake serves on 5000)
  - `a_port_that_cannot_be_opened_rejects_the_save` (error on `Port` with the sentence; nothing written; still listening on the old one)
  - `saving_the_same_port_opens_nothing`
  - `a_save_tries_a_blocked_port_again` (launch `Unavailable`; the port is freed; saving unchanged settings → `Listening`)
  - `a_save_goes_through_although_its_unchanged_port_is_still_blocked` (the display name is saved; endpoint still `Unavailable`; no error)
  - `a_waiting_save_holds_its_listener_until_it_is_applied` (engine program gated: the fake has opened 5000 but not served it; snapshot still on the old port; gate released → serving 5000)
  - `a_waiting_save_that_is_rejected_closes_its_listener` (the engine program turns out not to work → dropped unused, endpoint unchanged)
  - `a_newer_save_closes_the_listener_of_the_one_it_replaces` (order: the drop is recorded before the next `open`)
  - `the_cell_follows_the_engine` (`Nothing` → `Loading` on load → `Ready` with served name and the engine's port → `Nothing` on unload; `Nothing` after a failure)
  - `the_cell_says_loading_while_the_launch_model_waits_for_its_check` (engine program gated at launch with a saved model)
  - `the_cell_returns_to_nothing_when_the_launch_check_fails`
  - `the_served_name_has_no_commas` (model file `a,b.gguf` → `Ready { model: "a_b", .. }`)
  - `shutdown_stops_the_endpoint_before_the_engine`
  - `present.rs`: `each_port_problem_has_its_sentence`; the tests about `Applies after restart` are replaced by `the_port_field_has_no_note`.
  - `ui/tests.rs`: the tests on a taken port use the new state and pass unchanged in meaning.
- [ ] **Step 3:** Run; expected: fail. Implement, delete the pump and its tests (the behaviours they pinned are covered by Tasks 3 and 4, except answering a client that half-closed, which the spec drops). Run; expected: pass.
- [ ] **Step 4: By hand, debug build**, scratch settings folder (`LLM_MESH_CONFIG_DIR`), the owner's engine and model through `LLAMA_SERVER` / `LLAMA_TEST_MODEL`, a port other than 4010: `curl` `/v1/models` shows the served name; one streamed chat arrives piece by piece; a request for `gpt-4o` is a 404 with the list; change the port in Settings and see the footer and `curl` follow; hold a port with another program and see the save rejected with `Port <n> is in use`. Screenshots with the workspace script only. Report what was seen.
- [ ] **Step 5:** `cargo check` (0 warnings), `cargo test`. Commit: `the app serves through the new proxy; the port changes when it is saved`.

---

### Task 6: The core keeps the activity

**Files:**
- Create: `src/core/activity.rs`
- Modify: `src/core/mod.rs`, `src/core/state.rs`, `src/core/tests.rs`, `src/main.rs`, `Cargo.toml` (a date crate already in `Cargo.lock`, for the local time of day)

**Interfaces:**
```rust
// state.rs
#[derive(Clone, Copy, Debug, PartialEq)] pub struct TimeOfDay { pub hour: u8, pub minute: u8, pub second: u8 }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RequestState { Queued, Generating, Done, Cancelled, Refused { status: u16 }, Failed { status: u16 }, CutOff }
#[derive(Clone, Debug, PartialEq)]
pub struct RequestRow {
    pub id: u64,
    pub at: TimeOfDay,                 // local, when it arrived
    pub model: Option<String>,         // as asked; None if it could not be read
    pub state: RequestState,
    pub tokens: Option<u32>,
    pub tokens_exact: bool,
    pub tokens_per_sec: Option<f32>,
    pub duration: Option<Duration>,    // arrival to end, once ended
}
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Activity {
    pub in_flight: u32,
    pub queued: u32,
    pub average_tokens_per_sec: Option<f32>,
    pub recent: Arc<[RequestRow]>,     // newest first, at most 200
}
// Snapshot gains: pub activity: Activity

// core/mod.rs
pub struct Inbox { /* the core's message queue, before the core exists */ }
pub fn inbox() -> Inbox;
impl Inbox { pub fn request_sink(&self) -> crate::proxy::Sink }
pub fn spawn(deps: CoreDeps, inbox: Inbox) -> (CoreHandle, UnboundedReceiver<Arc<Snapshot>>);
// CoreDeps gains: pub clock: Arc<dyn Fn() -> TimeOfDay + Send + Sync>
```

Behaviour (spec, "What is recorded" and "App core contract"):
- `Queued` → a row `Queued`, `queued + 1`. `Started` → `Generating`, `queued − 1`, `in_flight + 1`. `Progress` → `tokens`, not exact. `Ended` → the final state, figures, `duration` = its `at` minus the `Queued` event's `at`; the counter it was in goes down. `Refused` → a row born ended, `duration` zero.
- Time of day is read from `clock` when the `Queued` or `Refused` event is handled.
- At most 200 rows; when one must go it is the oldest that has ended. The counters come from the events, never from the rows. An event for a row that is gone, or an id never seen, changes no row and never panics.
- `average_tokens_per_sec`: over the kept rows that are `Done` with exact figures and a known generation time, total tokens over total generation time; `None` without any. (Keep each such row's generation time beside it; it is not part of `RequestRow`.)
- `recent` is rebuilt only when a row changed, and shared between snapshots otherwise.
- A `Progress` event is published with the tick, like download progress; every other event at once.
- `main.rs`: `let inbox = core::inbox();` the proxy gets `inbox.request_sink()`; `clock` reads the machine's local time.

- [ ] **Step 1: Failing tests** (`activity.rs` unit tests over `apply(event, now)`; core tests through the inbox's sink):
  - `a_request_is_queued_generates_and_is_done` (states, counters at each step, tokens and speed from the figures, duration from the events' instants, the time of day from the clock)
  - `progress_shows_an_approximate_count`; `exact_figures_replace_the_approximate_ones`
  - `a_cancelled_request_leaves_the_queue_or_the_engine` (both cases: the right counter goes down)
  - `a_refused_request_is_a_row_born_ended` (with and without a model name; counters untouched)
  - `failed_and_cut_off_are_told_apart`
  - `rows_are_newest_first`; `the_201st_row_pushes_out_the_oldest_ended_one`; `a_request_still_waiting_keeps_its_row` (200 refusals after it)
  - `an_event_for_a_row_that_is_gone_is_ignored` and `an_unknown_id_is_ignored`; `counters_never_go_below_zero` (an `Ended` without `Started`, twice)
  - `the_average_weighs_long_answers_more` (10 tokens in 1 s and 90 in 3 s → 25.0); `approximate_rows_and_refusals_do_not_count`; `no_done_row_no_average`
  - `the_rows_are_shared_until_one_changes` (`Arc::ptr_eq` across two snapshots with a download tick between them)
  - core: `a_request_event_reaches_the_snapshot_at_once`; `progress_waits_for_the_tick` (no publish between ticks for `Progress` alone); `events_sent_before_the_core_runs_are_not_lost` (sink used between `inbox()` and `spawn`)
- [ ] **Step 2:** Run; expected: fail. Implement. Run; expected: pass.
- [ ] **Step 3:** `cargo check` (0 warnings), `cargo test`. Commit: `core: the last 200 requests and what the endpoint is doing`.

---

### Task 7: The Activity page

**Files:**
- Create: `src/ui/pages/activity.rs`
- Modify: `src/ui/app.rs` (`Page::Activity`, `Page::ALL` in the order Machine, Models, Activity, Settings), `src/ui/pages/mod.rs`, `src/ui/present.rs`, `src/ui/theme.rs` (sizes the page needs), `src/ui/tests.rs`

**Interfaces** (`present.rs`):
```rust
pub struct ActivityTiles { pub in_flight: String, pub queued: String, pub average: String }
pub fn activity_tiles(a: &Activity) -> ActivityTiles;          // "1", "2", "4.5 tok/s" or "—"
pub enum Tone { Normal, Busy, Muted, Danger }
pub struct RequestCells {
    pub time: String,        // "09:41:07"
    pub model: String,       // the name, or "—"
    pub served_by: String,   // "This machine", or "—" for a refusal
    pub duration: String,    // "12.4 s", "2 min 05 s", or "—" while not ended
    pub speed: String,       // "4.5 tok/s", "~4.4 tok/s", or "—"
    pub result: String,
    pub tone: Tone,
}
pub fn request_cells(row: &RequestRow) -> RequestCells;
pub const ACTIVITY_EMPTY: &str = "Requests to your endpoint show up here.";
```

Result words: `Queued` (Muted); `Generating` or `Generating · ~37 tokens` (Busy); `Done` or `Done · 52 tokens` (Normal; `~` if not exact; `1 token` in the singular); `Cancelled` (Muted); `Refused · 404` (Danger); `Failed · 502` (Danger); `Failed · cut off` (Danger). Durations under a minute have one decimal; from a minute on, `<m> min <ss> s`. Speeds have one decimal.

The page (spec, "Activity page"): three tiles labelled `In flight`, `Queued`, `Average speed`, built like the tiles of This machine; one white panel with a header row (`Time`, `Model`, `Served by`, `Duration`, `Speed`, `Result`) and rows 44 px high; time and numbers in the mono font; a `Generating` row has the busy dot before its result; a long model name is cut with an ellipsis and has a tooltip (the existing `truncated` widget); no hover fill, nothing clickable. In a window narrower than 860 px the `Served by` column is absent (the spec fixes only that it is absent at 760 and shown at 960; the threshold is this plan's). Empty: `ACTIVITY_EMPTY` with the endpoint address under it in mono; when the endpoint is unavailable, its sentence and an `Open settings` link instead. Icon: `IconName::Activity` if the library has it, else the chart icon it has.

- [ ] **Step 1: Failing tests.**
  - `present.rs`: `tiles_show_counts_and_the_average_or_a_dash`; `each_result_has_its_words_and_tone` (every state, with and without tokens, exact and not, one token); `durations_read_naturally` (0.0 s, 12.4 s, 59.9 s, 1 min 00 s, 2 min 05 s); `speeds_have_one_decimal_and_a_tilde_when_approximate`; `a_refusal_was_served_by_nobody`; `a_row_without_a_model_shows_a_dash`; `time_is_two_digits_each`
  - `ui/tests.rs`: `activity_is_the_third_page_and_settings_the_fourth` (sidebar order; `ctrl-3` → Activity, `ctrl-4` → Settings; Tab order follows); `the_empty_activity_page_says_where_to_send_requests`; `an_unavailable_endpoint_is_said_on_the_empty_activity_page_with_a_link`; `rows_show_what_the_snapshot_holds` (one row of each state: every word is on screen); `a_generating_row_has_the_busy_dot`; `the_served_by_column_goes_in_a_narrow_window` (960 wide: `Served by` shown; 760: not shown, and no two cells of a row intersect); `a_long_model_name_is_cut_and_has_its_tooltip`; `two_hundred_rows_are_all_reachable_by_scrolling`; `the_tiles_are_as_high_as_on_this_machine`
- [ ] **Step 2:** Run; expected: fail. Implement. Run; expected: pass.
- [ ] **Step 3: By hand, debug build**, as in Task 5: with a model loaded, send a streamed chat and look at the page while it generates and after; three at once; one for `gpt-4o`; one interrupted with Ctrl+C. Screenshots at 960 × 640 and 760 × 520 of: the empty page, a page with every kind of row, a row generating. Check them against the Paper tokens (panel, borders, text sizes, the danger and busy colours) and for anything cut, overlapping or misaligned. Fix what the look shows, each as its own commit.
- [ ] **Step 4:** `cargo check` (0 warnings), `cargo test`. Commit: `ui: the Activity page`.

---

### Task 8: Milestone verification

**Files:**
- Modify: `PLAN.md`, `TODO.md`, the M3 design where the build made a sentence false

No product code. A step that cannot be done is reported NOT VERIFIED, never as a pass. Screenshots only with the coordinator's script (it paints the app's own window; never capture the screen). A fresh scratch settings folder; the owner's `llama-server` and small model read-only; a port other than 4010; stop only processes you started, by process id. No stand-in programs named after system programs. Nothing is installed.

- [ ] **Step 1:** `cargo check` (0 warnings), `cargo test`, `cargo build --release`.
- [ ] **Step 2:** The spec's "How it is checked", steps 1 to 11, on the release build, recording for each the command or action, what was seen, and a screenshot where there is something to see.
- [ ] **Step 3:** Also on this build, since it was never tried: `Open folder` on the Models page opens the model folder in the file manager (one click; close the window it opened by its handle).
- [ ] **Step 4:** Confirm that nothing of a prompt or an answer is in `logs\`, in the settings folder, or in the app's console output of a debug run with one request.
- [ ] **Step 5:** Update `PLAN.md` (audit rows for `proxy/`, `core/`, `engine.rs`, `ui/`; the Architecture lines on the proxy; M3's status with what was verified by hand and what only by tests; tick M3 only if nothing failed, and state every gap) and `TODO.md` (close the M3 items; move the engine-readiness test gaps to M7; list what is left with its milestone; known limits after M3). Do not change the lines about the public DHT.
- [ ] **Step 6:** Commit: `M3: the real proxy and the Activity page` if ticked, else `docs: M3 status`.
