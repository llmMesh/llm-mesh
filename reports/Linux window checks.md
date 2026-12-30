# The window on Linux, 2026-12-28

A new virtual machine on a home server: 4 cores of an i5-6400, 12 GB, no graphics card, screen 1280x800.
Ubuntu 26.10 (the latest release; the latest one with long support is 26.04), its own cloud image with
`ubuntu-desktop-minimal`, kernel 7.3.0. The source is the public repository, then the same with the changes of
this branch. The app draws through Vulkan, here done by the processor (Mesa's lavapipe).

Two desktops were used: GNOME 51 on Wayland, which is what Ubuntu starts, and the window manager of Xfce
(`xfwm4`) on Xorg, started by hand. GNOME 51 has no X11 session any more. Xfce's own desktop program crashed in
this machine before the app was started, so only its window manager ran.

**The published source has no window on Linux.** It builds without a word, runs, answers on port 4010, and shows
and says nothing: GPUI leaves out Wayland and X11 unless they are asked for. This branch asks for them. What
follows is about the version with that change.

## What it takes to build

| | |
|---|---|
| Packages, on top of git, curl and Rust 1.100 | `gcc`, `pkg-config`, `libfontconfig-dev`, `libxkbcommon-dev`, `libxkbcommon-x11-dev` |
| The published source, without a window | `gcc` alone; 11.5 minutes, while the desktop was being installed |
| The program | 78.8 MB; needs `libxcb`, `libxkbcommon`, `libxkbcommon-x11` and a Vulkan driver, all there on this desktop |
| Where it runs | built on 26.10 it needs glibc 2.44, so no older Ubuntu can start it |

## What was seen

| Check | Wayland (GNOME) | X11 (`xfwm4`) |
|---|---|---|
| First-run card | works | not looked at |
| The four pages, and Ctrl+1 to Ctrl+4 | work | work |
| Text and icons | sharp, in Noto Sans | the same |
| Create, Join; Esc | work | work |
| Add by address | works | not looked at |
| Move, maximise, restore, resize, smallest size, close | work | work |
| Minimise and back; half the screen with Super+Left | work | not tried |
| Copy, then paste elsewhere | works | works |
| A switch in Settings, and Save | written to the file | not tried |
| A second start | waited 10 s, then opened a second copy; mended on 2026-12-29, see below | the same |
| French keyboard: Ctrl+1 to Ctrl+4 | **do nothing**; with Shift they work | the same |
| `/health`, `/v1/models` | `200` | `/health` `200`, and a question answered |
| Time on Activity | not compared | right, with the app set to Tokyo |
| Ended with `kill -9`, started again | answers after 0.2 s, finds the friend again within seconds | not tried |
| Files with secrets | 0600 | the same files |

Real use, on Wayland: llama.cpp (processor only, `b13368`) with Qwen2.5 0.5B was found by itself, *Use* took it, a
question was answered whole and streamed at 37 tokens/s, and Activity showed both. A second copy with its own
settings folder and port joined by a pasted invitation over the public IPFS network, port mapping off. Each copy
got an answer from the other one's engine.

## How it feels without a graphics card

Every page and dialog was there in the picture taken a second after the click. Nobody sat at the screen, so whether
it is smooth to the eye was judged only from the load. 100 % is one of the four cores, measured over 5 s:

| | The app | The desktop itself |
|---|---|---|
| Nothing happens | 0 % | 0 % |
| Changing pages without a pause (Wayland) | 8 % | 11 % |
| Resizing without a pause (Wayland) | 10 % | 38 % |
| Moving the window without a pause (Wayland) | 6 % | 91 % |
| Resizing without a pause (X11) | 47 % | 15 % |

The app uses about 205 MB of memory. So the processor alone is enough for this window on a machine from 2015; what
is heavy is the desktop, with any window. A program that keeps all cores busy, such as an engine that answers on the
processor, was not measured together with this.

## Faults mended on this branch

- No window at all (`Cargo.toml`).
- Light square corners stuck out of the rounded window.
- At the smallest width names were cut although there was room: the shadow around the window was counted as width.
- The dock did not know whose window it was. It now has the name `llm-mesh`; the icon comes with a `.desktop` file
  of that name (tried by hand; the repository has none).
- On X11 a second, empty title bar under the one of the desktop. GPUI's source says that it would still be there
  on X11 without a compositor.
- A file in the place of the settings folder was reported in another way than on Windows, which failed a test.

## Faults left

- **Ctrl+1 to Ctrl+4 need Shift on a French keyboard.** GPUI finds the right key on Windows, not on Linux, and does
  not say which key was pressed.
- With a dialog open, the upper corners of the window are a little darker than the rest.

## A second start, 2026-12-29

On Wayland no program may bring another one's window to the front. So the second copy tells the first over a socket in
the settings folder (`app.sock`, 0600), with the token that the desktop gave it when it was started, and ends. The
first asks for its own window with that token. Seen in the same virtual machine, with a release build; X11 was an Xorg
beside GNOME, again with `xfwm4`. The times are from the start of the second copy to its end.

| The window of the first copy | Wayland (GNOME), started from the app search | X11 (`xfwm4`), started from a script |
|---|---|---|
| Behind another window | in front, with the focus; 60 ms | in front, with the focus; 19 ms |
| Minimised | back, in front; 29 ms | back, in front; 15 ms |

On Wayland, without a picture:

- Started 0.3 s after the first, which had no window yet: it waited, and ended after 0.6 s.
- Ten at once: all ended within 60 ms, and the first went on.
- With another settings folder: a window of its own, and a second start with that folder ended too.
- After `kill -9` the socket file is still there; the next start opens the window as usual.
- **Without a token**, as from a terminal: the second copy ends, but GNOME does not raise the window. It puts "LLM Mesh
  is ready" among the notifications. A program can do no more there.

Not tried: KDE, and a window manager on X11 that guards the focus more strictly than `xfwm4`.

Tests with this change, in the same virtual machine, no warning: the app 958 passed, 1 failed, `mesh-net` 741, 4 over a
test network, `mesh-probe` 76. The one is `whatever_is_pasted_…` again, which passes alone, in 14 s. An earlier run, while
another build kept the machine busy, also failed `what_is_found_waits_for_no_silent_server` and
`a_relay_that_has_moved_is_held_and_remembered_where_it_is_now`; both passed alone.

On a Windows VM, where nothing was to change: no warning, the app 951 passed and the same one failed, which passes
alone in 15 s; `mesh-net` 738 and 4, `mesh-probe` 76. A second start of a debug build brought the first window to the
front from behind another and from minimised, and ended. No socket file is made there.

## Tests

In the virtual machine, after `ulimit -n 8192`. `cargo check --workspace --all-targets` gives no warning.

| | Public source | This branch |
|---|---|---|
| The app | 945 passed, 2 failed | 948 passed, 1 failed |
| `mesh-net` | 741 passed | 739 passed, 2 failed; the code is the same |
| `mesh-net` over a test network | 4 passed | 4 passed |
| `mesh-probe` | 76 passed | 76 passed |

- `a_file_that_cannot_be_written_is_noticed_and_the_network_works` failed before and passes now.
- `whatever_is_pasted_is_dealt_with_at_once` allows 20 s. With the other tests beside it, it took 42 and 50 s; alone it
  passes in 12 s. It is a debug build on a slow machine, not a fault of Linux.
- `what_is_found_waits_for_no_silent_server` failed once in the whole run and passed alone.
- `a_node_says_where_it_is_while_it_is_online` failed in the whole run and once alone, both times where it compares the
  node's own address, after 2 s. It then passed once to its end, and got past that place in 80 more runs, 40 of each
  version. The cause is not known.

The same source on Windows (a virtual machine): no warning; the app 951 passed, 1 failed, `mesh-net` 738
and 4, `mesh-probe` 76. The one is again `whatever_is_pasted_…`, which passes alone, in 17 s. The window was not opened
on Windows with these changes.

## Not checked

- A graphics card, a second screen, a scaled screen, a touchpad, a dark desktop, another input method.
- KDE, and any Ubuntu but this one. On X11, what the table says.
- Two real machines on Linux: both copies ran in this one.
- How long the version with a window takes to build from nothing.
- The workflows on GitHub itself.

## The archive, 2026-12-29

`llm-mesh-<version>-linux-x64.tar.gz`: the program, `add-to-menu.sh`, the desktop entry, the icon, the licences. Oldest system:
Ubuntu 22.04, picked by the owner. Written by omp (`deepseek-v4.1-flash`), reviewed and tried here.

**Built** in a container of Ubuntu 22.04 in the same virtual machine, by the commands of the job `linux` in `release.yml`, taken
out of that file and run one after the other. 25 MB, 79 MB unpacked; it needs glibc 2.35, which 22.04 has.

- 22.04 needs `g++` too: its FreeType is too old for `freetype-sys`, which then compiles its own into the program. So the
  licence of FreeType is in the file as well.
- For Windows, `tools/licenses.py` still writes the same file, byte for byte.

| Unpacked, `add-to-menu.sh`, started through its entry | Ubuntu 26.10 | Ubuntu 22.04 |
|---|---|---|
| What it was | the virtual machine, GNOME 51, Wayland | a container in it: GNOME 42 with Ubuntu's dock, Wayland, on a virtual screen |
| Window | opens | opens; all pages but Network looked at, a name typed |
| Icon in the dock | yes | yes |
| Found in the applications menu, with its icon | yes | not looked at |
| `/health` | `200` | `200` |

On 22.04 with X11, in the same container:

| Vulkan | The window |
|---|---|
| Mesa's software driver | stays empty; `vkcube` shows its cube there. The cause is below |
| none (the app takes OpenGL) | works |

`add-to-menu.sh` was tried with folders that hold a space, `$`, `&`, `\`, quotes, a backtick and an accent: GNOME's library found
program and icon in each. It refuses a folder with `%`, which that library cannot start from.

The workflows pass `actionlint`; the documentation site builds. Not checked: the workflows on GitHub, 22.04 on a real machine
(its own kernel, a graphics card), 24.04 and 26.04, a request to an engine on 22.04, the tests on 22.04.

## When the window cannot open, 2026-12-29

Started from the menu, the app used to end without a word. Now a notification says so and stays until it is closed; stderr
says what it said before. `src/ui/no_window.rs`, Linux only. Written by omp (`deepseek-v4.1-flash`), reviewed and tried here
with an archive built on 22.04.

| Hidden from the app | Ubuntu 26.10, Wayland | Ubuntu 22.04 (container), Wayland | the same, X11 |
|---|---|---|---|
| Vulkan | the window opens, through OpenGL | notification | the window opens, through OpenGL |
| Vulkan and OpenGL | notification | not tried | notification |

- GNOME 51 folds the text to one line, so the command to type comes first. GNOME 42 shows all of it.
- Without a notification service the app writes one more line to stderr and ends. It waits 5 s for the service at most.
- The container has only a part of the desktop: `gjs`, which takes the notifications for GNOME 42, was added and started by
  hand. Not tried: KDE, and 22.04 on a real machine. Why OpenGL does not step in on 22.04 with Wayland was not looked for.

The same archive again: window, icon in the dock, `/health` and a second start through the menu entry work on 26.10 and in the
container; one copy runs after the second start.

Tests: no warning on Linux. There the app 963 passed, 1 failed (`whatever_is_pasted_…`, with two runs side by side by mistake;
alone it passes in 13 s), `mesh-net` 741 and 4, `mesh-probe` 76. On that Windows VM everything passed: the app 952, `mesh-net` 738
and 4, `mesh-probe` 76. The window was not opened on Windows: nothing changes there.

## The empty window on 22.04 with X11: Mesa

GPUI asks for a window with transparency, 32 bits deep. Mesa's software driver hands each picture to the X server as 24 bits
deep, whatever the window is, and the server refuses it (`PutImage`, `BadMatch`; seen with `xtrace`, one refusal for each
picture). Mesa and GPUI both take the picture for shown. The number 24 is fixed in `wsi_common_x11.c` of Mesa 23.2.1, which
22.04 has, up to 24.0; from 24.1 on it is the depth of the window. `vkcube` works because its window is 24 bits deep.

It makes no difference whether a window manager, a compositor or shared memory is there. Left as it is. Ways around it for the
user: Wayland, or OpenGL with `VK_ICD_FILENAMES=/none` (22.04 is too old for
`VK_DRIVER_FILES`). A graphics card was not tried.

## The window on Windows, 2026-12-29

`master` with these changes (`9b3fe30`), on the Windows VM (Windows 11, no
graphics card, 1280x800, French keyboard): every test passed (the app 952, `mesh-net` 738, the rest too) and the
release build gave no warning. Seen in its window: the first-run card, the four pages, the dialogs *Create*,
*Join* and *Add by address*, Esc; Ctrl+1 to Ctrl+4 without Shift; move, maximise, restore, the smallest size,
minimise; a second start showed the first window after 0.6 s; a question to a stand-in for an engine was answered
and listed; closing ended with exit 0. Nothing was wrong. The window opens in under 1 s; on its very first start,
with a new program file, it took more than 10 s. Not looked at: a page with a real network, and a PC with a
graphics card.
