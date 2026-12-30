---
title: Troubleshooting
description: What the app is telling you, and what to do about it.
---

## We don't see each other

1. **Are both apps open?** The first meeting can take up to a minute.
2. **Do both have the same version?** An app that does not fit yours is listed on the Network page as *Older version* or *Newer version*; see [A friend's version does not fit](#a-friends-version-does-not-fit).
3. **Is it the same network?** Send the invitation again and join with it. Nothing breaks if your friend had already joined.
4. **Does a firewall ask about `llm_mesh.exe`?** Allow it, for outgoing connections as well.

*Your routers don't let these two machines connect* means that no direct link could be made between the two, and there is no detour for requests. What can help, on either side: turn on **Ask the router to open a port** in Settings, allow UPnP in the router, or use another internet connection.

## A friend's version does not fit

The Network page can show a friend as *Older version* or *Newer version* instead of its models. Hovering over it says why:

- **Older version**: *This friend's app is too old to connect with yours. Ask them to update it.* Ask your friend to update their app.
- **Newer version**: *This friend's app is too new to connect with yours. Update your app.* Update your app.

On Windows, update it with *Check now* below *Save* in Settings, then *Update*, or download the new version from the [releases page](https://github.com/llmMesh/llm-mesh/releases/latest) and replace the program by hand. On Linux, download the new archive by hand. Unpack a new download in place of the old one, or take `config` along. An app of version 0.1.0 knows none of this; its user sees nothing.

## My engine isn't found

- Open its model list in a browser, for example `http://127.0.0.1:8080/v1/models`. If that doesn't answer, the engine's server isn't running. In LM Studio the server has to be started separately.
- On an unusual port, use **Add by address**.
- *Needs a key* means the engine wants the key you set in it.

## My friends don't see my model

- It has to be loaded. An Ollama model goes away after five minutes without use.
- *Only for you* next to a model means that its engine doesn't say what is loaded.
- Check that **Answer for my networks** is on.

## Errors in my tools

| Code | Meaning | What to do |
| --- | --- | --- |
| `404 model_not_found` | Nobody has this model loaded | Pick one from `available_models` in the error |
| `400 model_required` | The request names no model and there are several | Set a model in your tool |
| `400 field_not_allowed` | The request holds something that can't go to a friend's machine, such as a picture by web address | Send the picture itself, or use a model on your own computer |
| `429 queue_full` | Too many requests are waiting | Try again shortly |
| `503 no_model_loaded` | No engine or friend has a model ready | Load one, or wait for a friend |
| `403 forbidden_origin` | A web page tried to use your address | Only pages on your own computer may |

Requests over 16 MiB are answered by your own computer only.

## No window, or an empty one, on Linux

On Wayland, which Ubuntu normally starts, the window needs a Vulkan driver. Ubuntu's desktop normally has one; if it is missing, `sudo apt install mesa-vulkan-drivers` installs one. A notification says so when the window can't open. A desktop without notifications shows nothing: start `./llm_mesh` in a terminal there to read the reason.

On Ubuntu 22.04 with X11 and no graphics card, the window stays empty: that is a fault in its graphics driver (Mesa), mended in Mesa 24.1. Choosing *Ubuntu* instead of *Ubuntu on Xorg* at login (behind the cog wheel) starts Wayland, where it works.

## The port is in use

Another program uses port 4010. Close it, or choose another port in Settings.

## When an update fails

In every case below, the version you had goes on working. The line at the top says what happened. To replace the program by hand, close the app, download the new version from the [releases page](https://github.com/llmMesh/llm-mesh/releases/latest) and put it where the old one was, or take `config` along.

| What the app says | What to do |
| --- | --- |
| *The app can't write to its own folder. Download the new version and replace the program yourself.* | Download the new version and replace the program by hand, or move the app to a folder you can write to. |
| *Another copy of the app is still running from this folder. Close it and try again.* | Close the other copy, then press *Try again*. |
| *The new version doesn't run on this computer, so it wasn't installed.* | Keep the version you have, and [tell us](https://github.com/llmMesh/llm-mesh/issues). Installing it by hand would give you a program that doesn't run. |
| *The program couldn't be replaced. Download the new version and replace it yourself.* | Download the new version and replace the program by hand. |
| *Version 0.3.0 didn't start, so version 0.2.0 is back.* | Keep the version you have, and [tell us](https://github.com/llmMesh/llm-mesh/issues). Settings still offers the new one if you want to try again. |

Two limits of the download: a proxy that Windows sets for each protocol, or that comes from a script, is not used; and the variable `HTTPS_PROXY` and the like, if set, go before the setting of Windows.

## It uses data while idle

The app keeps looking for friends. Measured with one friend connected, that came to about 8 MB received an hour.
