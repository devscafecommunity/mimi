# Troubleshooting

## Build

**Linker `x86_64-linux-gnu-gcc` not found (Arch / CachyOS)**

Arch provides `/usr/bin/gcc`, not the Debian triplet name. Install tooling and use the project linker config:

```bash
sudo pacman -S --needed base-devel gcc pkgconf openssl
```

This repository uses `.cargo/config.toml` with `linker = "cc"`. If the error persists, check for overrides:

```bash
echo "$RUSTFLAGS"
```

Remove any `-C linker=x86_64-linux-gnu-gcc` from `~/.zshrc` or `/etc/environment`.

**Linker / `gcc` not found (other distros)**

Install a C toolchain (`build-essential` on Debian/Ubuntu) and retry `cargo build`.

**OpenSSL errors**

On Debian-based images, install `pkg-config` and `libssl-dev` (see root `Dockerfile` builder stage).

## Docker Compose

**Neo4j unhealthy**

- Wait for `start_period` (30s) on first boot.
- Check logs: `docker logs mimi-neo4j`
- Default auth: `neo4j` / `mimi-password` (change in production).

**`Pandora Neo4j unavailable at …; using in-memory heatmap only`**

The command still runs, without the graph and without memories. `mimi` tries Neo4j once and
waits at most `NEO4J_CONNECT_TIMEOUT_MS` (3000) for it.

- `Connection refused`: Neo4j is not running. `docker compose up -d neo4j`.
- `no answer within 3000 ms`: the server is slow to answer, or `NEO4J_USER` / `NEO4J_PASSWORD`
  are rejected: the driver retries a rejected login until the wait is over.

**`memories are kept in Neo4j, which does not answer at …`**

The `mimi memory` commands need Neo4j: see the entry above and [MEMORY.md](./MEMORY.md).

**`neo4j-apply-schema.sh`: Connection refused**

Neo4j was still starting. Wait ~30–60s after `docker compose up -d neo4j`, then re-run `./scripts/neo4j-apply-schema.sh` (the script now waits for Bolt automatically).

**Redis health check fails**

Redis requires password `mimi-redis-password` in compose. Use the same in `REDIS_URL`.

**`mimi-core` container exits**

The image runs `/app/mimi --help` by default. Override `command` in compose for long-running modes (e.g. REPL). HTTP health on port 8080 is planned when the HTTP server entrypoint is wired.

## Neo4j schema

**`cypher-shell` not found in container**

Use the apply script from the host: `./scripts/neo4j-apply-schema.sh` (requires running `mimi-neo4j`).

**Constraint already exists**

Scripts use `IF NOT EXISTS`; safe to re-run `schema.cypher`.

## CLI

**`mimi exec` hangs after the AI response**

An Odlaguna background supervisor must not run for one-shot `mimi exec` (it keeps the Tokio runtime alive). Current behavior: only `mimi daemon` and scoped `debug skill-run` start the supervisor loop. If you still see duplicate `register`/`complete` logs, ensure you are on a build that does not call `start_odlaguna_supervisor` from `handle_exec`. For continuous watchdog + flush, use `mimi daemon`.

**Adapter errors / timeouts**

- Local Ollama (default): `ollama ps` / `ollama list`, then see [OLLAMA-LOCAL.md](./OLLAMA-LOCAL.md).
- Ollama Cloud as the primary: set `OLLAMA_API_KEY` and `OLLAMA_ENDPOINT=https://ollama.com`. The key alone keeps the local model first.
- Test the key: see [OLLAMA-CLOUD.md](./OLLAMA-CLOUD.md).
- Optional stand-ins when the primary adapter fails: Ollama Cloud (`OLLAMA_API_KEY`) and Gemini (`GEMINI_API_KEY`); `MIMI_ADAPTER_FALLBACK=off` disables them.
- The exit code tells the kinds of failure apart: 4 unreachable or timed out, 5 rejected key, 6 missing model.
- Run `mimi debug status` (when backend is connected).
- Increase adapter timeout in config; see `M1.5.5-PERFORMANCE-MONITORING.md`.

**Invalid state transition**

The FSM rejects illegal transitions. Ensure the core is not forcing `Degraded`/`Recovering` via failed health checks.

## Tests

**E2E tests flaky**

Some e2e suites use mocks and temp config; run with:

```bash
cargo test -p mimi-cli --test e2e_cli_workflow -- --test-threads=1
```

**Zenoh integration**

Live Zenoh tests need `docker compose up -d zenoh`. Mock adapter tests do not require Zenoh.

## Getting help

- Architecture: [ARCHITECTURE-OVERVIEW.md](./ARCHITECTURE-OVERVIEW.md)
- Deploy: [DEPLOYMENT.md](./DEPLOYMENT.md)
- GitHub issues: project repository
