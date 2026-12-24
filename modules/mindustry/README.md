# The `mindustry` module

Reads the state of a running [Mindustry](https://mindustrygame.github.io/) game, talks
in its chat, and builds, through the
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
   working directory picked another port. Every tool also takes an optional `host`/
   `port` argument that overrides this for one call only — the desktop app's
   conversation uses this: say the game's address ("liguei na porta 6859") and the
   model passes it along itself, instead of the manifest being edited by hand.

## Tools

- `state`: a summary of the game — the wave, time to the next one, the core's health
  and position, power, the resources held, how many buildings of each kind there are,
  and how many enemies and friendly units are around. The mod's own full state (every
  building, every enemy) comes back too, as structured data, for whatever needs more
  detail than the summary.
- `chat`: says a text in the game's chat, as `[cyan][Mimi v2]:[] <text>`.
- `build_candidates`: where a block could be built near the core, closest first, in
  the same coordinates `build` expects.
- `build`: builds a block at a tile `build_candidates` gave. Costs the block's
  resources at once (refused if there are not enough), and takes a moment to finish —
  not free or instant.

All four fail, instead of crashing, when the mod is not reachable, or when whatever
answers on that host/port is not speaking the mod's own protocol — a common mistake
being the game's own multiplayer port instead of the gateway mod's: `mimi modules tools
mindustry` and `mimi modules call mindustry state` work without the game running and
say so.

## Playing a whole turn

`mimi play mindustry --task "..."` (see [MODULES.md](../../docs/MODULES.md)) lets the
model choose and run one of these tools every turn on its own, instead of a person
naming it each time. The desktop app does the same thing inside the conversation
itself, deciding from what is said whether to use a tool at all — saying "play with me"
is itself such a choice (the synthetic `mindustry.play_together`/`mindustry.stop_playing`
actions): no separate button, the loop between messages is started and stopped the same
conversational way as every other tool use.
