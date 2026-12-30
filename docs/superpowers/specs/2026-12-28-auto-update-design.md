# Updates from within the app — design

Date: 2026-12-28. Status: approved by the owner on 2026-12-29. Points marked *(my call)* were settled while writing it
down. The request: https://github.com/llmMesh/llm-mesh/issues/1

## What and why

Today a new version means downloading the zip and replacing `llm_mesh.exe` by hand. Friends need to move together: when
the way machines talk to each other changes, copies of different versions do not find each other, and nobody is told why.

The app looks for a newer release, says so quietly, and installs it when the user clicks. It also says when a friend's
version is too old or too new to connect.

**Goals**
- One click: download, check, replace, restart. Settings, networks and friends stay.
- An answer that is being given, to the user or to a friend, is never cut off by an update.
- Whatever fails, a version that starts is in its place, and the app says plainly what happened.
- A switch in Settings turns the check off.

**Not in it:** updates without a click, going back to an older version, test versions, downloading only what changed, a
signature by Windows' rules (SmartScreen still warns at the first start by hand), Linux (nothing is released for it),
updating a friend's machine.

**What would make it a failure:** a folder without a program that starts; an answer cut off; a notice that nags; more
sent to GitHub than it takes to ask.

## What the owner decided (2026-12-28)

- **GitHub is trusted.** No key of our own, no signature. A damaged or wrong file is refused. Someone who takes over the
  GitHub account can put out a release that every user who clicks installs: that risk was explained and accepted.
- **A friend whose version does not fit is shown as such,** from this version on.
- Told in chat and not objected to: the check at the start and then once a day; one click does all of it; while the app
  waits for answers to end it takes no new requests of friends, the user's own still go through, and the wait can be
  cancelled.

## Approaches

How the program is replaced while it runs:

1. **The app replaces itself in place** (picked by the builder; the owner left the how to us). The running file gets a
   second name, then the new file takes the first name in one step of the file system. There is no moment without a
   program under its name. Where the system refuses that, the running file is renamed and the new one takes its name: two
   steps, with a moment in between in which only `.old` is there, a whole program that starts.
2. A second program does it after the app has ended. Works on every disk, but it is one more program to ship, for virus
   scanners to distrust, and to update itself.
3. Each version in a folder of its own, with a small starter. The usual way of installers; here it would turn one exe
   into a tree, and break the shortcuts people have made.

*Tried on 2026-12-28 with a program that kept running, on NTFS, on the Windows VM (Windows 11, 26300) and on the owner's PC
(Windows 10, 19045; allowed for this one trial):*

| | Windows 11 | Windows 10 |
| --- | --- | --- |
| Rename over the running program | refused, error 5 | refused, error 5 |
| Hard link to it, then plain `MoveFileExW` over it | works | **refused, error 5** |
| Hard link to it, then Rust's `fs::rename` over it | works | works |
| `ReplaceFileW` | works | works |
| Rename it away, then rename the new one in | works | works |

So it is the hard link and `fs::rename`, never `MoveFileExW` by hand, and a comment in the code says why. The old file
cannot be deleted before the old program has ended, and can be afterwards. The two renames are for disks without hard
links, such as a USB stick with exFAT; that was not tried.

## Looking for a new version

- Asks `https://api.github.com/repos/llmMesh/llm-mesh/releases/latest`, which leaves out drafts and test versions.
  It sends nothing but what HTTP needs and the `User-Agent` `llm-mesh`, which GitHub asks for: no version, no id
  *(my call)*. GitHub sees the user's internet address and the time.
- When: 30 s after the start *(my call: the start has better things to do)*, then every 24 h while the app runs. After a
  failure again in an hour. Not during first run. Not while the switch is off.
- A release counts if its tag is `v` and three numbers, higher than the running version, number by number, and it has an
  asset named `llm-mesh-v<version>-windows-x64.zip` with a `digest` of the form `sha256:<64 hex digits>` and a size of at
  most 100 MB. Anything else is no new version. For an automatic check that is silent; for *Check now* see below.
- The answer is read up to 1 MB. The whole request may take 30 s.
- An automatic check that fails says nothing *(my call: the user did not ask, and the network page already says when there
  is no internet)*.

