# Local models with Ollama (MiMi default LLM)

MiMi talks to a local [Ollama](https://ollama.com) server on `http://localhost:11434` unless an
endpoint says otherwise. There is no per-token cost, and with no cloud key set nothing leaves
the machine. A key for a cloud service does not replace the local model: it makes that service
a stand-in for when the local server cannot answer (see "When the model cannot answer" below
and [OLLAMA-CLOUD.md](./OLLAMA-CLOUD.md)).

## Setup

```bash
# 1. Ollama running as a service (https://ollama.com/download)
systemctl status ollama

# 2. Pull the default local models: chat (3.3 GB) and embeddings (338 MB)
ollama pull qwen3.5:4b-q4_K_M
ollama pull embeddinggemma:300m-qat-q8_0

# 3. Check from MiMi — no environment variables needed
cargo run -p mimi-cli -- debug adapter-test ollama   # chat and embeddings
cargo run -p mimi-cli -- query "Olá, MiMi!"
cargo run -p mimi-cli -- repl                        # a conversation with the model
```

On a terminal `query` prints the answer while the model writes it. Piped output, `--output json`
and `--output yaml` get the complete answer at once; `--stream` and `--no-stream` force either
behaviour for text output.

`repl` keeps a conversation going: each message is sent with the earlier ones, up to half of
the context (`OLLAMA_NUM_CTX`). See [M1.4.3-REPL-IMPLEMENTATION.md](./M1.4.3-REPL-IMPLEMENTATION.md).

## How the backend is chosen

Environment variables win over the TOML config, which wins over the built-in defaults.

| Configuration | Endpoint | Default model |
|---------------|----------|---------------|
| Nothing set | `http://localhost:11434` | `qwen3.5:4b-q4_K_M` |
| `OLLAMA_API_KEY` set, no endpoint | `http://localhost:11434`; the cloud is a stand-in | `qwen3.5:4b-q4_K_M` |
| `OLLAMA_ENDPOINT` (or `adapter.ollama.url`) set | as given | follows the endpoint: cloud model for `ollama.com`, local model otherwise |

`mimi config get adapter.ollama.url` prints `auto` while the URL is unset.

## Settings

| Variable | Local default | Purpose |
|----------|---------------|---------|
| `OLLAMA_ENDPOINT` | `http://localhost:11434` | Ollama server URL (any self-hosted host works) |
| `OLLAMA_MODEL` | `qwen3.5:4b-q4_K_M` | Model tag, as shown by `ollama list` |
| `OLLAMA_NUM_CTX` | `8192` | Context window in tokens. Changing it reloads the model |
| `OLLAMA_THINK` | `false` | `true` / `false` / `auto` (model decides). `true` fails on models without thinking support |
| `OLLAMA_TEMPERATURE` | `0.4` | Sampling temperature, `0` to `2`. `0` gives the same answer every time; the model's own default is `1`. A value outside the range is ignored |
| `OLLAMA_EMBED_MODEL` | `embeddinggemma:300m-qat-q8_0` | Model used for embeddings |
| `MIMI_ADAPTER_TIMEOUT` | `300000` | Request timeout in ms |
| `MIMI_ADAPTER_FALLBACK` | `auto` | `off` keeps every prompt on this server, see below |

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
- With the embedding model loaded as well, both run 100% on the GPU and about 2.3 GB of VRAM
  stays free (5888 MiB of 8192 in use, desktop included).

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

## Embeddings

`embeddinggemma:300m-qat-q8_0` is the default: multilingual, 768 dimensions, about 0.6 GB of
VRAM, and it stays on the GPU next to the chat model. It reads at most 2048 tokens per text, so
longer documents have to be split before they are embedded. MiMi uses it for its memories:
see [MEMORY.md](./MEMORY.md).

It was picked by measuring three candidates on this machine with the chat model loaded, on 24
questions in Portuguese and English over 24 short texts that are easy to confuse (three
different ports, three different meetings, and so on):

| Model | Right text ranked first | Extra VRAM | Placement |
|-------|-------------------------|------------|-----------|
| `embeddinggemma:300m-qat-q8_0` | 23 of 24 | 593 MiB | 100% GPU |
| `bge-m3:567m-fp16` | 22 of 24 | 807 MiB | 100% GPU |
| `qwen3-embedding:0.6b` | 22 of 24 | 1670 MiB | 61% GPU, rest on the CPU |

Once loaded, one query takes roughly 50 to 90 ms with any of them. `embeddinggemma-2` could not be tried: it needs a
newer Ollama than 0.34. Vectors from different models cannot be mixed, so changing
`OLLAMA_EMBED_MODEL` means embedding the stored texts again.

## Structured output

The adapter can ask for an answer in a fixed JSON shape (`AiAdapter::invoke_structured` with a
JSON Schema). The local server constrains the model to the schema. Ollama Cloud does not, so
there the answer is only guaranteed to be JSON.

## When the model cannot answer

`query` and `exec` fail with the cause and a non-zero exit code:

| Exit code | Meaning | Typical message |
|-----------|---------|-----------------|
| 4 | The server could not be reached, timed out, is rate limiting, or answered with an error | `cannot reach Ollama at http://localhost:11434 (Connection refused …)` |
| 5 | The API key was rejected | `ERROR [E_AUTH]: …` |
| 6 | The model is not there | `model '…' is not available: run ollama pull …` |
| 1 | Several adapters were tried and all failed | `all adapters failed: ollama (…): …; gemini: …` |

Other backends stand in for the local server only when their own key is set: Ollama Cloud with
`OLLAMA_API_KEY` and Gemini with `GEMINI_API_KEY`. Each uses its own endpoint and default
model, and the local server is never sent their keys. With a key set, a prompt the local server could not answer is sent to that service;
`MIMI_ADAPTER_FALLBACK=off` prevents that. An answer that has started to print is never
continued by another backend.

## Troubleshooting

| Symptom | Fix |
|---------|-----|
| `cannot reach Ollama at …` | `systemctl start ollama` (or `ollama serve`) |
| `model '…' is not available: run ollama pull …` | Pull the model, or set `OLLAMA_MODEL` to one from `ollama list` |
| `Embeddings unavailable` in `debug adapter-test` | `ollama pull embeddinggemma:300m-qat-q8_0` |
| Slow answers, `ollama ps` shows a CPU share | Lower `OLLAMA_NUM_CTX` or use a smaller model |

## Live tests

The adapter has tests that run against the real local server. They are ignored by default:

```bash
cargo test -p mimi-cli --test ai_ollama_local_live -- --ignored
```
