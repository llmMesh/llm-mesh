# M9 Own Engines Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The app uses the engines that the user runs on this computer or the home network, offers what they have loaded to the user's networks, and no longer brings, starts or feeds an engine of its own.

**Architecture:** A new module `src/engines/` knows what an address is, asks an engine what it has, and follows the engines in use from a thread of its own; it reports to the core's inbox. The core keeps which engines are used and writes a table for the proxy in place of `Serving`. The proxy has one queue for each engine, makes the body of a friend's or a page's request anew, looks at the engine's list again just before a friend's request, and renames and cleans what goes back. The old engine code stays beside the new until Task 10 removes it, so that every task ends green.

**Tech Stack:** Rust 2024 (rustc 1.100), tokio 1.55, hyper 1.13 (client), axum 0.8.9, serde_json 1.0 (`raw_value`), gpui 0.3.0, gpui-component 1.1.0. No new dependency; `ureq` and what else only the removed code needs goes.

**Spec:** `docs/superpowers/specs/2026-12-26-own-engines-design.md`. Read it before any task; it is the authority where this plan is silent or wrong.

**Builder:** Opus 5.6 implements each task; a fresh reviewer checks each; one whole-branch review at the end. Branch `m9-own-engines` off `master`.

## Global Constraints

- The app is called LLM Mesh for now, never PolyStrata. Nothing that travels between machines holds the app's name.
- **A friend's request never loads, unloads or replaces a model. No online model is used by anybody.** An engine's address is of this computer or the home network.
- No engine key in `Debug`, a log, an error, an event, a snapshot or a status. No prompt or answer text there either.
- The body of a friend's or a page's request is never built as a `serde_json::Value`: one of 16 MiB can take a hundred times that. It is read where it lies (`&RawValue`), and only known fields are kept.
- The UI renders snapshots and sends commands; every text that depends on data comes from `src/ui/present/`. Widgets from `gpui-component` only.
- No automated test opens a connection outside `127.0.0.1`, looks at an engine's usual port, or uses the user's settings folder. The ports to look at are given to the search. LM Studio runs on this PC at 1234: agents leave it alone.
- `E:\polystrata\` outside this repository is the owner's: read only. Agents stop only processes they started, by process id.
- `cargo check --workspace --all-targets` prints no warning and `cargo test --workspace` passes at the end of every task. Before the first task: 863 app tests (1 ignored), 403 mesh-net, 59 mesh-probe.
- Small commits, each after its tests pass, ending with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`. Never `cargo fmt --all`: `crates/` is formatted by rustfmt, `src/` keeps its own shape.
- Constants, exact:

| What | Value |
|---|---|
| Ports that are looked at, on `127.0.0.1` | 11434, 1234, 8080, 5001, 8000, 1337, 4891, 5000 |
| When | at launch; every 10 s while the Engines page is shown |
| Following an engine in use | every 5 s |
| Answer to a question about models | within 2 s, at most 1 MiB, no redirect |
| Connecting | 1 s to this computer, 3 s to the home network |
| Slow answers until an engine counts as gone | 2 in a row, none counted while a request is with it |
| Engines in use | at most 16 |
| Queue of each engine | 32 own, 16 of members, 4 of one member |
| Models in a status | at most 32, the first by name |
| Longest status line, and the buffer for them | 64 KiB, 128 KiB |
| Longest name of a model | 255 characters |
| Mark of what the proxy sends to an engine | header `mesh-net-asked: 1`; a request that comes with it gets `508` |

- Texts, exact:
  - Page `Engines`. Buttons `Add by address`, `Use`, `Remove`. Heading `Found on this computer`.
  - `No engine found. Start Ollama, LM Studio, llama.cpp or another server on this computer, or add its address.`
  - `Your networks can use the models that are loaded. They never change what is loaded.`
  - State of an engine: `Running`, `Not running`, `Needs a key`. Of a model: `Loaded · offered to networks`, `Loaded` (this machine does not answer for networks, or is in none), `Not loaded`, `Only for you`, `Embeddings`.
  - Dialog: title `Add an engine`, field `Address` with `localhost:8080` as its example, field `Key` with `Only if the engine asks for one` under it; below, `What goes to another computer of your home network goes there unencrypted.`
  - `Only engines on this computer or your home network`; `That isn't an address`; `That is this app's own address`; `This engine is already in the list`; `You can use up to 16 engines`.
  - Footer: `Ready`, else `No engine` as a link to Engines.
  - To a friend: `The engine could not answer` (5xx, or an error in a `200`), `The engine refused the request` (4xx), `The conversation is too long for this model` (code `context_length_exceeded`), `'<field>' can't be used from another machine` (400, code `field_not_allowed`). To a page the last one reads `'<field>' can't be used from a web page`.

