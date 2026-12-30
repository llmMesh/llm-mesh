---
title: Who answers
description: How a machine is picked for each request.
---

An engine answers one request at a time, so it matters both who has the model and who is busy.

1. **Your own computer** answers if one of its engines has the model. If all of those are busy, a machine that is free and has the same model answers instead; if there is none, the request waits at home.
2. **The machine that knows the conversation** comes next. Reading a long conversation takes time, and the engine still has it in memory. In one test with a long text, the next answer began after 0.24 s on the same machine and after 6.6 s on another.
3. **The least busy machine** gets everything else.

A conversation is recognised by how it begins: the model, the instructions and your first message. The app keeps a fingerprint of that in memory for ten minutes after the last message, never the text. A conversation moves on if its machine has at least two requests more than the least busy one.

## When two names are the same model

Engines write the same model in different ways: `gemma-3-27b`, `google/gemma-3-27b`, `gemma3:27b`, `gemma-3-27b-Q4_K_M`, `gemma-3-27b@q4_k_m`, `lmstudio-community/gemma-3-27b-GGUF` and `gemma-3-27b:2` all name one model. Another quantization counts as the same model. So does another loaded copy, written with a last `:<digits>`; a size such as `:8b` or `-8b` is part of the name.

When more than one model fits, the exact name comes first, then one that differs only by a trailing `:<digits>`, then a wider match. A wider match that is loaded here answers before a friend's; one that would have to be loaded first answers only if no friend has the model ready. A machine that is in no network compares names strictly. The lists the app shows and the status it gives friends still keep each exact name separate.

## When a machine fails

If it can't be reached, is full, or fails before the first part of the answer, the next machine is asked, three friends at most. One that failed comes last for 30 seconds.

Once the first part of an answer has arrived, nothing is tried again. If the machine goes away then, the answer ends there, and your next message goes elsewhere.

## Waiting lines

Each engine has a line of its own. Your requests go ahead of your friends'.

| | At most |
| --- | --- |
| Your own requests waiting | 32 |
| Friends' requests waiting | 16 |
| Of one friend | 4 |
