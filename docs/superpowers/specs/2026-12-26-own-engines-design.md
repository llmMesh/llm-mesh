# M9: engines are the user's own — design

Date: 2026-12-26. Status: approved by the owner. Points marked *(my call)* were not said by the owner.

## What and why

The owner, on 2026-12-26: "I don't want to bundle a single inference engine any more. Users will take care of
that themselves, and we only leave the possibility of using what they launch on their computer." How engines
are found: "detection with consent, or manual". And, of the first version of this design: "an address can be on
the LAN too. A friend's request does not change the model loaded on my computer. The models available to others
are those of the `/models` endpoint. No online model. No paid service."

So the app no longer brings, starts, stops or updates an engine, and no longer downloads or lists model files.
It finds what already runs on this computer, uses it once the user says so, and offers what it has loaded to
the user's networks.

**Goals**
- Whoever runs Ollama, LM Studio, llama.cpp, PolyStrata or another server that speaks the OpenAI API gets it
  into the app with one click, or by typing its address.
- Nothing of an engine is offered to a network before the user has clicked *Use* or added its address.
- A friend's request never loads, unloads or replaces a model.
- Several engines at once, each with several models.
- A friend's request can do nothing but generate text, whichever engine answers it.

**Not in it:** online models and paid services, not even for the user's own requests; searching the home network for
engines; starting or stopping an engine, or changing its
models; an engine's own API beside the OpenAI and Anthropic paths; Linux checks.

**It fails if** a friend's request changes what is loaded, if a request ends up at an online service, or if a friend's request can read a file, open an
address or use a tool on the machine that answers.

## Approaches

