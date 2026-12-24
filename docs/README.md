# Documentation Directory

Comprehensive documentation for the MiMi project.

## Getting started

- [QUICKSTART.md](./QUICKSTART.md) — build, docker compose, first commands
- [ARCHITECTURE-OVERVIEW.md](./ARCHITECTURE-OVERVIEW.md) — components and data flow
- [SEQUENCE-DIAGRAMS.md](./SEQUENCE-DIAGRAMS.md) — CLI, WebSocket, auth flows

## Operations

- [DEPLOYMENT.md](./DEPLOYMENT.md) — production checklist
- [MONITORING.md](./MONITORING.md) — health checks and signals
- [SCALING.md](./SCALING.md) — Zenoh, Neo4j, Redis, core
- [TROUBLESHOOTING.md](./TROUBLESHOOTING.md) — common issues

## API & performance

- [OLLAMA-LOCAL.md](./OLLAMA-LOCAL.md) — default LLM backend: local models on the GPU
- [OLLAMA-CLOUD.md](./OLLAMA-CLOUD.md) — hosted LLM backend (API key, models)
- [API-REFERENCE.md](./API-REFERENCE.md) — CLI, auth, WebSocket, adapters
- [M1.6.2-BENCHMARKS.md](./M1.6.2-BENCHMARKS.md) — Criterion suites

## M1 phase docs

- `M1.2.*` — message bus and serialization
- `M1.4.*` — Beatrice CLI, REPL, WebSocket, auth, performance
- `M1.5.*` — AI adapters and registry
- [M1.6-M2-LANDSCAPE.md](./M1.6-M2-LANDSCAPE.md) — roadmap status

## M2 Pandora

- [DESKTOP.md](./DESKTOP.md) — the desktop app: a conversation with the model in a window
- [MEMORY.md](./MEMORY.md) — memories: `mimi memory`, recall in prompts, measurements
- [MODULES.md](./MODULES.md) — modules: addons that give MiMi tools, written in any language or taken from MCP servers
- [M2.1-NEO4J-SCHEMA.md](./M2.1-NEO4J-SCHEMA.md) — graph model, DDL, seed
- [M3.1-DOCKER-ISOLATION.md](./M3.1-DOCKER-ISOLATION.md) — skill worker containers (Ryzu)
- [M3.2-ODLAGUNA.md](./M3.2-ODLAGUNA.md) — watchdog & timeouts
- [M2.2-HEATMAP-NEO4J.md](./M2.2-HEATMAP-NEO4J.md) — L1 heatmap + Neo4j persistence

## Plans

Implementation plans live in `docs/plans/`.
