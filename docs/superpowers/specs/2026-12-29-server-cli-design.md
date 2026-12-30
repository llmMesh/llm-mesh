# LLM Mesh on a server, without a window — design

Date: 2026-12-29. Status: outline approved by the owner in chat; the owner asked for design, plan and implementation to
follow without a further stop. Points marked *(my call)* were settled while writing it down.
The request: https://github.com/llmMesh/llm-mesh/issues/2

## What and why

The app always opens a window. On a server it cannot even start: the published 0.2.0 for Linux needs `libxcb`,
`libxkbcommon` and `libxkbcommon-x11`, and ended with code 127 on a Debian 13 without them (tried 2026-12-29), also with
`--self-check`. The owner wants a process that runs in the background day and night on Linux and Windows, needs nothing
graphical, and is steered by commands.

**Goals**
- A second program, `llm-mesh-server` (working name), with the same core: networks, engines, routing, endpoint.
- The same file is the process and the command that talks to it.
- Runs in the foreground by default; as a Windows service after `service install`; under systemd with a file we supply.
- Updates itself when it starts.
- Can listen on the LAN, with a key.

**Not in it:** steering from another machine, a web page, HTTPS, `.deb` packages, a LAN switch in the window, JSON output,
Linux on ARM, moving the settings of the app with a window (https://github.com/llmMesh/llm-mesh/issues/3).

**What would make it a failure:** a release that needs graphical libraries again; a server that does not come back after an
update; an endpoint open to the LAN without a key; an invitation or key in a log, an error, the process list or a shell's
history; answers cut off by an ordinary stop.

## What the owner decided (2026-12-29)

- A second program without the graphical part, for both systems.
- Listening on `0.0.0.0` is an option. Its key is mandatory.
- On Windows the service is installed by an argument of the program. By default it runs without being a service.
- On Windows and Linux it updates itself when the program starts.
- Its settings are beside the program, and an option puts them elsewhere, `/etc` for example.
- The documentation has an example of a systemd file.
- Told in chat and not objected to: the commands below, a stop that waits two minutes at most, a limited account for the
  Windows service, secrets never on the command line, window and server never at once on the same settings.

## Approaches

1. **A second program from the same code** (picked by the owner). Two downloads per system.
2. One program for all. The graphical libraries are linked by gpui, so Linux would need a changed gpui; and a Windows
   program built for a window does not hold the console that starts it.
3. A process without commands, steered by files and restarts. Least work, but codes would be typed into files and nothing
   would show whether it runs.

How a command reaches the process *(my call)*: a Unix socket or a Windows named pipe. Not a port on `127.0.0.1`: every
account of the computer can reach that, and a port left free by a server that stopped can be taken by another program.

## Commands

```
llm-mesh-server [run]                     runs in the foreground; Ctrl+C stops it
llm-mesh-server status                    endpoint, networks, machines, engines, requests in progress, version
llm-mesh-server stop                      lets the answers in progress finish
llm-mesh-server network list
llm-mesh-server network create NAME       and prints its invitation
llm-mesh-server network join [--name NAME] [--file PATH]
llm-mesh-server network leave NAME
llm-mesh-server network invite NAME       prints the invitation
llm-mesh-server engine list               those used, and those found on this computer
llm-mesh-server engine add ADDRESS [--key | --key-file PATH]
llm-mesh-server engine remove ADDRESS
llm-mesh-server engine key ADDRESS [--key-file PATH]
llm-mesh-server set name NAME
llm-mesh-server set port NUMBER
llm-mesh-server set sharing|router-port|overflow|updates on|off
llm-mesh-server lan on|off|key|new-key
llm-mesh-server service install|remove    Windows only
llm-mesh-server version | help
```

- `--config-dir PATH` goes with every command, before or after it. English, as everywhere in the app.
- `join` asks for the invitation without showing it; `--file` reads it from a file; if standard input is no terminal, it is
  read from there. `--key` and `engine key` do the same for an engine's key. An empty key takes the present one away.
- An argument too many is refused, and **no message repeats an argument that was not understood**: it may be a code. An
  argument to `join` gets: "Don't put the invitation on the command line: it stays in the history. Run
  `network join` and paste it." For that reason the parser is our own *(my call: the usual ones quote what they refuse)*.
- A network is named by its name; if two have it, by its number in `network list`, as `#2`. An engine by its address as in
  `engine list`.
- Exit code 0: done. 1: refused or failed. 2: wrong arguments. 3: no server runs with these settings.
- Results go to standard output, errors to standard error. An invitation or the LAN key is printed only by the commands
  that exist to print it (`network create`, `network invite`, `lan on`, `lan key`, `lan new-key`).
- Commands other than `run`, `service`, `version` and `help` need the process *(my call: two ways to change the same files
  would have to agree)*. Without it: "No server runs with the settings in <folder>. Start it with `run`." If the app with a
  window has the folder: "The app with a window is using the settings in <folder>."

## Settings

- `--config-dir`, else `LLM_MESH_CONFIG_DIR`, else the folder `config` beside the program (its real place, links followed).
  Created with mode 0700 on Linux. The files are those of the app, so that a folder can be used by either.
- If the folder cannot be made or written to, `run` ends with code 1, names the folder and points to `--config-dir`.
- On Windows a settings folder that `run` makes is closed to the computer's other accounts: only its user, administrators
  and SYSTEM get in. `C:\llm-mesh` would let everybody read the codes. A folder that is there already is left as it is.
- **A settings file that is there and cannot be read, or is damaged, stops the start** with code 1 and its name, and is not
  touched *(my call)*. The app moves such a file away and starts anew; here nobody would see that the server is in no
  network any more, and one `run` as root would be enough for it.
- There is no first run to click through: the name is the computer's name, else `server`; the rest is as in the app. No
  engine is used before `engine add` (owner's rule of 2026-12-26).
- **One at a time.** The server that finds the folder in use waits up to 10 s for the other to close, then ends with code 1
  and says which one it is. The app with a window that finds a server there says so in a message box (Windows) or a
  notification (Linux) and ends; today it would start beside it. Two windows behave as before.

## Being steered

- **Linux:** a socket `control.sock` with mode 0600 in the settings folder, so the account of the server and root. As with
  `app.sock`, reached through a handle on the folder, for its path may be too long.
- **Windows:** a named pipe with a random name, written to `control.json` in the settings folder at each start. It refuses
  other computers, is the first of its name, and lets in the server's account, administrators, SYSTEM and, for a service,
  the user who installed it. So nobody needs an elevated console for daily commands.
- One JSON line each way, at most 64 KB; the server gives the text to print and the exit code. A client has 10 s to send its
  line. Commands that change something are handled one after the other; `status` and `stop` wait for nobody. A command waits
  up to 30 s for its answer, `stop` up to 150 s.
- It is open from the start on, before the update. Until the core runs, `status` says what the server is doing ("Starting:
  looking for a new version") and commands other than `stop` get "The server is still starting. Try again in a moment."
  While it stops, `status` says how many requests are left. A second `stop` waits along with the first.
- `network create` and `network invite` wait up to 20 s for the address of this server, which belongs in the invitation. If
  it is not known by then, they print the invitation without it and say on standard error that it works, and that
  `network invite` gives a better one later.

## Left alone

If the endpoint's port is taken, or the node has failed, the server stays up, says so in the log and in `status`, and tries
again every 30 s and every 60 s *(my call: an exit would look like a failed update, and nobody is there to press Retry)*.
- Request and answer hold secrets: they are never logged, and their `Debug` hides them.

## Stopping

SIGTERM, SIGINT, Ctrl+C, closing the console, `stop`, and the stop and shutdown of Windows' services all do the same:

1. Members are told that this machine does not share, as before an update; new requests get 503 with `Retry-After`.
2. Requests that were let in are finished, up to 120 s. Then what is left is cut off, and the log says how many.
3. Endpoint, node and core end as in the app, and the program ends with code 0.

A second signal ends the wait. Windows gives a closed console about 5 s, whatever we want: the documentation says so.

## Updates

**When.** At each start, before the endpoint opens, unless `set updates off`. A server that runs for months keeps its
version; the daily check of the app still runs, and `status` says "Version 0.4.0 is available. It is installed at the next
start." The log says it once per version.

**Which.** As in the design of 2026-12-28, with files of its own: `llm-mesh-server-v<version>-linux-x64.tar.gz` and
`llm-mesh-server-v<version>-windows-x64.zip`, holding `llm-mesh-server` or `llm-mesh-server.exe`. The Linux archive has one
folder at its top; the program is taken only from `llm-mesh-server-v<version>-linux-x64/llm-mesh-server`, a plain file.
A version that failed here (`failed_update`) is not tried again. Builds with debug assertions never update, unless the
address of a stand-in is built in *(my call: a build in progress would replace itself)*.

**How.**
1. The lock of the settings folder is held up to the hand-over in step 5. The new program takes it anew.
2. GitHub has 10 s to answer, the download 5 minutes in all. If either fails, or the program's folder cannot be written to,
   the log says so and the server starts with the version it has.
3. Size, SHA-256 and `--self-check` as in the app; on Linux the new file gets the mode of the old one before that. Then the
   program is swapped as in the app.
4. `update.json` in the settings folder is written before the swap: from, to, and how often the new one was started.
   Without it there is no swap.
5. The new program takes over. Linux: `exec`, same process id, same arguments. Windows in a console: the old process starts
   the new one in the same console, waits, and passes on its exit code. Windows service: the process ends with an error
   and Windows starts the service again after 5 s, which leaves an entry in the event log.
6. The new one counts its starts in `update.json`. Once it has run for 60 s, or is stopped in an orderly way before that,
   the note is removed. `.old` goes then or, while the old process still waits in a Windows console, at a later start.
7. **Going back.** If it is started for the fourth time and never got that far, it puts `.old` back, remembers the version
   as failed, and hands over to the old one in the same way. *(my call: four, so that a power cut or two is no failure)*
   It needs something that starts it again, systemd or Windows' services; in a console that is the user. Windows refuses a
   rename over a running program, so it goes as in the swap: a hard link `.failed` to the running one first, or two renames
   where there are no hard links. `.failed` is deleted at a later start.

The service must therefore be able to write to the program's folder. The systemd file and `service install` see to it.
The path of the program is read once, at the start: on Linux it is no longer right after the swap.

**Limits.** A new version that ends before it reads `update.json` is caught by the self-check only. GitHub is trusted, as
decided on 2026-12-28; here nobody clicks, so a bad release reaches every server at its next start.

## On the LAN

- `lan on` makes the endpoint listen on `0.0.0.0` instead of `127.0.0.1`, same port, without a restart. IPv4 only. It
  prints the address and the key, and reminds of the firewall. The switch is `lan` in `config.json`, off at first.
- **The key** is 32 random bytes as hex after `sk-`, made at the first `lan on`, kept in `lan-key.json`, private like
  `networks.json`. `lan off` keeps it; `lan new-key` replaces it, and the old one stops working at once. If it cannot be
  saved, the LAN stays closed.
- **Who needs it:** every connection whose other end is not a loopback address, on every route, `/health` too. It comes as
  `Authorization: Bearer` or `x-api-key` *(my call: Anthropic's clients send that)* and is compared in constant time.
  Without it: 401 with `WWW-Authenticate: Bearer`, before anything of the body is read. The one exception is the
  question a browser asks before a request (`OPTIONS`), which cannot carry a key and tells nothing.
- With the key, any `Host` and any web page's `Origin` will do. Connections from this computer keep today's rules, no key,
  loopback `Host` and `Origin` only.
- At most 48 of the 64 connections may be the LAN's, so that programs on the server always get in.
- The key never leaves for an engine or a member: the endpoint already sends neither `Authorization` nor other headers on;
  a test covers `x-api-key`.
- **Windows** lets one program have `127.0.0.1` and another `0.0.0.0` at the same port. So there the narrow listener stays and
  the wide one is opened beside it. On Linux the narrow one is closed, and only then the wide one opened. If the wide one
  cannot be opened, the command says why and all is as before.
- Switch and key are looked at for each request, not only for each connection: after `lan off` or `new-key` a LAN connection
  that is still open gets no further answer. One that is running is finished.
- The app with a window, given such a folder, listens in the same way *(my call: the switch belongs to the settings)*.
- **The documentation warns:** HTTP is not encrypted; on a rented server `0.0.0.0` can be the whole internet; and a reverse
  proxy on the same computer makes everybody look local, so it must check who comes in.

## The Windows service

- `service install [--config-dir PATH]`, from an elevated console, else it says so and ends with code 1. Name
  `LlmMeshServer`, shown as "LLM Mesh server", started with Windows, account `NT SERVICE\LlmMeshServer`: no
  password, few rights. It starts at once.
- **The program needs a folder of its own:** with anything in it but the program's files and the settings, `install`
  refuses and says so. For the folder and all in it, now and later, `install` sets who gets in: the service's account, the
  installing user, administrators and SYSTEM, and nobody else. Else any account of the computer could read the codes and
  replace the program; and rights on the one file would be gone after the first update.
- A `--config-dir` elsewhere is only opened to the service's account in addition.
- Windows starts it again 5 s after a failure, also after an exit with an error. For a shutdown it asks for 150 s.
- A second `install` says that it is installed. `remove` stops it, deletes it and takes its account's rights
  away; the settings stay, and so does the closed folder.
- It reports to Windows that it runs before it looks for an update, which can take minutes.
- The service runs the hidden command `service-run`. Started by hand, it explains itself and ends.
- `service` on Linux: "On Linux, systemd does this: see llm-mesh-server.service in the archive."
- The firewall is not touched; the documentation has the command.

## Linux: systemd

`package/llm-mesh-server.service`, in the archive and word for word in the documentation:

```ini
[Unit]
Description=LLM Mesh server
Wants=network-online.target
After=network-online.target

[Service]
User=llm-mesh
ExecStart=/opt/llm-mesh/llm-mesh-server run
Restart=on-failure
RestartSec=5
TimeoutStartSec=infinity
TimeoutStopSec=150
LimitNOFILE=8192
NoNewPrivileges=yes
PrivateTmp=yes
ProtectHome=yes
ProtectSystem=strict
ReadWritePaths=/opt/llm-mesh

[Install]
WantedBy=multi-user.target
```

The documentation has the steps: an account without login, the folder owned by it, `systemctl enable --now`, commands as
`sudo -u llm-mesh /opt/llm-mesh/llm-mesh-server status`, and what changes with `--config-dir /etc/llm-mesh`.

## Logs

Standard error, so `journalctl`. The service has none: there it goes to `server.log` in the settings folder, each line with
date and time, moved to `server.log.1` at 5 MB. Beside what is logged today: version and settings folder at the start, the
endpoint and whether the LAN is open, the state of the node when it changes, updates, and the stop. Never an invitation, a
key, a prompt, an answer, a name or address of a friend.

## Where it goes in the code

- The package `llm_mesh` gets a library, `llm_mesh_app`, with all modules of today, private, and two entries. `src/main.rs`
  keeps the window's program, `src/bin/llm-mesh-server.rs` is the new one. The feature `window`, on by default, brings
  `src/ui`, gpui and the other graphical dependencies. The server is released from
  `cargo build --release -p llm_mesh --no-default-features --bin llm-mesh-server`.
  *(my call: not crates of their own, which would tear the tests from what they test)*
- `src/server/`: arguments, control channel, commands and their texts, stopping, updating at the start, the service.
- The core gets commands for the LAN and for finishing up, and a way to wait until it has dealt with a command. The server
  sends commands and reads snapshots, like the window.
- `src/update/` learns which of the two programs it is for, and to read the Linux archive.
- **Libraries:** `windows-service` 0.8, `rpassword` 7, `tar` 0.4, tokio's `signal`.

## Releases and documentation

- Both workflows build and self-check the server for both systems. On Linux they fail if the program needs anything beyond
  glibc and `libgcc_s`. The release gets four more files, archives and their SHA-256. The names of the files, `--self-check`
  and `update.json` are a contract between versions.
- `site/`: a page "On a server": Linux, Windows, commands, LAN, updates, what is where, warnings; and a line in Getting
  started, Privacy (the server asks GitHub at each start and once a day) and Building. `README.md` gets a line.
- `PLAN.md` and `TODO.md` get the milestone M12. `AGENTS.md` says "one Rust binary": its new wording is the owner's.

## How it is checked

- **Tests:** arguments, and that no refusal repeats one; each command against a core; the pipe and the socket, a second
  client, one that is silent, one that sends too much; the stop with an answer that runs, and past the limit; each step of
  the update, failed and stopped after it, on both systems, with a stand-in for GitHub; going back after the fourth start;
  the LAN: with, without and with a wrong key, `Host`, `Origin`, `OPTIONS`, 48 connections, the switch while an answer runs.
- **The program itself,** started by a test with a settings folder of its own: status, settings, stop, a second copy.
- **For real,** in `reports/Server checks.md`: Linux in a sandbox without graphical libraries, with an update from a
  stand-in, and under systemd where one is at hand; Windows' service in a disposable Windows, not on the owner's PC:
  install, commands from an ordinary console, two updates in a row, going back, crash, stop during an answer, remove. Two servers that meet in a
  network, one asking the other.
