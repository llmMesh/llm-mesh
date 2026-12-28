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

## Finding each other

1. A network's code is a random secret. Several keys are made from it, each for one purpose, and none reveals another.
2. One key says *where* to meet in the DHT, the shared address book of the public IPFS network. Each machine leaves a note there.
3. The note holds the machine's addresses, encrypted with a second key. Notes that don't open with it are ignored, so made-up machines are never contacted.
4. The machines connect and prove to each other that they know the secret, without sending it. A stranger gets a plain *no*, and isn't told which network was meant.

Machines that have met remember each other's addresses and call directly the next time. An invitation also holds the address of whoever sent it, so a first meeting often doesn't need the DHT.

## Getting through routers

Most home routers block calls from outside. The app tries, in this order of preference:

1. a direct connection, on the home network or through a port that the router opened;
2. a **hole punch**: both sides call at the same moment, so that each router takes the other's call for an answer.

The two sides have to agree on that moment before they can talk. For this they use a **relay**: one of the many public IPFS computers that lend a little of their connection to introduce others. We don't run any. Such a relay usually passes on no more than 128 KiB or two minutes of encrypted traffic, and is dropped as soon as the direct link is there.

**Requests and answers never go through a relay.** If the hole punch fails, the two machines can't use each other's models, and the app says so. This mostly happens when both sides are behind strict routers, as in some companies and on some mobile networks.

## What travels

Machines tell members of their network their display name, their loaded models, how busy they are, and how fast they answer. Beyond that, only requests and answers go between them. There is no virtual network and no access to other programs.
