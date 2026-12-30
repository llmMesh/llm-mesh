# M8: the app as it is handed out, 2026-12-26

The release exe with the Vulkan build of llama.cpp (`b13721`) in `engine` beside it, in a new folder
`Essai été 1\LLM Mesh`, with a bare `PATH`, without this PC's `$LLAMA_SERVER`, and a scratch settings folder.

| Check | What was seen |
|---|---|
| It finds its engine | started `engine\llama-server.exe` of its own folder; model ready 3.6 s after the start |
| Chat | two answers of 400 tokens at 183 tokens/s, on the RTX 3060 Ti |
| Nothing to install | the engine's `msvcp140`, `vcruntime140` and `vcruntime140_1` came from its own folder; the app itself loads no C++ runtime |
| A second start | ended after 0.02 s with 0, the first one went on, one window |
| Closing | ended with 0; only its own files in the settings folder, nothing new beside the exe |
| Icon | in the window, drawn from the exe |

## Not checked

- A Windows that was never used for development. This PC has the runtime installed; that the app needs none is
  read from the files each program loaded. A friend's PC is that check.
- A PC without a graphics driver, and AMD or Intel cards. The engine's processor mode was timed at 16 tokens/s.
- The first start through a virus scanner on a slow disk. The very first start of the engine took 21.7 s here.
