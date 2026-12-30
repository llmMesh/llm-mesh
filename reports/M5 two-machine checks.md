# M5: checks between two machines, 2026-12-25

Two copies of the app on this PC, each with its own settings folder, identity and port, met over the
public IPFS DHT from an invite code alone. The copy without a model got its answers from the other.
Then a phone on mobile data asked the app, and answered it. **All checks pass.**

- **Build:** release builds of `af66e9e`; *Two apps* once more on `83e5f06`, after the last fixes.
  The phone's checks: app and probe of `83e5f06`, the last one with a probe that also has `--max-tokens`.
- **Phone:** Android 12, mobile data (LTE), Wi-Fi off, `mesh-probe` run from `adb shell`.
- **PC:** Windows 10, home line. Port mapping on, as the app has it by default.
- **Engine:** the owner's `llama-server` with `Qwen3.5-2B-Q4_K_M`, in one copy only.
- **How:** clicks went as messages to the app's own window, and the pictures are painted by that
  window. Requests were streamed chats sent to the endpoint of the copy without a model.

## Results

| Check | What was seen | |
|---|---|---|
| Finding each other | a new network and new identities: 11.3 s and 7.0 s until the model of the other is listed | pass |
| Two apps | 200, streamed, whole. One window shows the request *From* the other machine, the other shows it *Served by* that machine, with the same time, duration and result | pass |
| The client leaves in the middle | closed after 7 s: *Cancelled* in both windows | pass |
| Switch off, switch on | the other copy follows within about a second each way; meanwhile its row reads *Not sharing* and a request gets 503 `no_model_loaded` | pass |
| Leave | gone from the other window within 2 s; the leaver's `networks.json` is empty | pass |
| Quiet, 10 minutes | see below | pass |
| Closing the app | 0.3 to 1.1 s, and no engine is left | pass |
| Marker word | in no file of either settings folder and in no output, `engine.log` included; the invite code only in `networks.json` | pass |
| The phone asks | asked 1.8 s after its start, over a direct link (QUIC, IPv4); 200, whole, 115 pieces in 17.6 s. The app's row: *From* `phone`, *Served by* This machine, `Done · 120 tokens` | pass |
| The phone answers | the app listed its model within 3 s; the answer came whole in 1.0 s, *Served by* `phone` | pass |
| The phone answers slowly, and the client leaves after 8.2 s | the phone stopped at once (`outcome=left`), 8.0 s after the request reached it; *Cancelled* in the app | pass |
| Nothing left on the phone | no file and no process | pass |

- **Quiet:** the app shows no such figures, so a `mesh-probe run` with the same node was a third member
  for 610 s. It had 4 connections at five minutes (limit 60), and up to 141 for a moment at its start.
  It received 6.8 MB and sent 1.1 MB, most of it at the start; only the content of streams is counted.
  The two apps had 18 and 21 TCP connections at the start, and 2 and 1 from the third minute on. Their
  QUIC connections cannot be counted from outside.
- **Two questions of the phone did not end.** Without a limit this small model went on thinking: the first
  run was cut by the time limit of the script, the second by the probe's own 300 s, after 3,984 pieces
  over one direct link. Both times the engine stopped and the row read *Cancelled*. The probe got
  `--max-tokens` for this, and the third run is the one in the table.
- **Marker word and code, again:** the prompt is in no file of the app's settings folder or output, and
  the code only in `networks.json`.
- **A first run did not count.** `LLAMA_TEST_MODEL` was set in the environment, so both copies loaded
  the model and each answered itself. The runs above are without that variable.

## Found while building, by the tests with two whole machines

- A node that ended did not close its QUIC connections: when the asker quit or left, the other
  machine's engine went on for nobody. Fixed (`e9b670c`).
- When two members dial each other at once, one connection is one too many. A request opened on it just
  before it was closed was lost, with a 502. Fixed (`c5e1470`).

## Not checked

- Two real PCs. Two copies on one PC share its address, its clock and its processor.
- Linux: never built. Windows' firewall switched on.
- A port really opened by the router.
- More than one other member with the same model on real nodes.
