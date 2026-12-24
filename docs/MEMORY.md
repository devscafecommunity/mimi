# Memories

MiMi keeps what it is told to remember and hands it to the model when a prompt is about it.
A memory is a short text. It is stored in Neo4j by Pandora, with an embedding made by the local
model server, and found again by meaning: the question does not need the words of the memory.

```text
$ mimi memory add "O código da porta do escritório é 5829."
Remembered (mem:5850e948aae9ecac).
$ mimi memory add "O meu cão chama-se Faísca e é um podengo."
Remembered (mem:9fa7b01864fc9e5b).
$ mimi memory add "O servidor de staging corre na porta 8443."
Remembered (mem:61090b467c1b412b).

$ mimi memory search "como se chama o cão?"
0.51  mem:9fa7b01864fc9e5b  O meu cão chama-se Faísca e é um podengo.
0.11  mem:5850e948aae9ecac  O código da porta do escritório é 5829.
0.11  mem:61090b467c1b412b  O servidor de staging corre na porta 8443.

$ mimi exec "Qual é o código da porta do escritório?"
O código da porta do escritório é **5829**.
```

## What it needs

- **Neo4j**, for its vector index: `docker compose up -d neo4j`. The compose file runs 5.15,
  the version this was tested with. Pandora creates the index with the first memory.
- **An embedding model**: the local Ollama server with `embeddinggemma:300m-qat-q8_0` pulled
  (see [OLLAMA-LOCAL.md](./OLLAMA-LOCAL.md)). Ollama Cloud and Gemini have none here, so with only
  those in use there are no memories unless `OLLAMA_EMBED_MODEL` names a model the server has.
  `list` and `forget` compare nothing and work without one.

## Commands

| Command | What it does |
|---------|--------------|
| `mimi memory add <TEXT>` | Remember a text. The same text told twice is one memory |
| `mimi memory search <QUESTION> [--limit N]` | Show the closest memories with their similarity (5 without `--limit`) |
| `mimi memory list [--limit N]` | List the memories, newest first (20 without `--limit`) |
| `mimi memory forget <ID>` | Forget one memory |
| `mimi memory reembed` | Embed every memory again with the embedding model in use |

In a session (`mimi repl`), `.remember <TEXT>` is `memory add` without the quotes, and the
commands above are typed without `mimi`. `.status` has a `Memory` line:

```text
mimi> .remember A reunião de equipa é às quintas às 15h.
Remembered (mem:77029c6706b05bd5).
mimi> Quando é a reunião de equipa?
A reunião de equipa é às quintas-feiras às 15h.
mimi> .status
Model         qwen3.5:4b-q4_K_M at ollama (http://localhost:11434) (reachable)
Stand-ins     none
Conversation  exchanges: 1, tokens: 79 of 4096
Memory        4 memories, embedded with embeddinggemma:300m-qat-q8_0
```

With `--output json` or `--output yaml` the commands print a JSON document (which is also valid
YAML): the memory for `add`, a list for `list`, and a list of `{memory, similarity}` for
`search`.

| Exit code | Meaning |
|-----------|---------|
| 2 | The text is empty |
| 3 | The memories were embedded with another model (run `mimi memory reembed`), or no adapter in use has an embedding model |
| 4 | Neo4j or the model server does not answer |
| 6 | `forget` was given an id that no memory has, or the embedding model is not pulled |

## When the model is given memories

| Command | Memories |
|---------|----------|
| `mimi exec <TASK>` | Yes |
| `mimi query <QUESTION> --include-context` | Yes |
| `mimi query <QUESTION>` | No: this is the model alone |
| A message in `mimi repl` | Yes, recalled again for each message |

The memories close to the prompt are added as a system message that tells the model to use what
helps and not to mention the rest. Three settings decide which ones:

