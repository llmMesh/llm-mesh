# Updates from within the app, checks of 2026-12-29

Release builds on Windows, each with a window, a settings folder of its own, a port other than 4010 and port mapping
off. The copies called themselves 0.2.0 and 0.3.0. GitHub was a small server on `127.0.0.1` that stands in (its address
is fixed when a copy is built), and the engine a stand-in that says one word each half second.

Two rounds, on different machines and different code:

- **A:** `4ea5b18` on a virtual machine (Windows 11), with real clicks. The access to that machine ended
  before the round did.
- **B:** `227eba1`, which has the corrections of the last review and `master` of that day, on the owner's PC (Windows
  10), on a desktop of its own that nobody sees. Buttons were pressed through accessibility, not with the mouse. The app's
  texts have no name there, so a state was told by its buttons, and by a picture of the window.

## What was seen

| Check | A | B |
|---|---|---|
| Found by itself after 30 s; *Update*; restarted; "Updated to version 0.3.0" | yes, 19 s after the click | yes, 8 s after the click, 6 of them the download, slowed on purpose |
| Settings kept; `licenses.txt` replaced; the old program gone a minute later | yes | yes |
| A question answered after the update | yes | yes |
| A shortcut made before leads to the new program | not looked at | yes (the path was looked up, the shortcut not opened) |
| *Update* during an answer of 60 words, then a second question of 50 | both whole, then the restart | the same |
| *Update* during an answer to a friend, with a second one of the friend's waiting | **not shown:** see below | both whole, then the restart; the friend saw "Not sharing", and was answered again 2 s after the restart |
| Network, identity and the friend's name after that | not shown | kept |
| A zip with one changed byte | refused: "damaged or isn't the real one" | the same |
| A download that breaks off | refused, *Try again* | the same |
| A folder that cannot be written to | said so, and offers the download page; the old version goes on answering | the same |
| No connection, *Check now* | "GitHub couldn't be reached." | the same |
| *Update* from Settings when the connection is back | refused, through a fault of the stand-in: see below | installed |
| A new version that ends at once, without an error and with one | the old one is back within some seconds, says so and answers | the same, after 1 s |
| That version at the next start | not in the line, still in Settings | the same |
| Killed during the download, and while it waited to replace | not done | the old version starts, and clears away what was half done |
| Killed just after the replacement | not done | the new version starts; the old program is gone a minute later |
| The real GitHub, with a copy that calls itself 0.0.9 | finds 0.1.0, downloads and checks it, and stops at the self-check, as it should: 0.1.0 does not know that | not repeated |

What the app sends to the server: the path, `Host` and `User-Agent: llm-mesh`. Nothing else.

## What went wrong in round A, and was not the app

- With a friend, the question of Windows' firewall lay over the window and took the click on *Update*. The firewall of the
  PC in round B is off, so the question did not come there.
- The stand-in made its zip anew when it was started again, with another time in it, so its digest had changed. The app was
  right to refuse it. It uses the digest of its last check: if a published file is exchanged, *Try again* refuses until
  the next check.

## A friend whose version does not fit

Round B, with a debug build of the friend's app in which the number of `/mesh-net/member` was raised to 4. Both had met while
their versions fitted; then the friend's program was exchanged. After 10, 30 and 60 s one page said *Newer version* and the
other *Older version*, each with the friend's name, and the line did not come and go. The tooltips were not opened.

## Tests

`227eba1`, `cargo check --workspace --all-targets` without a warning and `cargo test --workspace` without a failure:

| | App | `mesh-net` | The others |
|---|---|---|---|
| Windows 10 | 1152 | 754 | 80 |
| Ubuntu 26.10 | 1157 | 757 | 80 |

## To the published 0.2.0

The code of 0.2.0, built on the owner's PC (Windows 10, Defender on) with the number 0.1.9, in a folder and with settings of its
own. The program carried the mark that Windows gives to files from the internet, as if a browser had downloaded it.
It asked the real GitHub and installed the release that everyone gets.

- It found 0.2.0 by itself: the line was there when first looked at, within the first minute.
- *Update*, then 0.2.0 was running about 2 s after the click, with "Updated to version 0.2.0."
- The new `llm_mesh.exe` and `licenses.txt` are byte for byte those of the published zip. So `release.yml` makes what the app
  looks for.
- The settings file did not change by a byte, the endpoint answered, and Settings said "Version 0.2.0. Up to date."
- **Windows said nothing**, neither at the restart nor when the program was opened again as by a double click: no window of
  SmartScreen, no event of Defender. The new program does not carry the mark, since the app and not a browser fetched it.
- The old program was gone 61 s after a start. When the app is closed sooner, it stays until the next time the app runs that
  long.

## Not looked at

- An update that starts from a published program: 0.1.0 has no updates, so the first is from 0.2.0 to the next.
- What Windows 11 says after an update to a file from the internet (its Smart App Control can be stricter), or another antivirus.
- A new version whose core runs and whose window never opens. A test shows that the old program is kept then.
- A disk without hard links, a proxy, two computers in two homes.
