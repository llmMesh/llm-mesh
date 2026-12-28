---
title: API reference
description: The addresses that the app answers on your computer.
---

The base address is `http://127.0.0.1:4010`. `localhost` and `[::1]` work as well.

| Path | |
| --- | --- |
| `GET /v1/models` | Every model you can use now, yours and your friends' |
| `POST /v1/chat/completions` | OpenAI chat |
| `POST /v1/completions` | OpenAI text completion |
| `POST /v1/responses` | OpenAI responses |
| `POST /v1/messages` | Anthropic messages |
| `POST /v1/embeddings` | Embeddings, from your own engines only |
| `GET /health` | Whether the app is up |

Other `POST /v1/…` paths go to your own engine that has the model. Whether a path works depends on the engine that answers.

Answers are passed on as they are generated, with `"stream": true` or without.

## Errors

Errors have the shape that OpenAI's libraries expect:

```json
{
  "error": {
    "message": "…",
    "type": "invalid_request_error",
    "code": "model_not_found",
    "available_models": ["qwen3.5-9b", "gemma-3-12b"]
  }
}
```

[Troubleshooting](/llm-mesh/guides/troubleshooting/#errors-in-my-tools) lists the codes you are most likely to meet.

## Requests that a friend's machine answers

Such a request is rebuilt from the fields that shape text: messages, instructions, sampling values, response format, and tools that your own program runs. Unknown fields and tools that would run on the other machine are left out. Pictures have to be part of the request itself.

## Web pages

Pages on `localhost` may use the address. Pages from the internet get `403`.
