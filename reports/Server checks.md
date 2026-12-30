# Server checks

What was tried for real with `llm-mesh-server` on 2026-12-30, on commit `bdfbb9a`, beyond the tests of the repository. Three
release builds of the same code, numbered 0.2.0, 0.3.0 and 0.4.0, had the address of a stand-in for GitHub built in; the
engine was a stand-in too, which answers 20 words in 8 seconds and presents itself as llama.cpp.

## Linux, under systemd: 44 checks, all passed

Ubuntu 24.04 in WSL 2, with the archives of `tools/server-archive.sh`, as a transient unit of a user's systemd with the unit
file's restart and stop settings.

- The program needs glibc's own libraries and nothing graphical (`ldd`).
- First start, `engine add`, `network create`, `status`.
- LAN: closed at first; after `lan on` 401 without the key on every route tried, `/health` too, and 200 with it, at the
  machine's own LAN address; after `lan new-key` the old key gets 401.
- Private files have mode 0600.
- `stop` ends the unit and systemd does not start it again.
- 0.2.0 updates itself to 0.3.0 when it starts: same process, same mode, settings kept, confirmed after 60 s.
- 0.4.0 killed three times: the fourth start goes back to 0.3.0, and 0.4.0 is not tried again. `status` says why.
- `stop` and `systemctl stop` during an answer: the answer comes whole, a new question meanwhile is refused.
- GitHub silent: the server starts after 10 s. GitHub not there: at once.
- A second copy on the same settings is refused with code 1. No key and no invitation in the journal.

## Two servers in a network: 24 checks, all passed

Both in the same WSL machine, each with its own program folder and settings, over the real network layer.

- `network join` with the invitation from standard input, in quotes and with blanks. The invitation is not repeated.
- The second finds the first one's model and gets a whole answer from it. So does a client on the LAN of the second.
- The first is stopped while it answers the second: the answer comes whole. It comes back and is found again by itself.
- `set sharing off` and `on`, `network leave`.
- The terminal that a server runs in is closed during an answer: the answer comes whole, and the server ends with code 0.
- No code, key or friend's address in the logs.

## Windows, in a console: 17 checks, all passed

Windows 10, in a folder with a blank in its name, in no network.

- Commands, a second copy refused, `stop` during an answer, Ctrl+Break.
- 0.2.0 updates itself to 0.3.0: the first process starts the new program and passes its exit code on. Confirmed after 60 s.
- 0.4.0 killed three times: the fourth start goes back to 0.3.0, and 0.4.0 is not tried again.

## Not tried

- **The Windows service.** `service install` and `service remove` have never run against a real service manager, only against
  stand-ins in the tests. So nobody has seen: the rights on the folder, commands from an ordinary console, an update or a
  crash of the service, a shutdown of Windows during an answer. Needs a disposable Windows.
- The unit file as it is, for the whole system, with its own account and `ProtectSystem=strict`.
- Two servers on two machines or in two homes. The network layer is the app's, unchanged by this.
- A LAN client on another machine, and a firewall between.
- An update from a real release: there is none yet with a server in it. The workflows have not run with the server's jobs.