## What the user sees

One line above every page, where the notices are, with a quiet look. English, as everywhere in the app.

| State | Text | Buttons |
| --- | --- | --- |
| Found | Version 0.3.0 is available. | Update · What's new · Not now |
| Downloading | Downloading version 0.3.0… 42 % | Cancel |
| Waiting | Version 0.3.0 is ready. The app restarts once the answers in progress are done. | Cancel |
| Restarting | Restarting… | |
| Failed | what happened, see below | Try again, or Open download page · Dismiss |
| After the restart | Updated to version 0.3.0. | What's new · Dismiss |

- *Not now* hides the line until the app is started again, or a still newer version is found. Settings still offers it.
- A version that failed its self-check or its start is remembered in `config.json`. The line does not offer it again;
  Settings does *(my call: else the same failure comes back at every start)*. A check never takes a *Failed* line away.
- *What's new* opens the page of the release in the browser.
- *Cancel* goes back to *Found*; what was downloaded is dropped.
- **Settings** gets a switch, **Look for new versions**, on at first, also for settings files that do not have it. Hint:
  "Asks GitHub once a day. GitHub sees your internet address." It is saved with the rest, like the other switches.
- Below it a line with the running version and what is known: "Version 0.2.0. Up to date." or "Version 0.3.0 is
  available." with *Update*, or "Version 0.2.0." while nothing was asked. A button *Check now* works with the switch off
  too, and it does say when it fails: "GitHub couldn't be reached." *(my call: without it nobody can tell "up to date"
  from "could not ask")*
- Turning the switch off takes a *Found* line away. It does not stop a download that the user asked for.

## Installing

Everything until step 5 happens while the app works as usual. Files are named after the program as it is called on this
computer: with `llm_mesh.exe`, the new one is `llm_mesh.new.exe` and the old one `llm_mesh.old.exe`, beside it.

1. **Can the folder be written to?** Tried by making the `.new` file, before anything is downloaded.
2. **Download** `https://github.com/llmMesh/llm-mesh/releases/download/v<version>/<asset>`, over HTTPS only, redirects
   included, into memory. Never more than the size that GitHub gave. It fails if nothing comes for 30 s.
3. **Check:** size and SHA-256 are those that GitHub gave. The zip holds `llm_mesh.exe` at its top, of at most 200 MB
   unpacked. Nothing else but `licenses.txt` is taken from it, and no name in it is ever used as a path.
4. **Write and try.** The program is written to the `.new` file and flushed to the disk. Then it is started once with
   `--self-check`: it opens no window, reads no settings, prints its version and ends. It has 20 s. If it does not end
   well, prints nothing, or another version than the release has, the update has failed. This catches a program that this computer
   cannot or may not run, before anything is replaced.
5. **Wait for answers.** The app tells its networks that it is not sharing, without changing the switch *Answer for my
   networks*, and refuses new requests of friends; their apps ask another machine if one has the model. Unlike with that
   switch, friends' requests that already wait in the queue here are still answered *(my call: they would get an error
   where nobody else has the model)*. The user's own requests go through as always. When nothing is in progress, the
   endpoint takes no further request, in one step with finding it idle, so that none slips in between: one that comes then
   gets 503 with `Retry-After`. "In progress" is every request to the endpoint or from a friend that can reach an engine,
   from the moment its head is read until its answer has left this program: for a local program, until the last of it is
   written to the connection, for one that is kept open may never end; for a friend, until the friend has closed its end of the stream or the 30 s are over for which
   `mesh-net` keeps a connection for that (`node/streams.rs`). The status streams between machines do not count.
   After 30 minutes, those the computer sleeps not counted, the app gives up: it shares again and says so *(my call: a program that asks without a break would
   otherwise keep friends out for ever, and cutting an answer off is ruled out)*.
6. **Replace.** An `.old` file from before is deleted; if that fails, the update fails. Hard link from the program to
   `.old`, then `.new` is renamed over the program with `fs::rename`. If either is refused: the program is renamed to `.old` and `.new` to
   the program, and back if the second fails. `licenses.txt` is replaced the same way if there is one; if that
   fails it is only logged *(my call)*. If replacing fails, the endpoint takes requests again and sharing is as before.
