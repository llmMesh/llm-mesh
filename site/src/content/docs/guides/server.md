---
title: On a server
description: Run LLM Mesh on a Linux or Windows server, without a window.
---

LLM Mesh has a second program, `llm-mesh-server`, for a Linux or Windows machine that runs day and night without a window. It has the same networks, engines, routing and endpoint as the app with a window, and needs no graphical libraries. One file is both the program and the client that talks to it.

It is for 64-bit Linux and Windows, x86-64. The examples use port 4010; use your own port where you changed it.

## Commands

`--config-dir PATH` goes with every command, before or after it. Without it, the settings are in `config` beside the program. The app with a window keeps its settings in `config` beside itself too, so unpacked in one folder the app and the server share that folder.

```text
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
llm-mesh-server set sharing|router-port|updates on|off
llm-mesh-server lan on|off|key|new-key
llm-mesh-server service install|remove    Windows only
llm-mesh-server version | help
```

Results go to standard output and errors to standard error. Exit code 0 means done, 1 refused or failed, 2 wrong arguments, and 3 no server runs with these settings. An invitation or the LAN key is printed only by the commands that exist to print it: `network create`, `network invite`, `lan on`, `lan key` and `lan new-key`.

Commands other than `run`, `service`, `version` and `help` need the running program. Without it, the client says ``llm-mesh-server: No server runs with the settings in <folder>. Start it with `run`.`` If the app with a window has the settings folder, it says `llm-mesh-server: The app with a window is using the settings in <folder>.`

## Running it in a console

```sh
llm-mesh-server run
```

`run` is also what no argument does. The server runs in the foreground until `stop`, Ctrl+C or a signal stops it. It lets answers in progress finish for up to two minutes, then cuts off what is left and logs how many answers were cut off. Only a second Ctrl+C or SIGTERM ends the wait at once.

The first start takes the computer's name as its display name, or `server` if it has none, and uses port 4010. No engine is used before `engine add`.

A console is for trying it. Closing the console stops the program. On Windows it has about 5 seconds, whatever it is doing, so answers in progress are cut off. On Linux closing the terminal sends SIGHUP, which stops it in the same orderly way as Ctrl+C: answers in progress finish for up to two minutes, and only a second Ctrl+C or SIGTERM ends the wait at once, unless SIGHUP was ignored when it started, as `nohup` does, in which case closing the terminal leaves it running. Settings and networks that were saved stay; only the answers in progress that were cut off are lost. Use systemd on Linux or the Windows service for a server that runs day and night.

## Linux with systemd

The Linux archive is `llm-mesh-server-v<version>-linux-x64.tar.gz`, where `<version>` is the version in the release tag, with its leading `v`. Unpack it into `/opt/llm-mesh`, make the folder belong to an account without a login, and install the unit file that is in the archive:

```sh
sudo useradd --system --no-create-home --home-dir /opt/llm-mesh --shell /usr/sbin/nologin llm-mesh
sudo mkdir -p /opt/llm-mesh
sudo tar -xzf llm-mesh-server-v0.3.0-linux-x64.tar.gz -C /opt/llm-mesh --strip-components=1
sudo chown -R llm-mesh:llm-mesh /opt/llm-mesh
sudo cp /opt/llm-mesh/llm-mesh-server.service /etc/systemd/system/llm-mesh-server.service
```

`package/llm-mesh-server.service` in the source, and `llm-mesh-server.service` in the archive, is this file:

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

