# M9: engines that the user runs, 2026-12-27

The release build of `ed06539`, twice on this PC, each with a scratch settings folder, in one new network over the
public IPFS network, port mapping off: *Anna* (no engine, a settings file as M8 left it) and *Ben*. Ben's engines,
started by hand: llama.cpp (Vulkan, `b13721`) with the 2B test model at `127.0.0.1:8080` as `small-one`; the same
again at this PC's own address on the home network, with a key and without a short name for its model; and the
owner's LM Studio as it ran, with one embedding model, not loaded. By the owner's wish only llama.cpp and the small
model were used.

| Check | What was seen |
|---|---|
| The two find each other | within 12 s of the start |
| Finding engines | LM Studio and llama.cpp found and named; nothing used before *Use* |
| An address by hand | `Needs a key`; a wrong key: `That key was not accepted`; the right one: running |
| What a friend is offered | the two loaded models; LM Studio's is marked `Embeddings` and is not offered |
| Chat, messages, responses, whole and streamed | 12 of 12 from Anna, 12 of 12 from Ben; both engines asked at once by Anna: 12 of 12 |
| Speed on Activity | 166 to 190 tokens/s, as the engine's log has it; none for a whole answer on `/v1/responses` |
| Path, address, key in what Anna got | none, in 12 answers and their headers. Ben, whose engine it is, does see the path |
| Pictures by address, `file:` or path; an earlier answer by its id | `400`, and a trap that notes every fetched address noted none |
| `strata_mcp`, `lora`, a slot, a template, an `mcp` tool | left out, the answer came |
| A web page on localhost | chat works; speech and batches `404`; a picture by address `400`; a foreign page `403` |
| The engine ends during a friend's answer | the answer breaks off at once; the offer is gone after 5.7 s |
| It comes back with another model, the friend goes on asking for the old one | 89 requests, all `404`; the engine saw none; the new model was offered after 3.7 s |
| Swapped in less time than the app's own 5 s | 151 requests for the model that was gone, all refused (26 `503`, 125 `404`); the engine saw none |
| The end | Ben's app closed in 0.25 s, and Anna showed him offline at the next look, 1.5 s later |
| The key | only in `engine-keys.json`; not in the settings, the apps' output or the engines' logs |
| LM Studio | nothing loaded before, nothing loaded after |

The first answer of the second engine took 11.7 s: its own log has 9.4 s for the first 16 tokens, after which it was
as fast as the other.

Two tests that had each failed without a known cause (`a_dial_that_is_slow_…`, `a_node_that_dies_silently`) were
repeated 30 times each, with the owner's outbound firewall switched off: no failure. That does not prove that the
firewall was the cause; the first of them had failed twice in about 1,800 runs.

## Not checked

- **PolyStrata was not run with M9.** Its behaviour is known from its source and from stand-ins.
- Ollama, vLLM, KoboldCpp, Jan and GPT4All are not installed here: stand-ins made from their documentation and
  source. So "two different engines" was two of the same kind.
- An LM Studio with a chat model loaded.
- A computer in the home network that goes to sleep during an answer: only that the connection is watched is tested.
- An engine on another computer; two real PCs; Linux; the app with the outbound firewall on.