7. **Restart.** The app ends as when its window is closed: endpoint, node, window, then the lock of the settings folder.
   Only then does the old program start the new one, by the path that it was itself started from, with
   `--updated-from <version>`. The working folder and the environment stay the same.
8. **Watch.** *(my call)* The new program says over its standard output, a pipe from the old one, that it has started:
   once its window is open and the core has published, or when it has shown the window of a copy that runs already. The old
   one waits for that word, without a window. If the new one cannot be started, or ends without the word, whatever its
   exit code, `.old` is renamed back over the program and started with `--update-failed <version>`; if that rename fails,
   `.old` is started where it is. If after 60 s there is no word and the new one still runs, it is left alone and `.old`
   stays. If the core or the node of the old program did not end in time, it does not watch but ends at once after
   starting the new one: what they still hold is only free then.
9. **Clean up.** After the word, and a minute after its start, the new one deletes `.old`, trying once a minute until it can. `.new` files left
   behind are deleted at a start.

**Closing the window** while it downloads or waits drops the update *(my call)*. The next start offers it again.

**A power cut** at any moment leaves the old program under its name until the rename in step 6, and the new one after it.
Only with the two renames, so on a disk without hard links, is there a moment, far below a second, that leaves the old one as `.old`, to be started by hand.
Tests go through the steps and stop after each.

**Not covered:** a new version that starts well once and fails at a later start. The old one is gone by then.

### What can fail, and what is said

| What | Text | Button |
| --- | --- | --- |
| No connection, or it broke off | The new version couldn't be downloaded. Check your internet connection. | Try again |
| Size, SHA-256 or zip wrong | The download was damaged or isn't the real one, so it wasn't installed. | Try again |
| Folder not writable | The app can't write to its own folder. Download the new version and replace the program yourself. | Open download page |
| Disk full | There isn't enough room on the disk for the new version. | Try again |
| Self-check failed | The new version doesn't run on this computer, so it wasn't installed. | Open download page |
| `.old` in the way | Another copy of the app is still running from this folder. Close it and try again. | Try again |
| Replacing refused | The program couldn't be replaced. Download the new version and replace it yourself. | Open download page |
| Busy for 30 minutes | The app was busy for half an hour, so version 0.3.0 wasn't installed. | Try again |
| The new one did not start | Version 0.3.0 didn't start, so version 0.2.0 is back. | Open download page |

Each ends with the running version still in place, so none needs to say so but the last. The cause goes to the log
(standard error), without the user's folder names being sent anywhere.

## A friend whose version does not fit

What machines tell each other does not change: this version and 0.1.0 still meet. libp2p's introduction already lists the
protocols that a machine speaks, and ours have a number: `/mesh-net/member/3` and `/mesh-net/http/1`.

- If a machine is connected that is known to be a friend's, and it speaks one of the two only with other numbers, its
  version does not fit: *newer* if its highest number is above ours, else *older*. With both different, `member` decides.
- **Known to be a friend's** means: remembered in `friends.json`, found through an announcement that only a holder of the
  code can make, or named by the invitation that the user joined with. The number of anybody else is ignored, so a stranger cannot put a line on the page.
- It is listed on the Network page with its name and a new state, **Older version** or **Newer version**, muted, with a
  ring, like *No direct link*. Tooltips: "This friend's app is too old to connect with yours. Ask them to update it." and
  "This friend's app is too new to connect with yours. Update your app."
- `mesh-net` remembers this for each friend while the app runs, for such a machine is only connected for some 20 s at a
  time and the line would come and go. It ends when the machine connects in a version that fits, says that it left, or is
  no longer known to be a friend's.
- **Names.** An app that was just updated has forgotten what its friends are called: `friends.json` has no names, on
  purpose. So a new file, `friend-names.json`, private like `networks.json`, keeps the last name of each friend by peer
  id, at most 64 a network. An entry goes when the friend leaves or this machine leaves the last network with it. Without
  a name the list shows *Unnamed* and the end of the id, as today. *(my call: the owner was shown the text beside a name)*