The program keeps its settings in `config` beside itself, and an update writes beside the program too. `ReadWritePaths=/opt/llm-mesh` lets the `llm-mesh` account write there under `ProtectSystem=strict`. The unit starts it with the computer, starts it again 5 seconds after a failure, and waits up to 150 seconds for it to stop.

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now llm-mesh-server
sudo -u llm-mesh /opt/llm-mesh/llm-mesh-server status
```

Commands run as the account that owns the program's folder:

```sh
sudo -u llm-mesh /opt/llm-mesh/llm-mesh-server status
sudo -u llm-mesh /opt/llm-mesh/llm-mesh-server stop
```

`stop` ends the program cleanly; systemd does not start a service again after a clean stop. Errors and the log go to standard error, so use `journalctl -u llm-mesh-server` (and `-f` to follow it).

**Do not run it as root, not even once.** With the folder beside it, the files it writes would belong to root, and the `llm-mesh` account could not use them afterwards. Use `sudo -u llm-mesh` for every command.

### Settings in /etc/llm-mesh

To keep the settings apart from the program, make the folder first and give it to `llm-mesh`:

```sh
sudo install -d -m 0700 -o llm-mesh -g llm-mesh /etc/llm-mesh
```

If the server has already run from `/opt/llm-mesh`, its networks and identity are in `/opt/llm-mesh/config`. Stop it first, then copy what is in `config` to the new folder, keeping owner and mode:

```sh
sudo systemctl stop llm-mesh-server
sudo cp -a /opt/llm-mesh/config/. /etc/llm-mesh/
```

Then edit `/etc/systemd/system/llm-mesh-server.service`:

- Change `ExecStart=/opt/llm-mesh/llm-mesh-server run` to `ExecStart=/opt/llm-mesh/llm-mesh-server run --config-dir /etc/llm-mesh`.
- Change `ReadWritePaths=/opt/llm-mesh` to `ReadWritePaths=/opt/llm-mesh /etc/llm-mesh`.

`ProtectSystem=strict` makes `/etc` read-only, so `/etc/llm-mesh` has to be in `ReadWritePaths` as well; `/opt/llm-mesh` stays writable for updates. Then reload and restart, and pass `--config-dir /etc/llm-mesh` to every command:

```sh
sudo systemctl daemon-reload
sudo systemctl restart llm-mesh-server
sudo -u llm-mesh /opt/llm-mesh/llm-mesh-server status --config-dir /etc/llm-mesh
```

## Windows

The Windows zip is `llm-mesh-server-v<version>-windows-x64.zip`, with `<version>` as in the release tag, including its leading `v`. Unpack it into a folder of its own, for example `C:\llm-mesh`. The zip holds only `llm-mesh-server.exe` and `licenses.txt`, at the top.

The folder must hold only the server's files and its `config` folder: the program, its update leftovers (`llm-mesh-server.new.exe`, `llm-mesh-server.old.exe`, `llm-mesh-server.failed.exe`), `licenses.txt`, `README*`, `llm-mesh-server-v*` and `config`. `service install` refuses a folder that holds anything else and says so, so the app with a window is unpacked elsewhere.

To try it in a console, run `llm-mesh-server.exe run` in that folder.

To run it as a Windows service, open a console as administrator in the folder and run:

```powershell
.\llm-mesh-server.exe service install
```

Add `--config-dir PATH` if the settings are to be somewhere else. Without it they are in `config` beside the program.

`service install` needs an administrator's console; otherwise it says so and ends with code 1. It creates a service named `LlmMeshServer`, shown as "LLM Mesh server", which starts with Windows and starts at once. It runs as `NT SERVICE\LlmMeshServer`, an account with no password and few rights. Windows starts it again 5 seconds after a failure, also after it ends with an error, and gives it 150 seconds to stop at a shutdown. A second `service install` says that the service is already installed.

`service install` also closes the program's folder to the computer's other accounts:

- Inheritance is turned off on the program's folder.
- SYSTEM and Administrators get full control there.
- `NT SERVICE\LlmMeshServer` and the account that ran `service install` get modify, inherited by everything in the folder.
- What is already in the folder is reset to inherit those rights.
- With another `--config-dir`, the service's account gets modify on that folder and on the files that are there already, in addition to what they have.

From the same account that installed it, an ordinary (not elevated) console can run commands:

```powershell
.\llm-mesh-server.exe status
```

Pass `--config-dir PATH` to those commands too if you installed with one.

The service has no console, so its standard error goes to `server.log` in the settings folder; each line has a date and time, and the file is moved to `server.log.1` at 5 MB.

To remove the service, run `service remove` from an administrator's console:

```powershell
.\llm-mesh-server.exe service remove
```

It stops the service, deletes it, and takes the service's account's rights away from the program's folder and a separate settings folder. The settings stay, and the program's folder stays closed to the other accounts: only the service account's rights are removed. On Linux both `service install` and `service remove` say: `llm-mesh-server: On Linux, systemd does this: see llm-mesh-server.service in the archive.`

## Joining a network

To create a network and print its invitation:

```sh
llm-mesh-server network create Friends
```

Send the invitation privately. On the other machine, run:

```sh
llm-mesh-server network join
```

It asks for the invitation without showing it as you type. An invitation can also be read from a file or from standard input:

```sh
llm-mesh-server network join --file invite.txt
llm-mesh-server network join < invite.txt
```

`--name NAME` suggests the network's name. Blank spaces, quotes, a line break and a byte order mark around an invitation are accepted, as in the window.

**Never put an invitation on the command line.** It would stay in the shell's history, and `llm-mesh-server` refuses it without repeating it: ``Don't put the invitation on the command line: it stays in the history. Run `network join` and paste it.`` (and elsewhere: ``An invitation does not belong on the command line. Run `network join` and paste it.``) An invitation is a key: whoever has it can use the models of the network and read the questions answered there. Friends' machines and the network code are secrets.

`network list` shows the networks. A network is named by its name; if two have the same name, use its number as `#2` from `network list`. `network invite NAME` prints the invitation again, and `network leave NAME` leaves.

