---
title: Connect an engine
description: Which engines work, how they are found, and what your friends can use.
---

An engine is the program that runs your models. LLM Mesh uses the ones you run yourself. It doesn't start, stop or update them.

## Found on its own

At launch, and while the Engines page is open, the app looks on your own computer at the ports these engines use:

| Engine | Port |
| --- | --- |
| Ollama | 11434 |
| LM Studio | 1234 |
| llama.cpp (`llama-server`) | 8080 |
| vLLM | 8000 |
| KoboldCpp | 5001 |
| Jan | 1337 |
| GPT4All | 4891 |
| text-generation-webui | 5000 |

An engine appears under *Found on this computer*. Nothing is sent to it beyond these questions, and nothing is shared, until you press **Use**.

The app has been run with llama.cpp and LM Studio. The others are supported from their documentation and tested against stand-ins, so [tell us](https://github.com/llmMesh/llm-mesh/issues) if one misbehaves.

## Added by address

Press **Add by address** for an engine on another port or on another computer at home. All of these work:

```text
8080
localhost:8080
192.168.1.20:11434
http://nas:8080/v1
```

Only addresses on your computer or home network are accepted. Requests to another computer at home travel there unencrypted.

If an engine asks for a key, a field for it appears. The key is kept in its own file and is only ever sent to that engine.

## What your friends can use

Friends see the models that are **loaded right now**. They can never load, unload or replace one. The app checks again just before each of their requests.

- **Ollama** unloads a model after five minutes without use. Your friends lose sight of it then, until you use it again. Ollama's `OLLAMA_KEEP_ALIVE` setting changes how long that takes.
- **Several models at an engine that doesn't say which is loaded** are marked *Only for you*.
- **Embedding models** are for you alone.
- **Online models are left out entirely**, for you too. LLM Mesh is for models that run on your own machines.

If you load an Ollama model with a special context size, a friend's request can make Ollama load the same model again with its default size.
