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

The four tools above go through the gateway mod, which still fakes "building" by
editing the world directly rather than acting as a player. For MiMi to actually be a
second player in the game (seen by everyone, with her own unit), a separate process is
needed — see below.

### Playing as a real network player

The [`bot-client`](https://github.com/LyeZinho/mindustry-ia-inteface-mod/tree/feat/bot-client)
(a copy of its source ships in `bot_client/BotClient.java`, so no other repository needs
to be checked out) is a standalone Java program that joins the game as a genuine
networked player, not through the gateway at all: it does the real multiplayer
handshake, gets a real unit on the defending team (the gateway mod's `PlayerJoin` hook
recognises a player named "MiMi" and gives her one instead of making her a spectator),
and opens its own tiny control port (its game port + 1 by default):

```
MOVE <x> <y>            -- steer toward this world position
BUILD <block> <x> <y>   -- queue one build plan at this tile
STATUS                  -- one-line reply with position/building state
```

- `join_game`: has MiMi actually join, as this real player — asking her to ("entra no
  jogo") is enough, nothing to set up by hand. The first call compiles
  `bot_client/BotClient.java` against a Mindustry server jar (downloaded once, matching
  the installed Flatpak's version, and cached — pass `game_jar` to use a different one)
  and launches it in the background; later calls notice it is already running and
  joined instead of starting a second one. Takes a few seconds the first time
  (download + compile), under a second after that.
- `move`: walks MiMi's unit toward a world position (from `player_status`, not a tile).
- `build_live`: queues a real build plan at a tile, exactly the way a human clicking to
  build would — stand close enough first (`move`), and pick a clear tile, or it never
  completes.
- `player_status`: MiMi's own position and building state, read straight from the
  bot-client.

`MINDUSTRY_PLAYER_HOST`/`MINDUSTRY_PLAYER_PORT` in `module.toml` point at the
bot-client's control port (`127.0.0.1:6568` by default); `MINDUSTRY_GAME_HOST`/
`MINDUSTRY_GAME_PORT` are the game's own multiplayer address `join_game` connects to
(`127.0.0.1:6567`, vanilla Mindustry's default). Every one of these four tools also
takes matching `player_host`/`player_port` (and `join_game` also `game_host`/
`game_port`/`game_jar`) arguments that override this for one call only.

All eight tools fail, instead of crashing, when the mod or the bot-client is not
reachable, or when whatever answers on that host/port is not speaking the expected
protocol — a common mistake being the game's own multiplayer port instead of the
gateway mod's: `mimi modules tools mindustry` and `mimi modules call mindustry state`
work without the game running and say so.

## Playing a whole turn

`mimi play mindustry --task "..."` (see [MODULES.md](../../docs/MODULES.md)) lets the
model choose and run one of these tools every turn on its own, instead of a person
naming it each time. The desktop app does the same thing inside the conversation
itself, deciding from what is said whether to use a tool at all — saying "play with me"
is itself such a choice (the synthetic `mindustry.play_together`/`mindustry.stop_playing`
actions): no separate button, the loop between messages is started and stopped the same
conversational way as every other tool use.