## Engines

An engine is the program that runs your models, such as Ollama, LM Studio or llama.cpp. `llm-mesh-server` uses the engines you run yourself; it does not start, stop or download one. No engine is used before you add it.

```sh
llm-mesh-server engine list
llm-mesh-server engine add http://127.0.0.1:11434
llm-mesh-server engine remove 127.0.0.1:11434
```

`engine list` shows the engines in use and those found on this computer. Addresses can be on this computer or your home network, for example `8080`, `localhost:8080`, `192.168.1.20:11434` or `http://nas:8080/v1`. Addresses elsewhere are refused. `engine remove` and `engine key` take an address as `engine list` shows it.

If an engine wants a key, use `--key` to be asked for it without showing it, or `--key-file PATH` to read it from a file:

```sh
llm-mesh-server engine add http://127.0.0.1:8080 --key
llm-mesh-server engine key 127.0.0.1:8080 --key-file key.txt
```

`engine key ADDRESS` asks for the key when neither option is given. If standard input is not a terminal, the key is read from there. An empty key takes the present one away. Engine keys are kept in `engine-keys.json` and sent only to that engine.

## LAN

By default the endpoint listens on `127.0.0.1` only. To listen on the LAN as well:

```sh
llm-mesh-server lan on
```

This makes the endpoint listen on `0.0.0.0` instead of only `127.0.0.1`, on the same port, without a restart; it is IPv4 only. It prints the server's address on the LAN, its key (32 random bytes as hex after `sk-`), and:

```text
The computer's firewall may have to let port 4010 in.
```

