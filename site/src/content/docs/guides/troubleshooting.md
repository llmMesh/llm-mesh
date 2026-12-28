---
title: Troubleshooting
description: What the app is telling you, and what to do about it.
---

## We don't see each other

1. **Are both apps open?** The first meeting can take up to a minute.
2. **Do both have the same version?** Older versions may not find newer ones.
3. **Is it the same network?** Send the invitation again and join with it. Nothing breaks if your friend had already joined.
4. **Does a firewall ask about `llm_mesh.exe`?** Allow it, for outgoing connections as well.

*Your routers don't let these two machines connect* means that no direct link could be made between the two, and there is no detour for requests. What can help, on either side: turn on **Ask the router to open a port** in Settings, allow UPnP in the router, or use another internet connection.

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

## The port is in use

Another program uses port 4010. Close it, or choose another port in Settings.

## It uses data while idle

The app keeps looking for friends. Measured with one friend connected, that came to about 8 MB received an hour.