| | For | Against |
|---|---|---|
| **1. Found by the app, used with consent, or added by address** (the owner's choice) | One click for the usual engines | The app must know their usual addresses |
| 2. By address only | Least to build | One has to know the address |
| 3. Found and shared at once | Nothing to set | A model started for oneself is open to friends |

This replaces M7 (PolyStrata started by the app), which was built and is **not merged**. It also takes back
parts of M1, M2, M3 and M8. How machines find and reach each other (M4) stays as it is. Of M5 and M6 these change:
what a machine says of its models, one queue for the whole machine, "body and answer unchanged" for a friend's
request. M5's rule that a friend can't have a model loaded stays. M3 wanted no body ever changed: now the model's name is written
in, and what comes from a friend or a web page is made anew.

## Facts this rests on

Tried on this PC on 2026-12-26, or read in the engines' documentation or code (marked *read*).

- All of them list their models at `GET /v1/models` as `{"data":[{"id":…}]}`.
- **The list is not always what is loaded.** Ollama lists everything installed *(read)*; LM Studio does too when
  it loads on demand *(read)*; PolyStrata can *(read)*. A request then loads the model, and may push out another.
- **They tell what is loaded:** Ollama at `/api/ps`, LM Studio in `loaded_instances` at `/api/v1/models`, PolyStrata and
  `llama-server` with several models in each model's `status` *(all read)*.
- LM Studio, running on this PC, lists an embedding model like any other; `/api/v1/models` tells its `type`. It
  answers `200` with an `error` to paths it does not know: a status alone proves nothing.
- **`llama-server` names a model by the full path of its file**, in the list and in every answer, whole or
  streamed, whatever name the request gave. Passed on as it is, a friend would read the user's folder names.
- LM Studio's `/v1/responses` can be told to use remote MCP servers and to go on from an earlier answer by its id
  *(read)*. Ollama runs a web search for `{"type":"web_search"}` and passes models named `…cloud` to
  ollama.com on the user's account; `/api/tags` marks them with `remote_host` *(read)*. PolyStrata reads image
  files by path and has options of its own (seen in M7).
- When PolyStrata's engine died during a friend's streamed answer, the friend got the last lines of its log. No
  text of a prompt was in them.

## Finding engines

- The app asks `GET /v1/models` at `127.0.0.1` on the ports that engines use by default *(my call)*: 11434
  Ollama, 1234 LM Studio, 8080 llama.cpp and PolyStrata, 5001 KoboldCpp, 8000 vLLM, 1337 Jan, 4891 GPT4All,
  5000 text-generation-webui.
- An engine is whatever answers within 2 s with a JSON object whose `data` is a list of objects with a text `id`.
  At most 1 MiB is read and no redirect is followed. A list that is empty counts.
- **When:** at launch, and every 10 s while the Engines page is shown. Not otherwise: another program may own
  such a port, and would find a request in its log each time *(my call)*.
- **Its name:** `Server: llama.cpp` → llama.cpp; `/api/version` with a `version` → Ollama; `/api/v1/models` with
  `models` that have a `key` → LM Studio; else *Engine on port 8000*. What a friend's request may hold does not
  depend on it. What may be shared does, for Ollama and LM Studio: see *Sharing*.
- What is found and not yet used appears under *Found on this computer* with a button *Use*. Nothing is sent to
  it but these questions until then.
- **By address:** `8080`, `localhost:8080`, `192.168.1.20:11434` and `http://nas:8080/v1` all do. The address must be of
  this computer or of the home network (`10/8`, `172.16/12`, `192.168/16`, link-local, and their like in IPv6). A
  name is looked up, and every address it has must be one of these; the app connects to the one it checked. Public
  addresses and `https` are refused: *Only engines on this computer or your home network*. The app's own endpoint is
  refused too. An engine need not run to be added.
- What goes to another computer of the home network goes there unencrypted. The dialog says so *(my call)*.
- An engine that answers `401` or `403` is shown with *Needs a key* and a field for it. The key is kept in a
  file of its own, as the invite codes are, so that the settings file can be shown to someone. It goes only to
  that engine, and is never shown, logged or told to anybody.

## Using them

- The list of each engine in use, and what it has loaded, is read every 5 s. A refused connection makes it *Not
  running* at once; one on the home network gets 3 s to connect. An
  engine that is only slow to answer stays as it was while a request is with it, else goes after two misses.
- When it is back, so are its models.
- **Online models are left out altogether,** also for the user: those that Ollama marks with `remote_host`, any whose
  name ends in `cloud`, and any that an engine lists as `owned_by` `remote`, as Jan does those of paid services *(my call,
  2026-12-27)*. While Ollama does not say which these are, none of its models is used. A server that quietly
  passes requests on to a service cannot be told from an engine; the app cannot rule that out.
- **Name of a model:** the engine's `id`. If the `id` is a path, the file's name without `.gguf`. One that is
  empty, longer than 255 characters or holds control characters is left out. The engine is always asked by its
  own `id`: the proxy writes it into the request's `model`.
- **The same name at two engines** is one model: an engine that is free answers, first one that has it loaded, else the first in
  the list.
- Requests at an engine go **one at a time**, as today, with a queue for each engine: 32 of the user's own, 16 of
  members and 4 of one member. Two engines work at the same time. *(My call; engines that can take several at
  once would be faster with more. Left for later.)*
- **The user's own request for a model listed here is answered here,** also if the engine has yet to load it and a
  friend has it ready: the text stays with the user's own engines. Only the switch for a busy machine changes that *(my call)*.
- A request without a model's name: with one model here, that one answers; with several, it is refused with the list;
  with none here, the members' models count, as M5 has it. With Ollama a name will usually be needed.
- `POST /v1/…` paths that do not generate text, such as embeddings, go to the engine that has the model.
- A request that comes back to the app through an engine that points at it is refused: the proxy marks what it
  sends with a header `mesh-net-asked`, and its endpoint answers `508` to that mark.
- The app never sends the client's own `Authorization`, `Origin` or cookies to an engine.
- Speed and counts on Activity: from the engine's figures if it gives them, else counted, as today.

## Sharing

- **What members are offered is what the engines in use list at `/models` and have loaded.** No switch for each model:
  using an engine is the consent, and the switch *Answer for my networks* stays above it all.
- **Only what is loaded,** because a friend's request must not change that. An engine that says what is loaded is
  believed. One that does not is taken to have loaded what it lists only if it is known to list nothing else: a vLLM
  (by its `owned_by`), and a llama.cpp (by its `Server` header) that lists one model. The models of every other engine
  are for the user alone, marked *Only for you*, also a single one: GPT4All lists all that is installed, online models
  among it, and loads what a request names *(my call, 2026-12-27)*.
- So a model of Ollama is offered from when the user loads it until Ollama unloads it, by itself after five minutes
  without use.
- **Looked at again just before each friend's request is sent.** If the model is no longer loaded, the request is
  refused as for a model that is not here, and the friend's app tries another machine. This is also what keeps
  `llama-server` and PolyStrata, which answer any name with the model they have, from answering with another one. A
  model changed in the instant after that is not noticed.
- To members, a name that is not offered gets the same answer whether the model exists here or not.
- An embedding model (LM Studio says which) is not offered.

## What a friend's request may hold

The rules no longer depend on the engine, for the app may not know it. **The body is made anew from the parts that
are known.** The engine never gets the friend's own bytes, so a field written twice or in other capitals leads
nowhere.

- **Paths:** the four that generate text, as today. **Headers:** as today.
- **Kept:** what only shapes the text: messages, input, instructions, system, model, stream and its options, length,
  stop, temperature and the other sampling values, seed, penalties, logit bias, log probabilities, response format,
  tools, tool choice, reasoning and thinking. Of the chat template's values only `enable_thinking` and
  `reasoning_effort`. The plan has the list for each path and each level.
- **Left out without a word:** every other field, and every tool that the client does not run itself (`mcp`,
  `web_search` and their like). The model then simply does not have that tool. That way Codex and Claude Code, which
  send such things along, can work through a friend's machine *(my call; the plan looks at what they send)*.
- **Refused** with `400 field_not_allowed`, because the answer would be another one without it: a picture, sound or file
  that is not in the request; an earlier answer or stored item by its id; a kind of content that is not known; a
  schema that refers to something outside itself.
- **Pictures, sounds and files** are in the request only as a `data:` address, or as base64 where the kind of content
  says that it is base64. Bare base64 in place of an address is refused: it can be read as a path.
- `store` is always sent as `false`, so that LM Studio keeps no friend's text.

**A web page on `localhost`** has its body made anew in the same way, on every path: a page should not reach further than a friend. The
rest is as for the user's own programs: all models, the engine's own error texts. The user's own programs
send what they like; only the model's name is written in.
A page may use only the four paths that generate text, `/v1/messages/count_tokens` (by the rules of `/v1/messages`) and
`/v1/embeddings` (`model`, `input` as text or tokens, `encoding_format` and `dimensions`), without a query; any other is
`404`, `/v1/rerank` and `/v1/audio/speech` too *(my call, 2026-12-27)*.

And what goes back to a friend:

- `model` is the shared name, in whole answers and in each event of a stream. For that a friend's stream goes on
  in whole events instead of the pieces in which it came.
- **No error text of an engine**, with whatever status, inside a stream or in a `200`: such texts can name files. The
  status stays; the text is *The engine could not answer*, or *The engine refused the request* for a `4xx`. One is
  told apart, because programs act on it: *The conversation is too long for this model*. An error in a `200` counts as
  a failure of the engine. This closes what M7 left open.

## What machines tell each other

`PeerStatus` has `models`, a list, in place of `model`: each with its `name`, `running`, `waiting` and
`tokens_per_sec`. These count the engine that would answer for it, whichever model it is busy with, because that is
what a request would wait for; choosing a machine goes by them. The machine's own `running` and `waiting` stay beside
the list, counted once over all engines, for the Network page. At most 32 models, the first by name *(my call)*.
Only what is offered is in it, so there is no *loading* any more.
The path becomes `/peer/v2/status`, and the longest line 64 KiB, with room for two in the buffer. Nobody but
the owner has a copy of the app, so older ones need not be understood. `mesh-probe` follows.

M6's rules stay: a conversation is remembered for its model and member, a member that fails is passed over, and *Let
other machines help when this one is busy* now looks at the engines that have the model.

## What one sees

**Engines** takes the place of Models.

```
Engines                                              [Add by address]
┌──────────────────────────────────────────────────────────────────┐
│ ● Ollama       127.0.0.1:11434     Running                Remove │
│     qwen3:8b                       Loaded · offered to networks  │
│     gemma4:31b                     Not loaded                    │
│ ● vLLM         192.168.1.20:8000   Running                Remove │
│     qwen4-35b                      Loaded · offered to networks  │
│ ○ llama.cpp    127.0.0.1:8080      Not running            Remove │
└──────────────────────────────────────────────────────────────────┘
Your networks can use the models that are loaded. They never change what is loaded.

Found on this computer
┌──────────────────────────────────────────────────────────────────┐
│ LM Studio      127.0.0.1:1234    1 model                   [Use] │
└──────────────────────────────────────────────────────────────────┘
```

- With nothing found and nothing in use: *No engine found. Start Ollama, LM Studio, llama.cpp or another server on
  this computer, or add its address.*
- *Remove* only makes the app forget it. The engine goes on.
- **Network:** a machine's row shows its first model and *+2*, all of them in the tooltip; *Queue* and *Speed* are for
  all its engines together. In no network, the tiles say engines running, models, endpoint.
- **Footer:** *Ready* with at least one engine running, else *No engine*, which leads to Engines.
- **Settings** loses model folder, engine program and PolyStrata folder.
- **First run** asks for the name, then opens Engines.
- *Loading*, *Failed*, *Retry* and *Open log folder* go: the engine shows these itself.

## What goes

- **Code:** `engine.rs`, `process.rs`, `beside.rs`, `download.rs`, `catalog.rs`, `core/supervisor.rs`, `core/scan.rs`,
  `core/downloads.rs`, and the libraries that only they need.
- **Files stay.** The app deletes no model and no unfinished download that it once fetched. The settings that no
  longer mean anything are left out the next time the file is written.
- **M8:** the hand-out is the exe alone. Icon, single copy and no runtime to install stay.
- **Branch `m7-polystrata`:** taken over by hand: `names.rs`, the reading of Anthropic's counts, showing the
  rejected settings field, and as a start for the rules above its check of friends' fields and its hiding of error
  texts. The rest is dropped with the branch, once this is merged and the owner agrees.
- **`PLAN.md`:** engine boundary, models beside the exe, the catalog and M7 are marked as replaced.
  `AGENTS.md` still says that a local model engine is bundled; its new wording is put to the owner.

## Structure

- `src/engines/`: what an engine is, its address, looking for engines and following them. It owns the HTTP
  questions, off the core's thread, and reports to the core's inbox. Nothing else talks to an engine but the proxy.
- `src/core/`: which engines are used, what is offered; writes the proxy's table.
- `src/proxy/`: `Serving` becomes that table, a list of engines with their models; a queue for each; the body
  rules in a file of their own, without I/O.

## How it is checked

- **Tests:** stand-ins for each kind, made from the answers seen or documented above. Every rule for a friend's
  request, each with a request that must pass and one that must not. Two and three whole machines in one test, as
  now, with stand-in engines. No test looks at the usual ports: they are given to the search.
- **No friend's request changes what is loaded:** a stand-in for Ollama and one for LM Studio count what they were made
  to load, also when the user changes the model while the request waits.
- **By hand on this PC:** two `llama-server`, started by hand (the owner, 2026-12-27: only llama.cpp, not PolyStrata); LM Studio as it runs here; two
  copies of the app over the public network; an engine stopped and started again, also during an answer.
- **Not checked for real:** Ollama and the others are not installed here; a friend's PC; Linux.

## Left to the builder

How the list is drawn within the Paper style, how the questions are spread over time, and the
names of types and files beyond those above.
