# The `mindustry` module

Reads the state of a running [Mindustry](https://mindustrygame.github.io/) game and
talks in its chat, through the
[`mimi-gateway`](https://github.com/LyeZinho/mindustry-ia-inteface-mod) mod. That mod
runs inside the game (or a dedicated server) and listens on a TCP socket; this module
is the other end of that socket, speaking MCP to MiMi on one side and the mod's own
line protocol on the other.

## Before using it

1. Install `mimi-gateway` in the game's (or server's) `mods/` folder (see that repo's
   README for paths).
2. Start the game or server and load a map. The log shows `[Mimi Gateway] Servidor
   iniciado na porta 9000` when it is listening.
3. `MINDUSTRY_HOST` / `MINDUSTRY_PORT` in `module.toml` point at `127.0.0.1:9000` by
   default; change them if the game runs elsewhere, or if a `mimi_port.txt` in its
   working directory picked another port.

## Tools

- `state`: a summary of the game — the wave, time to the next one, the core's health
  and position, power, the resources held, how many buildings of each kind there are,
  and how many enemies and friendly units are around. The mod's own full state (every
  building, every enemy) comes back too, as structured data, for whatever needs more
  detail than the summary.
- `chat`: says a text in the game's chat, as `[cyan][Mimi v2]:[] <text>`.

Both fail, instead of crashing, when the mod is not reachable: `mimi modules tools
mindustry` and `mimi modules call mindustry state` work without the game running and
say so.

## What this module does not do yet

Nothing here builds, moves a unit, or decides anything: it is read and talk only, the
second step of a larger plan. Playing the game — choosing what to build, reacting to
waves — is a later module, likely `mimi play mindustry` using these same tools plus new
ones for building and moving.