If the server's LAN address is not known yet, the first line says `This computer's address on the LAN is not known now; the port is 4010.` instead.

```sh
llm-mesh-server lan key
llm-mesh-server lan new-key
llm-mesh-server lan off
```

`lan off` closes the LAN and keeps the key. `lan key` prints the key. `lan new-key` replaces it, and the old key stops working at once. The switch is `lan` in `config.json`, off at first; the key is kept in `lan-key.json`, private like `networks.json`. If the key cannot be saved, the LAN stays closed.

Every request from another machine needs the key in `Authorization: Bearer <key>` or in `x-api-key: <key>`, on every route, `/health` included. Without it, the endpoint answers 401 with `WWW-Authenticate: Bearer` and the error `invalid_api_key`, "This endpoint needs its key." The exception is the browser's `OPTIONS` question. Requests from this computer keep today's rules, with no key. At most 48 of the 64 connections can be the LAN's, so programs on the server always get in. The switch and the key are checked for each request: after `lan off` or `lan new-key`, an open LAN connection gets no further answer, while an answer that is already running finishes.

> **Warning: no encryption.** Over the LAN the key and all prompts and answers travel unencrypted (HTTP). Anyone who can watch that network can read them. Whoever has the key has the endpoint as a program on this server does: `GET /health`, `GET /v1/models` (the models of this server and those that friends' machines offer in its networks), and `POST` under `/v1/`, with generation requests answered here or, for its model, by a friend's machine. It does not show other people's questions or answers.

> **Warning: never open the port to the Internet.** `0.0.0.0` listens on every network interface. On a rented server, or one with a public address, that can be the whole Internet. Never open the port to the Internet; use a firewall that lets in only your LAN.

> **Warning: a reverse proxy makes everybody look local.** A reverse proxy on the same computer makes every request appear to come from `127.0.0.1`, so LLM Mesh treats it as local and asks no key. The reverse proxy itself must check who comes in.

`llm-mesh-server` does not change the firewall. The commands below are for the default port 4010 and let in only a LAN, shown here as `192.168.1.0/24`; use your LAN's own range, and never open the port to the Internet:

```sh
# Ubuntu with ufw
sudo ufw allow from 192.168.1.0/24 to any port 4010 proto tcp
```

```sh
# Linux with firewalld
sudo firewall-cmd --permanent --add-rich-rule='rule family="ipv4" source address="192.168.1.0/24" port port="4010" protocol="tcp" accept'
sudo firewall-cmd --reload
```

```powershell
# Windows, in an administrator's PowerShell
New-NetFirewallRule -DisplayName "LLM Mesh server" -Direction Inbound -Protocol TCP -LocalPort 4010 -RemoteAddress LocalSubnet -Action Allow
```

## Updates and going back

At each start, before the endpoint opens, the server looks for a newer release, unless `set updates off` is set. GitHub has 10 seconds to answer and the download has 5 minutes in all. The server checks the download's size and SHA-256 and runs the new program with `--self-check`; on Linux the new file gets the mode of the old one first. It swaps the program and `licenses.txt` beside itself, and the new version takes over: on Linux with `exec`, same process and arguments; in a Windows console the old program starts the new one and passes on its exit code; in a Windows service the old process ends with an error and Windows starts the service again after 5 seconds. If a step fails, the log says so and the version that was there starts. The program's folder must be writable by the account that runs the server; `service install` and the systemd file above see to that.

A server that runs for months keeps its version. While it runs, it checks once a day, and `status` then says `Version 0.4.0 is available. It is installed at the next start.` (with the actual version in place of 0.4.0), until the next start installs it. With updates off it says `Version 0.4.0 is available. Updates are off.` A version that did not start here is not tried again, and `status` says `Version 0.4.0 is available, but it did not start here. It is not tried again.`

A new version counts its starts in `update.json` in the settings folder. Once it has run for 60 seconds, or is stopped in an orderly way before that, the update is confirmed and `update.json` is removed. If three starts end before it gets that far, at the fourth start it puts `.old` back, remembers the version as failed in `config.json`, and hands over to the old one; something has to start it again for that: systemd or the Windows service does, in a console start it yourself. That version is not tried again automatically.

To update or go back by hand, stop the server, download the release you want, replace `llm-mesh-server` or `llm-mesh-server.exe` (and `licenses.txt`), and start it again. Your settings stay.

## Where things are

The settings folder is `config` beside the program's real place (links followed), unless `--config-dir PATH` or `LLM_MESH_CONFIG_DIR` names another. The app with a window keeps its settings there too: unpacked in one folder, the app and the server share `config`. Only the app with a window takes over the settings of an older version from the per-user folder when it first starts; the server does not. On Linux a folder the server makes has mode 0700. On Windows a folder the server makes is closed to the computer's other accounts: only its user, administrators and SYSTEM get in; a folder that is already there is left as it is. A settings file that is there but cannot be read, or is damaged, stops the start with code 1 and its name; it is not touched.

| File | Holds |
| --- | --- |
| `config.json` | The settings: name, port, switches, engines, the LAN switch and the version that failed here |
| `networks.json` | Your networks and their codes: **keep it private** |
| `identity.key` | What makes your machine yours |
| `engine-keys.json` | Keys for engines that ask for one |
| `lan-key.json` | The LAN key: **keep it private** |
| `friends.json` | Where your friends' machines were last reached |
| `friend-names.json` | What your friends' machines are called |
| `app.lock`, `app.pid` | Keeps one copy of the app or server on this settings folder at a time |
| `server.log`, `server.log.1` | The Windows service's log |
| `control.sock` | Linux: the socket that commands talk to, while the server runs; mode 0600 |
| `control.json` | Windows: the name of the pipe that commands talk to, while the server runs |
| `update.json` | The note of an update in progress, while a new version is being confirmed |

Beside the program, an update may leave `.new`, `.old` and `.failed` copies of the program until it is confirmed. The log never holds an invitation, a network code, a key, a prompt, an answer or a friend's address. Under systemd it goes to standard error (`journalctl -u llm-mesh-server`); as a Windows service it goes to `server.log`.

The app with a window and the server cannot use the same settings folder at once. Two windows behave as before; a server that finds the folder in use waits up to 10 seconds for the other to close, then ends with code 1 and says which one it is.
