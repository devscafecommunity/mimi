# Local models with Ollama (MiMi default LLM)

With no API key configured, MiMi talks to a local [Ollama](https://ollama.com) server on
`http://localhost:11434`. Nothing leaves the machine and there is no per-token cost. Setting
`OLLAMA_API_KEY` switches the default to Ollama Cloud — see [OLLAMA-CLOUD.md](./OLLAMA-CLOUD.md).

## Setup

```bash
# 1. Ollama running as a service (https://ollama.com/download)
systemctl status ollama

# 2. Pull the default local model (3.3 GB)
ollama pull qwen3.5:4b-q4_K_M

# 3. Check from MiMi — no environment variables needed
cargo run -p mimi-cli -- debug adapter-test ollama
cargo run -p mimi-cli -- query "Olá, MiMi!"
```

## How the backend is chosen

Environment variables win over the TOML config, which wins over the built-in defaults.

| Configuration | Endpoint | Default model |
|---------------|----------|---------------|
| Nothing set | `http://localhost:11434` | `qwen3.5:4b-q4_K_M` |
| `OLLAMA_API_KEY` set, no endpoint | `https://ollama.com` | `gemma4:31b` |
| `OLLAMA_ENDPOINT` (or `adapter.ollama.url`) set | as given | follows the endpoint: cloud model for `ollama.com`, local model otherwise |

`mimi config get adapter.ollama.url` prints `auto` while the URL is unset.

## Settings

| Variable | Local default | Purpose |
|----------|---------------|---------|
| `OLLAMA_ENDPOINT` | `http://localhost:11434` | Ollama server URL (any self-hosted host works) |
| `OLLAMA_MODEL` | `qwen3.5:4b-q4_K_M` | Model tag, as shown by `ollama list` |
| `OLLAMA_NUM_CTX` | `8192` | Context window in tokens. Changing it reloads the model |
| `OLLAMA_THINK` | `false` | `true` / `false` / `auto` (model decides). `true` fails on models without thinking support |
| `MIMI_ADAPTER_TIMEOUT` | `300000` | Request timeout in ms |

Thinking is off by default locally because it multiplies latency on a small GPU: on the
reference machine a one-word answer took 0.2 s without thinking and about 10 s with it
(700 thinking tokens).

## Sizing for an 8 GB GPU

Measured on an RTX 2060 SUPER (8 GB) that also drives the desktop (about 1.8 GB in use before
loading a model), Ollama 0.34, `qwen3.5:4b-q4_K_M`:

| `num_ctx` | VRAM taken by the model (`nvidia-smi`) | Placement |
|-----------|----------------------------------------|-----------|
| 4096 | 3768 MiB | 100% GPU |
| 8192 (default) | 3931 MiB | 100% GPU |
| 16384 | 4186 MiB | 100% GPU |

- Generation speed: about 70 tokens/s.
- Model load: about 6 s once the file is in the page cache; the very first load took about 60 s,
  which is why the local timeout is 5 minutes.
- About 2.4 GB of VRAM stays free at the default context, enough for a small embedding model.

Other tags that are candidates for 8 GB, by download size (not benchmarked here):

| Model | Size | Note |
|-------|------|------|
| `qwen3.5:4b-q8_0` | 5.2 GB | Same model, higher precision; leaves almost no VRAM headroom |
| `gemma4:e2b-it-q4_K_M` | 4.6 GB | Same family as the cloud default |
| `qwen3.5:9b-q4_K_M` | 6.6 GB | Larger than the 6.2 GB left next to a desktop session; expect part of it on the CPU |

After switching, confirm the model is fully on the GPU:

```bash
ollama ps        # PROCESSOR should read "100% GPU"
```

## Troubleshooting

| Symptom | Fix |
|---------|-----|
| `Connection refused` on port 11434 | `systemctl start ollama` (or `ollama serve`) |
| `Model '…' is not available: run ollama pull …` | Pull the model, or set `OLLAMA_MODEL` to one from `ollama list` |
| Slow answers, `ollama ps` shows a CPU share | Lower `OLLAMA_NUM_CTX` or use a smaller model |
| Answer is `AI services temporarily unavailable` | The local call failed; the cause is in the `WARN primary adapter failed` log line |

## Live tests

The adapter has tests that run against the real local server. They are ignored by default:

```bash
cargo test -p mimi-cli --test ai_ollama_local_live -- --ignored
```
