<img src="site/public/favicon.svg" width="56" alt="">

# LLM Mesh

Share the AI models on your computers with friends, with no server in between.

You run Ollama, LM Studio or llama.cpp as usual. LLM Mesh joins your computer and your friends' into a small private network, and gives your tools one address, `http://127.0.0.1:4010/v1`. Each request goes to a computer that has the model loaded.

![The Network page, with three machines](site/src/assets/network.png)

- **No account and no server of ours.** Computers find each other over the public IPFS network, then talk encrypted.
- **Your computer first.** It answers your own requests whenever it has the model.
- **Friends can't change what is loaded,** read your files or run tools on your machine.

**[Documentation](https://llmmesh.github.io/llm-mesh/)** · [Getting started](https://llmmesh.github.io/llm-mesh/start/getting-started/) · [Releases](https://github.com/llmMesh/llm-mesh/releases)

## Build

```sh
cargo run --release -p llm_mesh
```

Windows is supported. The code compiles on Linux, but the window hasn't been tried there. More in [Build it yourself](https://llmmesh.github.io/llm-mesh/internals/building/).

## License

[MIT](LICENSE)
