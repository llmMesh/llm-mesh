# Server checks

What was tried for real with `llm-mesh-server` on 2026-12-30, beyond the tests of the repository. Three
release builds of the same code, numbered 0.2.0, 0.3.0 and 0.4.0, had the address of a stand-in for GitHub built in; the
engine was a stand-in too, which answers 20 words in 8 seconds and presents itself as llama.cpp. Linux, the two servers and the
Windows console were tried on commit `bdfbb9a`, the Windows service on `7400dbc`.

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

## Windows, as a service: 47 checks, all passed

On the owner's PC, Windows 10, with their consent, in a folder made for it. Only `service install`, `service remove`, starting, Windows'
own stop and the simulated crash ran as administrator; all else came from an ordinary console. The service, its process and the
folder were gone at the end.

The first try found a fault that no test could: **`service install` failed on every PC.** Windows wants the right to start
a service before it accepts "start it again" as a failure action, and the program had not asked for it. It took the service away
again, as it should, and said nothing useful about the reason. Both are corrected.

- `service install`: refused without administrator, beside a strange file, and a second time, each with its reason; the first two leave
  the folder's rights as they were. The service runs as `NT SERVICE\LlmMeshServer`, starts with Windows, and is started again 5 s after a failure.
- Rights: before, every account of the PC could read the folder and signed-in ones could write to it. With the service only its
  account, the one who installed it, administrators and SYSTEM have any, on the folder, the program, the settings and a program that an
  update brought. After `service remove` the service's account has none left, and the folder stays closed to the others.
- It listens on 127.0.0.1 only. `status`, `engine add --key` and `stop` work from an ordinary console. A console copy on the same
  settings is refused.
- `stop`, Windows' own stop and `service remove` during an answer: the answer comes whole. After `stop` Windows does not start it again.
- Its process killed: it runs again after 5 s.
- Update to 0.3.0 at the start, in 7 s with Windows' wait of 5 s; confirmed after 60 s. 0.4.0 killed three times: it goes back to
  0.3.0 by itself, and 0.4.0 is not tried again.
- `service install --config-dir` in a folder elsewhere, with a first start that updates itself: the service is kept, commands work with
  `--config-dir`, and `service remove` leaves that folder's rights as they were.
- `server.log` can be read from an ordinary console and holds neither the engine's key nor the invitation that was typed.

## Not tried

- The service starting with Windows, and a shutdown of Windows during an answer: the PC was not to be restarted. Windows 11 and
  Windows Server. The service in a network or with the LAN open.
- The unit file as it is, for the whole system, with its own account and `ProtectSystem=strict`.
- Two servers on two machines or in two homes. The network layer is the app's, unchanged by this.
- A LAN client on another machine, and a firewall between.
- An update from a real release: there is none yet with a server in it. The workflows have not run with the server's jobs.