## What the body of a friend's or a page's request may hold

Kept fields by path. A name is compared exactly; one that is there twice is refused. **Every other field is left out.**

| Path | Fields |
|---|---|
| all four | `model` (written in by the proxy), `stream`, `stream_options`, `temperature`, `top_p`, `top_k`, `min_p`, `typical_p`, `seed`, `stop`, `frequency_penalty`, `presence_penalty`, `repeat_penalty`, `repetition_penalty`, `logit_bias`, `max_tokens`, `store` (always `false`, only on `/v1/responses` and `/v1/chat/completions`, only if it was there or on `/v1/responses`) |
| `/v1/chat/completions` | `messages`, `max_completion_tokens`, `response_format`, `tools`, `tool_choice`, `parallel_tool_calls`, `reasoning_effort`, `reasoning`, `verbosity`, `logprobs`, `top_logprobs`, `chat_template_kwargs` |
| `/v1/completions` | `prompt`, `suffix`, `logprobs`, `echo` |
| `/v1/responses` | `input`, `instructions`, `max_output_tokens`, `text`, `tools`, `tool_choice`, `parallel_tool_calls`, `reasoning`, `include`, `truncation`, `top_logprobs` |
| `/v1/messages` | `messages`, `system`, `stop_sequences`, `tools`, `tool_choice`, `thinking`, `output_config` |

