# Quick Start

Get the MiMi foundation stack running locally and run your first CLI commands.

## Prerequisites

- Rust toolchain (stable)
- Docker and Docker Compose
- An LLM backend, either:
  - local [Ollama](https://ollama.com/download) with `ollama pull qwen3.5:4b-q4_K_M` (default, fits an 8 GB GPU — see [OLLAMA-LOCAL.md](./OLLAMA-LOCAL.md)), or
  - an [Ollama Cloud](https://docs.ollama.com/cloud) API key ([create key](https://ollama.com/settings/keys))

### Arch Linux / CachyOS

```bash
sudo pacman -S --needed base-devel gcc pkgconf openssl rust docker docker-compose
sudo systemctl enable --now docker
```

Add your user to the `docker` group (log out and back in afterward):

```bash
sudo usermod -aG docker "$USER"
```

If `cargo build` fails with `linker x86_64-linux-gnu-gcc not found`, this repo sets the linker to `cc` in `.cargo/config.toml`. You still need `base-devel` / `gcc` installed.

For Pandora (C++ / M2 later):

```bash
sudo pacman -S --needed cmake clang
```

## 1. Clone and build

```bash
git clone https://github.com/devscafecommunity/mimi.git
cd mimi
cargo build --release
```

The `mimi` binary is produced from `crates/mimi-cli`.

## 2. Start infrastructure

```bash
cp .env.development.example .env   # optional: edit secrets
docker compose up -d zenoh neo4j redis
```

Services:

| Service | Ports | Purpose |
|---------|-------|---------|
| Zenoh | 7447 | Message bus |
| Neo4j | 7474, 7687 | Graph memory (Pandora) |
| Redis | 6379 | Cache |

Apply Neo4j schema and seed (M2.1):

```bash
./scripts/neo4j-apply-schema.sh
```

## 3. First commands

```bash
cargo run -p mimi-cli -- --version
cargo run -p mimi-cli -- query "What is MiMi in one sentence?" --include-context --limit 10
cargo run -p mimi-cli -- debug adapter-test ollama
cargo run -p mimi-cli -- repl
```

`repl` opens a conversation with the model: type a message, `.help` for the commands, `.exit` to leave ([details](./M1.4.3-REPL-IMPLEMENTATION.md)).

`cargo run -p mimi-desktop` opens the same conversation in a window ([details](./DESKTOP.md)).

With Neo4j running, MiMi remembers what it is told and uses it in later answers ([details](./MEMORY.md)):

```bash
cargo run -p mimi-cli -- memory add "O servidor de staging corre na porta 8443."
cargo run -p mimi-cli -- exec "Em que porta corre o staging?"
```

`query`, `exec` and `repl` call the local Ollama server by default. With `OLLAMA_API_KEY` set (or in a `.env` file in the project root) Ollama Cloud stands in when the local server cannot answer; `OLLAMA_ENDPOINT=https://ollama.com` makes it the primary.

## 4. Configuration

```bash
cargo run -p mimi-cli -- config list
cargo run -p mimi-cli -- config init development

# Ollama Cloud instead of the local GPU
export OLLAMA_API_KEY="your_key"   # from ollama.com/settings/keys
export OLLAMA_ENDPOINT="https://ollama.com"
export OLLAMA_MODEL="gemma4:31b"
```

Defaults target **local Ollama** (`http://localhost:11434`); see [OLLAMA-LOCAL.md](./OLLAMA-LOCAL.md). Cloud: [OLLAMA-CLOUD.md](./OLLAMA-CLOUD.md). Optional Gemini fallback: `GEMINI_API_KEY`.

## 5. Tests

```bash
cargo test -p mimi-core
cargo test -p mimi-cli
cargo test -p mimi-cli --test e2e_cli_workflow
```

CI runs these checks on every pull request, so run them before pushing:

```bash
cargo fmt -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
cargo audit --ignore RUSTSEC-2026-0041   # see .github/workflows/ci.yml for why
```

Tests that need a real service are ignored by default; each file's header says how to
run it (`ai_ollama_local_live`, `zenoh_router_live`, the Docker and Neo4j integration tests).

## 6. Benchmarks

See [M1.6.2-BENCHMARKS.md](./M1.6.2-BENCHMARKS.md).

## Next steps

- [DEPLOYMENT.md](./DEPLOYMENT.md) for production compose
- [TROUBLESHOOTING.md](./TROUBLESHOOTING.md) for common failures
- [M2.1-NEO4J-SCHEMA.md](./M2.1-NEO4J-SCHEMA.md) for Pandora graph model