| Variable | Default | Effect |
|----------|---------|--------|
| `MIMI_MEMORY` | on | `off` keeps memories out of prompts. The `memory` commands work all the same |
| `MIMI_MEMORY_LIMIT` | `4` | The most memories one prompt is given |
| `MIMI_MEMORY_MIN_SIMILARITY` | `0.3` | How close a memory must be (cosine similarity, -1 to 1) |

A prompt never waits for its memories. Without Neo4j, or when the memories cannot be consulted
(the model server is down, or they were embedded with another model), the prompt is answered
without them and a warning says why.

## How well it works

Measured on the reference machine (RTX 2060 SUPER 8 GB, `qwen3.5:4b-q4_K_M`,
`embeddinggemma:300m-qat-q8_0`, Neo4j 5.15) with 24 facts stored, in Portuguese and English,
through `mimi exec`:

| Questions | With memories | With `MIMI_MEMORY=off` |
|-----------|---------------|------------------------|
| 22 about one of the facts | 22 answered with the fact | 3 |
| 20 about something else | 1 used a memory | — |

The one answer that used a memory was to "Dá-me um nome para um gato.": the model drew on the
dog's name and the favourite colour. Consulting the memories added no time that could be
measured to an `exec` (median 0.68 s with them and 0.89 s without, 15 runs each, where the
length of the answer decides).

The similarity threshold comes from the same facts and questions:

| | Right fact kept | Unrelated questions that recalled something |
|---|---|---|
| Threshold 0.3, texts phrased for the model | 22 of 22 | 3 of 20 |
| Threshold 0.4, texts as they are | 22 of 22 | 6 of 20 |

"Phrased for the model" means the prefixes EmbeddingGemma expects for a search
(`task: search result | query: ` before a question, `title: none | text: ` before a memory).
MiMi adds them for that model family and for no other. With another embedding model the
default threshold has not been measured: try `mimi memory search` with a few questions and set
`MIMI_MEMORY_MIN_SIMILARITY` between the similarity of right and wrong answers.

## Changing the embedding model

Vectors of two models cannot be compared, so the store remembers which model embedded it. After
changing `OLLAMA_EMBED_MODEL`, `add` and `search` stop with exit code 3 and name both models:

```text
ERROR [E_CONFIG]: the memories were stored with <OLD MODEL> (<N> dimensions) and cannot be compared with <NEW MODEL> (<M> dimensions): run `mimi memory reembed` to move them to the model in use
```

`mimi memory reembed` embeds every memory again with the model in use and answers
`<COUNT> memories embedded again with <NEW MODEL>.` Until then prompts are answered without
memories, with a warning. An empty store takes any model.

This path is covered by tests with stand-in embedding models of different sizes, against a
real Neo4j. It has not been run with two real embedding models.

## What is stored

In Neo4j, each memory is a `Memory` node with `id`, `text`, `created_at` (milliseconds since
1970) and `embedding`, behind the vector index `memory_embedding` (cosine). The node
`Metadata {id: "meta:memory-space"}` holds the model and the size of the vectors. The id is a
hash of the words of the text, which is why the same text is one memory.

## Limits

- Only what is told with `memory add` or `.remember` is stored. Conversations are not.
- A memory is embedded whole: EmbeddingGemma reads at most 2048 tokens, so keep a memory to one
  fact or one short paragraph.
- There is no memory without Neo4j. A client without the graph keeps memories only for as long
  as its process lives, which is what the unit tests use.

## Tests

```bash
cargo test -p mimi-core --lib pandora_memory     # the store, without Neo4j
cargo test -p mimi-cli --lib memory              # embedding, recall and the prompt block

# With a Neo4j that holds no memories (the tests stop before writing otherwise):
docker run -d --rm --name mimi-neo4j-test -p 127.0.0.1:17687:7687 \
    -e NEO4J_AUTH=neo4j/mimi-password neo4j:5.15-community
export NEO4J_URI=bolt://127.0.0.1:17687
cargo test -p mimi-core --test pandora_neo4j_integration neo4j_memories -- --ignored
cargo test -p mimi-cli --test memory_neo4j_live -- --ignored
```
