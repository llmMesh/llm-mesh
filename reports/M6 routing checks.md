# M6: checks of routing with three programs, 2026-12-26

Two copies of the app and `mesh-probe answer` on this PC, each with its own identity, met over the
public IPFS DHT in a new network. **All checks pass.**

- **Anna:** the app without a model. All conversations went to her endpoint.
- **Ben:** the app with the owner's `llama-server` and `Qwen3.5-2B-Q4_K_M`.
- **Probe:** says it has a model of the same name, and answers with a fixed text. Its answers are told
  apart by that text.
- **Build:** release builds of `e0a2009`. Port mapping off.
- **How:** streamed chats from a script; the switch was clicked with messages to the app's own window,
  and the pictures are painted by that window.

## Results

| Check | What was seen | |
|---|---|---|
| A conversation stays | two conversations of five turns each, taken in turns: one with Ben, one with the probe, for all five | pass |
| It is worth it | the conversation with Ben begins with about 55 facts: first piece after 6.26 s in turn 1, then after 0.45 to 0.50 s in turns 2 to 5 | pass |
| A machine goes without a word | the probe was killed. Its conversation's next turn was answered by Ben, 200 and whole, first piece after 5.9 s; the turn after that, 0.4 s | pass |
| A machine leaves in order | the next turn was answered by Ben, first piece after 0.3 s | pass |
| The machine with the engine quits | the long conversation's next turn was answered by the probe | pass |
| A member refuses | the probe has nothing at `/v1/completions` and says 404; Ben answered, the client got 200. The row reads *Served by* Ben, and its tooltip "Ben / Also sent to Probe" | pass |
| The setting off | Ben busy with 500 tokens: his second request waited 28.1 s and was answered by his own engine | pass |
| The setting on, clicked and saved in the window | the same second request was answered by the probe, first piece after 0.1 s; the first one went on undisturbed | pass |
| Marker word | in no file of the three folders and in no output; the invite code only in the two `networks.json` | pass |

## Again on the final code

The same script ran again on a release build of `e88adab`, after the fixes of the final review: the same
results in every row above but *A member refuses*, which was not repeated. The PC was slower this time
(first piece after 13.2 s in turn 1, then 0.53 to 0.92 s; 31.8 s of waiting with the setting off); why was
not looked into.

## Not checked

- The fix for a request that is itself at fault, with real engines. That the real engine answers 500 to
  such requests was seen; that two members with the same 500 end the search is tested with stand-ins.
- Two real engines with the same model, and two real PCs. Three programs on one PC share its address and
  its processor.
- A machine that dies after it has got the request and before its first word, with a real engine. The test
  with three whole machines does it with stand-ins (`a_node_that_dies_silently`).
- A long prompt that takes a real engine more than 30 s to read: after that its sign of life counts as the
  beginning of the answer.
- Linux: never built.