- `chat_template_kwargs`: only `enable_thinking` and `reasoning_effort`.
- **Refused** if there and not `null`: `previous_response_id`, `conversation`, `prompt` on `/v1/responses`.
- **Messages and items:** `role`, `content`, `name`, `tool_calls` (`id`, `type`, `function` with `name` and `arguments`, `custom` with `name` and `input`), `tool_call_id`, `reasoning_content`, `reasoning`, `refusal`. On `/v1/responses` the kinds `message` (also without a `type`), `reasoning`, `function_call`, `function_call_output`, `custom_tool_call`, `custom_tool_call_output`, `tool_search_call`, `tool_search_output`, `additional_tools`, and of Codex's agents `agent_message`, `multi_agent_call`, `multi_agent_call_output`, `compaction_trigger`, which alone may have `author`, `recipient`, `action`, `prompt` and `text`, as plain values. `web_search_call` is left out; `item_reference` and every other kind is refused with `input`.
- **Content**, a text or a list of parts, by its `type`: `text`, `input_text`, `output_text`, `summary_text`, `reasoning_text`, `refusal`, `thinking`, `redacted_thinking`, `encrypted_content`, `tool_use`, `tool_result` and `search_result` (`title`, `content`; no `source`), both with content of their own, `tool_reference`; `image_url` (`image_url`, a text or an object with `url` and `detail`), `input_image` (`image_url`, `detail`), `input_audio` (`data`, `format`), `image` and `document` (`source` of `type` `base64` with `media_type` and `data`; for a `document` also `text`, and `title` and `context` beside it). `output_text` on `/v1/responses` gets `"annotations":[]`, whatever was there; a body may get longer by 64 KiB and a 32nd of its length that way (at least 3,800 texts), and texts after that which would get longer get none. On `/v1/messages` also `tool_addition`, by the rule for tools, and `{"type":"tool_removal","tool":{"type":"tool_reference","name":…}}`; in another shape they are left out. `fallback` is left out. Every other kind, `file` and `input_file` included, is refused with its name.
- **An address** (`url`, `image_url`) must be `data:<media type>[;parameters];base64,<base64>`, else the request is refused with that field's name. The parameters are left out: up to 256 characters, whatever they hold. `source.data` and `input_audio.data` must be base64 and nothing else. The ends of lines (CR, LF) are taken out of base64.
- **Tools** kept: `type` `function` or `custom`; on `/v1/messages` also without a `type`; on `/v1/responses` also `namespace` (its members by the same rule) and `tool_search` with `execution` `client`. Of a tool: `type`, `name`, `description`, `parameters`, `input_schema`, `strict`, `format`, `function`, `tools`, `execution`, `defer_loading` (`true` or `false`); on `/v1/chat/completions` one of the type `custom` also `custom` (`name`, `description`, `format`). Others are left out; `tools` that ends up empty is left out, with `tool_choice` if no item brought a tool that was kept. A `tool_choice` that names a tool that was left out is left out.
- **Free values** (a tool's input, arguments, a schema) are copied as they are; a name that is there twice is refused. **In a schema** a `$ref`, `$dynamicRef` or `$recursiveRef` that is a text and does not begin with `#` is refused, and an `$id` or `id` that is a text with a `:` or a `/` is left out. In other free values nothing is looked for: an engine only writes them into the prompt.
- A body whose nesting goes beyond serde_json's limit, or that is no JSON object, is `400 invalid_json`, as today.

## Rulings made in this plan

- **An engine keeps its place in the list** in which it was added; that is the order in which engines with the same model are asked, after those that are free.
- **An engine's name on the screen is saved** with its address, so that one that is not running has a name.
- **While an engine is asked for the first time** it is `Not running`; that lasts a moment.
- **A page's request** also loses fields that are not in the table: a page should not reach further than a friend.
- **`Loading` ends as an answer of the endpoint:** an engine that is loading just takes long, as its own API does.
- **The average speed of a model** in a status is over its rows that this machine served, by the rule of the Activity page.
- **A friend's request that arrives while the engine does not answer the second look** gets `503`, and its app tries another machine.

## Review Focus

- **A user who loads another model while a friend's request waits in the queue:** the request is refused, nothing is loaded back. Tasks 7 and 11.
- **An address that changes its meaning:** a name that first leads home and then to a public address; `[::ffff:8.8.8.8]`; `0.0.0.0`; `127.1`; `localhost.example.com`. Task 2.
- **An engine that answers slowly for a long time** because it reads a long prompt: it must not vanish from the list, and the answer must not break off. Task 3.
- **A streamed event split at any byte**, with `\r\n`, several `data:` lines or a text of several MiB in one event, on its way to a friend. Task 5.
- **A settings file of M8 with a model folder, an engine program and a last model:** loads, keeps name, port and switches, and lists no engine. Task 8.

---

### Task 1: What machines tell each other

**Files:** Modify `crates/mesh-net/src/wire.rs`, `crates/mesh-probe/src/{answer,ask}.rs` and its tests, `src/proxy/{statuses,members,choose}.rs`, `src/core/{machines,mod,state,supervisor}.rs`, `src/ui/present/network.rs`, `src/machine.rs`, and the tests that build a `PeerStatus`.

**Interfaces, produced** (`mesh_net::wire`):

```rust
pub const STATUS_PATH: &str = "/peer/v2/status";
pub const MOST_MODELS: usize = 32;
pub struct PeerStatus { pub name: String, pub sharing: bool, pub models: Vec<PeerModel>, pub running: u32, pub waiting: u32 }
pub struct PeerModel { pub name: String, pub running: u32, pub waiting: u32, pub tokens_per_sec: Option<f32> }
```

`ModelState` goes. In the app `Machine.models: Vec<String>` takes the place of `model`, and `MachineState::Loading` goes. One `Offer` for each model of a member; its `load` is the model's `running + waiting` plus what was sent to that member and is not in its status yet.

- [ ] **Step 1: Failing tests in `wire.rs`**

```rust
#[test] fn a_status_round_trips_with_several_models()      // two models with their own figures come back equal
#[test] fn the_longest_status_fits_a_line()                // 32 models, names of 255 four-byte characters, name of 64: to_line().len() <= 65_536, and StatusLines takes it
#[test] fn models_beyond_the_32_first_by_name_are_left_out()
#[test] fn a_model_with_a_bad_name_or_speed_costs_only_itself_when_sent()  // left out of to_line; received, it makes the status bad, as today
#[test] fn models_may_be_missing_or_null_but_not_an_object()  // missing/null = none
```

- [ ] **Step 2:** Run `cargo test -p mesh-net wire`; they fail to compile. **Step 3:** Implement; `STATUS_BUFFER` in `src/proxy/statuses.rs` becomes 128 KiB. **Step 4:** The app says a list with its one ready model, or an empty one; `mesh-probe answer` and `ask` follow.
- [ ] **Step 5: Failing tests in the app, then green**

```rust
// choose.rs
#[test] fn each_model_of_a_member_is_an_offer_of_its_own()     // busy with a (load 3), free for b: b's offer has load 0
// present/network.rs
#[test] fn a_row_shows_the_first_model_and_how_many_more()      // ["a","b","c"] -> model "a", more "+2", tooltip "a\nb\nc"; Queue from machine.waiting
```

- [ ] **Step 6:** Whole suite; commit `Machines tell each other of all their models`.

---

### Task 2: An address, and what an engine lists

**Files:** Create `src/engines/{mod,address,listing}.rs`, `src/names.rs` (from `m7-polystrata`, with the callers it had there in `src/proxy/generate.rs`, `src/core/machines.rs`, `src/network/invitation.rs`). Modify `src/main.rs` (modules).

**Interfaces, produced:**

```rust
// address.rs
#[derive(Clone, Debug, PartialEq, Eq, Hash)] pub struct Address { /* host as typed, lower case; port */ }
#[derive(Clone, Copy, Debug, PartialEq)] pub enum AddressProblem { NotAnAddress, NotAtHome }
impl Address {
    pub fn read(typed: &str) -> Result<Self, AddressProblem>;
    pub fn here(port: u16) -> Self;                 // 127.0.0.1
    pub fn is_here(&self) -> bool;                  // a loopback host
    pub fn port(&self) -> u16;
    pub async fn connect(&self) -> io::Result<TcpStream>;  // looks the name up, checks every IP, connects to one it checked
}
impl Display for Address                            // "127.0.0.1:8080"; also the Host header and the saved text
pub fn is_at_home(ip: IpAddr) -> bool;
// listing.rs, pure: from the bytes of the answers
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Kind { LlamaCpp, Ollama, LmStudio, Vllm, Other }
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Loaded { Yes, No, Unknown }
#[derive(Clone, Debug, PartialEq)] pub struct Listed { pub id: String, pub name: String, pub loaded: Loaded, pub is_embedding: bool }
impl Listed { pub fn is_offered(&self) -> bool }    // loaded == Yes && !is_embedding
pub struct Answers<'a> { pub models: &'a [u8], pub server: Option<&'a str>, pub ollama: Option<Ollama<'a>>, pub lm_studio: Option<&'a [u8]> }
pub struct Ollama<'a> { pub tags: &'a [u8], pub running: &'a [u8] }
pub fn read_listing(answers: &Answers) -> Option<(Kind, Vec<Listed>)>;   // None: this is no engine, or Ollama has not said which models are online
```

- [ ] **Step 1: Failing tests for addresses**, a table in one test each:
  - Read: `8080`, ` localhost:8080 `, `http://127.0.0.1:8080/v1`, `http://nas:8080/`, `192.168.1.20:11434`, `[::1]:8080`, `10.0.0.5:80`; a port is needed.
  - `NotAtHome`: `8.8.8.8:80`, `https://127.0.0.1:1`, `100.64.0.1:80`, `172.32.0.1:80`, `[2001:db8::1]:80`, `[::ffff:8.8.8.8]:80`, `0.0.0.0:80`, `224.0.0.1:80`.
  - `NotAnAddress`: empty, `localhost`, `a b:80`, `host:0`, `host:70000`, `http://user:pw@127.0.0.1:80`, `127.0.0.1:80/other?x=1`.
  - `is_at_home`: loopback, `10/8`, `172.16/12`, `192.168/16`, `169.254/16`, `fc00::/7`, `fe80::/10`, and those IPv4 mapped into IPv6; nothing else.
  - `connect` with a resolver given to it: `[192.168.0.2, 8.8.8.8]` is an error and connects to nobody.
- [ ] **Step 2: Failing tests for listings**, from these answers as they were seen or documented:

```json
{"object":"list","data":[{"id":"E:\\m\\Qwen3.5-2B-Q4_K_M.gguf","object":"model"}]}
{"models":[{"name":"qwen3:8b","model":"qwen3:8b"},{"name":"kimi:cloud","model":"kimi:cloud","remote_host":"https://ollama.com"}]}
{"models":[{"type":"llm","key":"a","loaded_instances":[{"id":"a"}]},{"type":"embedding","key":"e","loaded_instances":[]}]}
{"object":"list","data":[{"id":"q","object":"model","status":{"value":"unloaded"}}]}
{"error":"Unexpected endpoint or method. (GET /v1/models)"}
```

  Asserted: the first with `Server: llama.cpp` is `Qwen3.5-2B-Q4_K_M`, `Yes`; a `/`-path likewise, and `openai/gpt-oss-20b`, which is no path to a `.gguf`, stays whole; Ollama's online models are gone, those in `/api/ps` are `Yes`, the others `No`; a name that ends in `cloud` is gone for every kind; without good `tags` or `running` the result is `None`; LM Studio's `loaded_instances` decide, by `key`; `status.value` `loaded` is `Yes`, any other `No`; `owned_by` `vllm` gives `Vllm` and `Yes`; one model of an `Other` is `Yes`, two are `Unknown`; ids that are empty, blank, over 255 characters or hold an unfit character are left out; the last one is `None`.
- [ ] **Step 3:** Implement. **Step 4:** Suite. **Step 5:** Commit `What an engine's address may be, and what it lists`.

---

### Task 3: Asking and following engines

**Files:** Create `src/engines/{ask,follow}.rs`, `src/engines/tests.rs`. Modify `src/engines/mod.rs`.

**Interfaces, consumed:** Task 2. **Produced:**

```rust
#[derive(Clone)] pub struct Key(/* */);             // Debug prints "…"; Key::new(&str) -> Option<Key> (visible ASCII, 1 to 512)
#[derive(Clone, Copy, Debug, PartialEq)] pub enum Silent { Refused, Slow, NeedsKey, NoEngine }
pub async fn list(address: &Address, key: Option<&Key>) -> Result<(Kind, Vec<Listed>), Silent>;
/// The same with only the questions that this kind needs.
pub async fn list_again(address: &Address, key: Option<&Key>, kind: Kind) -> Result<Vec<Listed>, Silent>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] pub struct EngineId(pub u32);
#[derive(Clone, Debug, PartialEq)] pub enum News {
    Heard { id: EngineId, result: Result<(Kind, Vec<Listed>), Silent> },
    Found(Vec<(Address, Kind, usize)>),
}
pub struct Follower; // its thread is `engines`, with a current-thread runtime; dropping it ends the thread within 1 s
pub fn start(ports: Vec<u16>, busy: Arc<dyn Fn(EngineId) -> bool + Send + Sync>, news: Arc<dyn Fn(News) + Send + Sync>) -> io::Result<Follower>;
impl Follower {
    pub fn follow(&self, engines: Vec<(EngineId, Address, Option<Key>)>);  // in place of those before; new ones are asked at once
    pub fn look(&self, always: bool);               // once now, and every 10 s while `always`
}
```

- [ ] **Step 1: Failing tests** with stand-ins on ports of their own (a small HTTP server in `tests.rs` that records requests):

```rust
fn an_ollama_is_asked_for_its_list_its_tags_and_what_runs()   // exactly GET /v1/models, /api/version, /api/tags, /api/ps
fn an_engine_that_answers_200_to_everything_with_an_error_is_none()
fn a_redirect_is_not_followed()  fn more_than_1_mib_is_no_answer()  fn one_that_never_answers_is_slow_after_2_s()
fn a_401_and_a_403_need_a_key()  fn the_key_goes_as_bearer_and_into_no_debug()
fn news_comes_only_when_something_changed()
fn two_slow_answers_make_it_silent_but_none_while_it_is_busy()
fn a_refused_connection_is_told_at_once()
fn look_finds_only_engines_on_the_ports_given()  fn looking_stops_when_it_is_told_to()
fn dropping_the_follower_ends_its_thread()
```

- [ ] **Step 2:** Implement; the questions to one engine go one after the other, engines side by side. Every request has `mesh-net-asked: 1`. **Step 3:** Suite. **Step 4:** Commit `Engines are asked what they have, and followed`.

---

### Task 4: The body of a friend's request, made anew

**Files:** Create `src/proxy/body.rs`, `src/proxy/body/tests.rs`. Modify `src/proxy/mod.rs`.

**Interfaces, produced:**

```rust
#[derive(Debug, PartialEq)] pub enum BadBody { NotJson, NotAllowed(String) }   // the field or kind, at most 80 characters, made fit
/// `path`: one of wire::GENERATION_PATHS. `model`: what the engine calls it.
pub fn remade(path: &str, body: &[u8], model: &str) -> Result<Vec<u8>, BadBody>;
/// Only the model's name is written in; everything else stays byte for byte. For the user's own programs.
pub fn with_model(body: &Bytes, model: &str) -> Result<Bytes, BadBody>;
```

- [ ] **Step 1: Failing tests.** A table `(path, body, expected)` for each line of "What the body … may hold", each rule with one that passes and one that does not. Beside them, by name:

```rust
fn a_whole_request_of_each_path_comes_out_equal()              // one full example per path, compared as Value
fn what_codex_sends_comes_through()                            // instructions, input items of all kept kinds, namespace and client tool_search, web_search and client_metadata left out, include, reasoning
fn what_claude_code_sends_comes_through()                      // system as list with cache_control (left out), tools without type, thinking, tool_result with text and image, metadata left out
fn a_path_in_base64_letters_is_no_address()                    // image_url.url "/Users/anna/Pictures/scan"
fn a_field_in_other_capitals_is_left_out()                     // tools:[{"name":"web_search","Type":"web_search_20250305"}] has no Type
fn a_field_that_is_there_twice_is_refused()                    // also written once as "\u0075rl"
fn an_engine_s_own_options_are_left_out()                      // strata_mcp, options, ttl, integrations, mcp_servers, _strata_pin_resolved
fn a_schema_that_points_elsewhere_is_refused()                 // {"$ref":"http://…"}; "#/$defs/a" passes
fn sixteen_mib_take_little_more_than_twice_that()              // with the counter of src/proxy/tests/memory.rs, for one long text and for a list of a million short parts
fn with_model_changes_nothing_else()                           // spaces, order; "model" in any capitals: all go but the last, which becomes "model" with the name
```

- [ ] **Step 2:** Implement: at each object only the known names are held, as `&RawValue`; lists are gone through one item at a time and written out as they are read. **Step 3:** Suite. **Step 4:** Commit `A friend's request is made anew from what is known`.

---

### Task 5: The answer to a friend, renamed and cleaned

**Files:** Create `src/proxy/outgoing.rs` with its tests. Modify `src/proxy/reader.rs` (take over the reading of Anthropic's counts from `m7-polystrata`), `src/proxy/mod.rs`.

**Interfaces, produced:**

```rust
pub struct Outgoing { /* the shared name; what is held back */ }
impl Outgoing {
    pub fn of_stream(name: &str) -> Self;
    /// What can go on now: whole events only.
    pub fn feed(&mut self, piece: &[u8]) -> Result<Vec<u8>, TooLong>;
    /// What is left at the end. An event that was not finished is dropped.
    pub fn finish(self) -> Vec<u8>;
}
pub const LONGEST_EVENT: usize = 8 * 1024 * 1024;
/// A whole answer. `None`: it holds an error, or is no JSON object.
pub fn renamed(answer: &[u8], name: &str) -> Option<Vec<u8>>;
/// What a friend is told in place of an engine's error.
pub fn told(status: StatusCode, engines_text: &[u8]) -> Refusal;
```

- [ ] **Step 1: Failing tests**

```rust
fn the_name_is_replaced_at_the_top_and_in_response_and_message()   // "model", "response.model", "message.model"; not inside a text or a tool's arguments
fn a_stream_cut_at_every_byte_comes_out_the_same()                 // \n and \r\n, several data: lines, comments, [DONE]
fn an_error_event_keeps_its_kind_and_loses_its_text()              // {"error":{…"C:\\Users\\anna\\x"…}}, event: error, response.failed
fn an_error_in_a_200_is_no_answer()                                // LM Studio's {"error":"…"}
fn a_conversation_that_is_too_long_is_told_apart()                 // "exceeds the available context size", "prompt is too long", "context length"; 400 and 413
fn no_other_text_of_an_engine_is_in_what_is_told()
fn an_event_over_8_mib_ends_the_answer()
fn figures_of_anthropic_s_answers_are_read()                       // from m7-polystrata
```

- [ ] **Step 2:** Implement without a `Value`. **Step 3:** Suite. **Step 4:** Commit `What goes back to a friend names the shared model and no file`.

---

### Task 6: The proxy knows several engines

**Files:** Modify `src/proxy/{contract,choose,queue,generate,elsewhere,server,errors,report}.rs`, `src/core/{mod,activity,supervisor}.rs`, their tests.

**Interfaces, consumed:** Tasks 1 to 4. **Produced** (`contract.rs`):

```rust
#[derive(Clone, Debug, PartialEq)] pub struct ServedEngine { pub id: EngineId, pub address: Address, pub key: Option<Key>, pub kind: Kind, pub models: Vec<Listed> }
/// In place of `Serving`. The order is that in which they are asked.
#[derive(Clone, Default)] pub struct ServingCell(/* Arc<[ServedEngine]> */);   // set, get
pub enum Server { Here(EngineId), Member(PeerId) }
```

`Serving`, `NoChoice::Loading`, `model_loading` and `EngineKey` in the proxy go. Until Task 10 the supervisor's engine is one more entry, with `EngineId(0)`; ids of others begin at 1.

`choose(here: &[ServedEngine], busy: &dyn Fn(EngineId) -> bool, …)`: a named model that is listed here, loaded or not, is `Choice::Here { engine, id }`, a free engine before a busy one, then the order of the list; none named: the one model here, several → `SeveralModels`, none here → members' as today. `may_leave` counts only if every engine here that has the model is busy.

- [ ] **Step 1: Failing tests**

```rust
// choose.rs
fn a_model_listed_here_is_answered_here_though_a_member_has_it_loaded()
fn of_two_engines_with_the_model_the_free_one_answers_else_the_first()
fn without_a_name_one_model_here_answers_and_several_are_refused()
// proxy/tests
fn two_engines_work_at_the_same_time_and_each_one_request_at_a_time()
fn the_engine_is_asked_by_its_own_id()                    // asked "qwen3.5-2b-q4_k_m", body has the full path
fn embeddings_go_to_the_engine_that_has_the_model()
fn a_request_that_comes_back_marked_gets_508()
fn neither_authorization_nor_origin_nor_cookies_reach_an_engine()
fn an_engine_that_was_removed_finishes_its_answer_and_refuses_those_that_wait()
// core/activity.rs
fn figures_are_counted_for_each_engine_and_each_model()   // running/waiting by EngineId, average by model name
```

- [ ] **Step 2:** Implement: queues in a map by `EngineId`, made when first needed, dropped when the engine is gone and nobody is in it. `GET /v1/models` lists each name once. **Step 3:** The status that members hear: `models` from the offered ones, each with its engine's figures. **Step 4:** Suite. **Step 5:** Commit `The endpoint serves the models of several engines`.

---

### Task 7: Friends and pages at any engine

**Files:** Modify `src/proxy/{members,generate,answer,server}.rs`, `src/proxy/tests/{members,answers,routes}.rs`.

**Interfaces, consumed:** `remade`, `Outgoing`, `renamed`, `told`, `list_again`.

- [ ] **Step 1: Failing tests**

```rust
fn a_member_can_ask_only_for_what_is_offered()               // not loaded, unknown, embeddings: the same 404 as for a name that is not here
fn the_list_is_read_again_just_before_a_member_s_request()   // and not for the user's own
fn a_model_unloaded_while_the_request_waited_is_refused_and_never_sent()   // the stand-in's POST count stays 0
fn another_model_loaded_meanwhile_is_refused_too()           // llama-server's list has a new id
fn an_engine_silent_at_the_second_look_gives_503()
fn a_member_s_body_is_remade_and_a_page_s_too()              // strata_mcp left out; image by path 400 with the field's name; own program untouched
fn a_page_still_reaches_all_models_and_sees_the_engine_s_own_errors()
fn a_member_never_sees_a_path()                              // llama-server's answers whole and streamed, a 400, a 500, an error in a stream, an error in a 200
fn a_member_that_leaves_still_frees_the_engine()             // with the events held back
```

- [ ] **Step 2:** Implement: `find_model` for members on the offered ones; the body is remade once the turn has come, for the id is known then; the remade body counts towards `members_bodies`. **Step 3:** Suite. **Step 4:** Commit `A friend gets text from a loaded model and nothing else`.

---

### Task 8: The core keeps the engines

**Files:** Create `src/core/engines.rs`, `src/core/tests/engines.rs`, `src/engines/keys.rs`. Modify `src/config.rs`, `src/core/{mod,state}.rs`, `src/machine.rs`, `src/main.rs`.

**Interfaces, produced** (`state.rs`):

```rust
pub enum EngineRunning { Running, NotRunning, NeedsKey }
pub enum ModelShown { Loaded, NotLoaded, OnlyForYou, Embeddings }
pub struct EngineEntry { pub id: EngineId, pub name: String, pub address: String, pub running: EngineRunning, pub models: Vec<(String, ModelShown)> }
pub struct FoundEngine { pub address: String, pub name: String, pub models: usize }
// Snapshot: pub engines: Vec<EngineEntry>, pub found: Vec<FoundEngine>, pub engine_error: Option<&'static str>
// Command: UseEngine { address: String }, AddEngine { address: Hidden, key: Hidden }, RemoveEngine { id: EngineId },
//          SetEngineKey { id: EngineId, key: Hidden }, ShowEngines(bool), ClearEngineError
// Config: #[serde(default)] pub engines: Vec<SavedEngine>;  pub struct SavedEngine { pub address: String, pub name: String }
```

Names: `llama.cpp`, `Ollama`, `LM Studio`, `vLLM`, else `Engine on port <port>`. Keys are in `engine-keys.json` beside the settings, by address, written as `networks.json` is (0600 on Unix, through a temporary file, an unusable one set aside).

- [ ] **Step 1: Failing tests**

```rust
fn an_engine_found_is_used_only_after_the_click()            // before: not in the table, not in the status, no key asked
fn an_added_address_is_checked_and_each_refusal_has_its_text()   // the five texts; the own port on every loopback name
fn engines_come_back_after_a_restart_in_their_order()
fn an_engine_that_stops_keeps_its_entry_and_loses_its_models()
fn what_is_offered_follows_what_is_loaded()                  // status before, after loading, after unloading
fn removing_forgets_the_key_and_the_address_only()
fn an_old_settings_file_loads_and_lists_no_engine()          // M8's, with model_dir, engine_bin, last_model
fn no_snapshot_config_or_debug_holds_a_key()
fn the_page_shown_starts_looking_and_the_page_left_stops_it()
```

- [ ] **Step 2:** Implement; `Outside` gets `engine_ports: Vec<u16>`, empty in tests. **Step 3:** Suite. **Step 4:** Commit `The user's engines are kept, followed and offered`.

---

### Task 9: The screens

**Files:** Create `src/ui/pages/engines.rs`, `src/ui/pages/engines/add.rs`, `src/ui/present/engines.rs`, `src/ui/tests/engines.rs`. Modify `src/ui/{app,shell}.rs`, `src/ui/pages/{mod,network,machine,first_run,settings}.rs`, `src/ui/present/{mod,network}.rs`. Delete `src/ui/pages/models.rs`.

- [ ] **Step 1: Failing tests** for `present::engines` (every text above, for each state; sharing off or in no network → `Loaded`), then for the page at 960×640 and 760×520: the list, the empty state, *Use*, *Remove*, the dialog with each refusal at its field, a key field on an entry that needs one, a long model name cut with a tooltip, 40 models scrolling, focus order and names for screen readers.
- [ ] **Step 2:** Implement in the Paper style with the widgets that the Network page and its dialogs use. **Step 3:** Footer, tiles (`Engines running`, `Models`, `Endpoint`), your own row in a network, first run leads to Engines, Settings without folder and engine fields. From `m7-polystrata`, take over that a rejected settings field is scrolled into view (`rejected_saves`).
- [ ] **Step 4:** Suite; look at both sizes in the running app with a scratch `LLM_MESH_CONFIG_DIR`, a port other than 4010, and stand-in engines, by pictures of the app's own window only. **Step 5:** Commit `The Engines page takes the place of Models`.

---

### Task 10: The old engine goes

**Files:** Delete `src/{engine,process,beside,download,catalog}.rs`, `src/core/{supervisor,scan,downloads}.rs` and their tests. Modify `src/{main,machine,config,whole_machines}.rs`, `src/core/{mod,state}.rs`, `Cargo.toml`, `Cargo.lock`.

- [ ] **Step 1:** Remove the code, the commands, the settings and the snapshot fields that nothing uses any more, `LLAMA_SERVER` and `LLAMA_TEST_MODEL`, and the libraries and `windows-sys` features that only it needed. `whole_machines` gets its engines through `Config.engines` and stand-ins that list a model.
- [ ] **Step 2:** `rg -n 'llama-server|gguf|catalog|download|engine_bin|model_dir|polystrata' src Cargo.toml -i` shows only names of engines and the reading of a `.gguf` path.
- [ ] **Step 3: Test** `the_app_starts_no_program_and_writes_only_its_settings()`: a whole machine in a temporary folder, started and ended, leaves only files that the design names. **Step 4:** Suite; the release build still needs no runtime installed and shows its icon (the checks of M8's Task 3). **Step 5:** Commit `The app no longer brings, starts or feeds an engine`.

---

### Task 11: Whole machines with engines of their own

**Files:** Modify `src/whole_machines.rs`, `src/proxy/tests/mod.rs`.

- [ ] **Step 1:** Stand-ins that behave like Ollama and LM Studio: they list what is installed, tell what is loaded, load on request and **count what they were made to load**.
- [ ] **Step 2: Tests**

```rust
fn a_friend_s_requests_never_make_an_engine_load()     // 30 requests for loaded, unloaded and unknown names, while the owner changes the model: loads counted == the owner's own
fn ollama_unloading_takes_the_offer_away_and_loading_brings_it_back()
fn two_engines_at_ben_answer_anna_and_ben_at_the_same_time()
fn when_ben_s_engine_ends_cleo_s_answers()              // before the first byte
fn anna_never_reads_a_path_of_ben_s()                   // all bytes that Anna's client got, for all four paths
```

- [ ] **Step 3:** Whole suite three times, one after the other; each failure is explained. **Step 4:** Commit `Whole machines with engines like the real ones`.

---

### Task 12: The checks by hand, and the record

By the coordinator, on this PC, with a scratch settings folder, port mapping off, and two copies of the release build over the public network. The owner's programs stay open; nothing of theirs is stopped.

- [ ] **Step 1:** LM Studio as it runs here is found, named, and its embedding model is marked and not offered.
- [ ] **Step 2:** `llama-server` with the small test model and PolyStrata, both started by hand: *Use*, chats on `/v1/chat/completions`, `/v1/messages`, `/v1/responses`, whole and streamed, from here and from the second copy; figures on Activity beside the engines' own.
- [ ] **Step 3:** From the second copy: a picture inside the request, by path, by address; `strata_mcp`; no path in any answer. PolyStrata's list and memory are the same before and after.
- [ ] **Step 4:** Each engine stopped and started again, also during a friend's answer; `llama-server` restarted with another model while a request of the friend waits.
- [ ] **Step 5:** An engine at this PC's own address on the home network, instead of `127.0.0.1`.
- [ ] **Step 6:** `reports/M9 checks.md`; `PLAN.md` (engine boundary, models beside the exe, catalog, M7 replaced, M8 without an engine, M9 done, table of modules), `TODO.md` (limits that remain, among them: an engine that passes requests on in secret; Ollama may reload the *same* model with other options for a request that does not name the owner's context size; what was not checked). `AGENTS.md` only with the owner's approval. Commit `M9: the checks, and the record`.
