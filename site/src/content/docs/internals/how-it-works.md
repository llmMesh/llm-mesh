---
title: How it works
description: One program, three parts, and no server of ours.
---

LLM Mesh is a single Rust program with three parts that run side by side.

| Part | Job |
| --- | --- |
| **Endpoint** | An HTTP server on `127.0.0.1` that your tools talk to. It reads each request, picks a machine, and streams the answer back. |
| **Engines** | Asks your engines every five seconds what they have loaded. |
| **Network** | Finds your friends' machines, proves who belongs, and carries requests. Built on [libp2p](https://libp2p.io). |

The window only shows what these parts report, and sends them your clicks. It is drawn with [gpui](https://www.gpui.rs), not with a web page.

## Finding and reaching each other

The machines of a network find each other through the public IPFS network, prove that they know the network's code, and then talk directly, encrypted. [How machines connect](/llm-mesh/internals/connections/) shows it in two drawings.

## What travels

Machines tell members of their network their display name, their loaded models, how busy they are, and how fast they answer. Beyond that, only requests and answers go between them. There is no virtual network and no access to other programs.