- **Rule for later changes:** whoever changes what machines say so that older copies cannot follow raises the number of
  that protocol, also for a change to `STATUS_PATH` or to how announcements and proofs are made. A comment at both
  constants says so.

**Limits:** two machines that cannot reach each other, or never met and cannot read each other's announcements, still
just do not see each other. 0.1.0 has none of this: its user sees nothing.

## Where it goes in the code

- `src/update/`, without UI: what counts as a release, asking and downloading behind a trait, checking the zip, the steps
  of installing, and in `replace.rs` alone what is special to an operating system. It runs on a thread of its own and
  tells the core through an inbox sink, like engines and node. On a system without a released asset the whole of it is off:
  no check, no line, no switch.
- The core owns the state, publishes it as one new field of the snapshot, and takes commands: check, update, cancel,
  dismiss. The UI draws. Opening the browser is the only thing it does itself.
- The proxy gets the gate of step 5, for all requests in progress, and the core asks it to close.
- When the program is replaced, the window closes as it does for its user, which ends the core; `main` then starts the new
  program after the lock is released. The command line is read before anything else in `main`.
- `mesh-net`: the state in `MemberState`, from the introduction.

**Libraries** *(my calls; versions looked up on 2026-12-28)*: `ureq` 3.6 with `rustls`, the `ring` that is already built
in, the certificates of the system (`platform-verifier`: a virus scanner that reads HTTPS has its own there) and a
proxy that is set in Windows (`win-system-proxy`; not one that comes from a script). `zip` 9.10 with nothing but deflate, on the `flate2` that is already there. `sha2` is there. Not
`self_update` or `self-replace`: they bring their own way of replacing, which has a moment without a program.

## Releases

- `release.yml` fails if the tag is not the version in `Cargo.toml`, and runs the built program with `--self-check`,
  waiting for it and comparing what it prints: PowerShell does not wait for a windowed program by itself.
  Otherwise it stays: the names of the files are what the app looks for, and GitHub works out the `digest` itself.
- `--self-check`, `--updated-from`, `--update-failed`, the word of step 8 and the names of the assets are a contract between versions: an old
  app uses them on a new one.
- Settings and network files written by a new version must be readable by the one before, or the way back in step 8 loses
  them. `TODO.md` gets this as a rule for later changes.
- **For the owner, once, in the settings on GitHub:** turn on *immutable releases* (it is off), so that nobody can swap
  the files of a published release; the price is that a mistake takes a new version. And two-step sign-in for every
  account that can publish. Neither is needed for the app to work.
- People with 0.1.0 replace it by hand once more.

## Documentation

`site/`: Settings (the switch, *Check now*, the new file), Privacy (GitHub sees the address, when, and how to stop it),
Getting started (how updates come), Troubleshooting (the two new states, and the texts above that need a hand).

## How it is checked

- **Tests:** which releases count; the check of the zip with a changed byte, a wrong size, a missing program, a name with
  a path in it, too large; each step of replacing, stopped after it, leaves a whole program under its name; the way back;
  the 30 minutes; the gate under many requests at once, a client that reads slowly, a friend's request in progress and one that waits; the
  states and texts; the switch in old settings files; the versions of friends, remembered, announced, and of a stranger.
- **The address of GitHub is fixed when the program is built.** For the checks, copies are built with another one, a small
  server on `127.0.0.1` that stands in, for which plain HTTP is allowed. A released program cannot be pointed elsewhere.
- **For real, on Windows,** with the window, recorded in `reports/Update checks.md`: an old copy updates itself to a
  newer one and has its settings, network and engine; the same while a long answer runs, to its user and to a friend,
  and both arrive whole; a zip with one changed byte is refused; a folder that cannot be written to; no connection; the
  program killed in the middle of a download and just before and after the replacement; a new version that ends at once, with an
  error and without;
  a shortcut to the program still works. And whether Windows warns at the start after an update.
- Once against the real GitHub, with a copy that calls itself 0.0.9: it finds 0.1.0, downloads and checks it, and stops at
  the self-check: 0.1.0 does not know that and prints nothing. Without a copy of the app running, and with a settings
  folder of its own, for 0.1.0 would simply start.
