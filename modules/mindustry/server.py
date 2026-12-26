#!/usr/bin/env python3
"""The `mindustry` module: reads the game state and talks in its chat.

MiMi starts this program and speaks MCP with it over its standard input and output
(see `modules/example/server.py` for the protocol in plain terms). This module is the
other end of the mimi-gateway mod's own TCP socket: it connects to it once per tool
call, reads or writes one thing, and disconnects. It keeps no state of its own between
calls, and nothing here decides anything — it only reads and talks.
"""

import json
import os
import socket
import subprocess
import sys
import time

HOST = os.environ.get("MINDUSTRY_HOST", "127.0.0.1")
PORT = int(os.environ.get("MINDUSTRY_PORT", "9000"))
CONNECT_TIMEOUT = float(os.environ.get("MINDUSTRY_CONNECT_TIMEOUT", "5"))
READ_TIMEOUT = float(os.environ.get("MINDUSTRY_READ_TIMEOUT", "5"))
# Game ticks per second (Mindustry runs at 60), used to turn waveTime into seconds.
TICKS_PER_SECOND = 60
# Mindustry's tile size in world units (pixels), for converting an absolute tile
# position into the world coordinates `move` needs -- the tile's own centre, not
# its corner.
WORLD_TILE_SIZE = 8

PROTOCOL_VERSIONS = ["2026-07-28"]


class GameUnreachable(Exception):
    """The mod could not be reached, or did not answer as expected."""


def connect(arguments=None):
    arguments = arguments or {}
    host = str(arguments.get("host") or HOST)
    port = int(arguments.get("port") or PORT)
    try:
        return socket.create_connection((host, port), timeout=CONNECT_TIMEOUT)
    except OSError as error:
        raise GameUnreachable(
            f"could not connect to the Mindustry mod at {host}:{port} ({error}); "
            "is the game (or a dedicated server) running with the mimi-gateway mod "
            "loaded?"
        ) from error


def read_state(sock):
    """Reads one line of the mod's state, the first one it sends after connecting."""
    sock.settimeout(READ_TIMEOUT)
    try:
        with sock.makefile("r", encoding="utf-8", errors="replace") as lines:
            line = lines.readline()
    except OSError as error:
        # A socket that answers but not with the mod's own protocol (the game's own
        # network port, say, instead of the gateway's) times out or resets here,
        # not in connect(): refused the same way, not a crash.
        raise GameUnreachable(
            f"connected, but the mod did not answer in time ({error}); is this the "
            "mimi-gateway port, not the game's own multiplayer port?"
        ) from error
    if not line:
        raise GameUnreachable("the mod closed the connection before sending a state")
    try:
        return json.loads(line)
    except ValueError as error:
        raise GameUnreachable(
            f"the mod did not answer with JSON state ({error}); it began with "
            f"{line[:80]!r}"
        ) from error


def building_counts(buildings):
    counts = {}
    for building in buildings:
        name = building.get("block", "?")
        counts[name] = counts.get(name, 0) + 1
    return counts


def summarize(state):
    resources = {name: amount for name, amount in state.get("resources", {}).items() if amount}
    return {
        "wave": state.get("wave"),
        "wave_time_seconds": round(state.get("waveTime", 0) / TICKS_PER_SECOND, 1),
        "map": {"width": state.get("mapWidth"), "height": state.get("mapHeight")},
        "core": state.get("core", {}),
        "power": state.get("power", {}),
        "resources": resources,
        "building_counts": building_counts(state.get("buildings", [])),
        "num_buildings": len(state.get("buildings", [])),
        "num_enemies": len(state.get("enemies", [])),
        "num_friendly_units": len(state.get("friendlyUnits", [])),
        "action_failed": bool(state.get("actionFailed", False)),
    }


def describe(summary):
    core = summary["core"]
    hp = round(core.get("hp", 0) * 100)
    lines = [
        f"Wave {summary['wave']}, next in {summary['wave_time_seconds']}s.",
        f"Core at ({core.get('x')}, {core.get('y')}): {hp}% health.",
        f"{summary['num_buildings']} buildings, {summary['num_friendly_units']} "
        f"friendly units, {summary['num_enemies']} enemies nearby.",
    ]
    if summary["resources"]:
        held = ", ".join(f"{name} {amount}" for name, amount in summary["resources"].items())
        lines.append(f"Resources: {held}.")
    if summary["action_failed"]:
        lines.append("The last action given to the mod failed.")
    options = summary.get("live_build_options")
    if options:
        shown = "; ".join(
            f"move world ({o['world_x']}, {o['world_y']}) / build_live tile "
            f"({o['tile_x']}, {o['tile_y']}), {o['tiles_from_player']} tiles from "
            f"where the player is"
            for o in options
        )
        lines.append(
            f"Free spots for live play, pick whichever suits what is actually "
            f"needed right now, not just the first one: {shown}."
        )
    return "\n".join(lines)


def get_state(arguments):
    sock = connect(arguments)
    try:
        state = read_state(sock)
        live_options = fetch_live_build_options(sock, state.get("player", {}))
    finally:
        sock.close()
    summary = summarize(state)
    summary["live_build_options"] = live_options
    return {
        "content": [{"type": "text", "text": describe(summary)}],
        "structuredContent": {"summary": summary, "full_state": state},
    }


def send_chat(arguments):
    text = str(arguments.get("text", "")).strip()
    if not text:
        return failure("chat needs a non-empty `text`")
    # The mod rejoins everything after the command name with ";", so a message that
    # itself has a ";" in it comes through whole.
    sock = connect(arguments)
    try:
        sock.sendall(f"MSG;{text}\n".encode("utf-8"))
        # A moment for the mod to read it before the socket is closed.
        time.sleep(0.3)
    finally:
        sock.close()
    return {"content": [{"type": "text", "text": f"Sent to the game's chat: {text}"}]}


def failure(text):
    return {"content": [{"type": "text", "text": text}], "isError": True}


# BUILD counts tiles from the core with a fixed offset the mod itself uses
# (`x = tile - core + 15`), while GET_BUILD_CANDIDATES answers in tiles of the map.
# Candidates are converted here so a model only ever sees one coordinate space: the
# same one BUILD itself expects.
GRID_OFFSET = 15


def read_command_reply(sock, cmd_name, timeout):
    """Reads lines until one answers `cmd_name`, skipping the state lines in between."""
    sock.settimeout(timeout)
    deadline = time.time() + timeout
    try:
        with sock.makefile("r", encoding="utf-8", errors="replace") as lines:
            while time.time() < deadline:
                line = lines.readline()
                if not line:
                    raise GameUnreachable(
                        f"the mod closed the connection before answering {cmd_name}"
                    )
                try:
                    reply = json.loads(line)
                except ValueError:
                    continue
                if reply.get("cmd") == cmd_name:
                    return reply
    except OSError as error:
        raise GameUnreachable(
            f"connected, but the mod did not answer {cmd_name} in time ({error}); is "
            "this the mimi-gateway port, not the game's own multiplayer port?"
        ) from error
    raise GameUnreachable(f"the mod did not answer {cmd_name} within {timeout}s")


def tile_to_live(tile):
    """An absolute-tile candidate from the mod's own reply, converted into what live
    play (`move`/`build_live`, a separate real network player, not the gateway) needs
    directly: the tile itself, and the world position at its centre."""
    tile_x, tile_y = tile["x"], tile["y"]
    return {
        "tile_x": tile_x,
        "tile_y": tile_y,
        "world_x": tile_x * WORLD_TILE_SIZE + WORLD_TILE_SIZE / 2,
        "world_y": tile_y * WORLD_TILE_SIZE + WORLD_TILE_SIZE / 2,
    }


MAX_LIVE_BUILD_OPTIONS = 3


def fetch_live_build_options(sock, player):
    """A few free tiles near the core, ready for live play -- fetched over `sock`
    (already connected, mid some other exchange) using a generic, universally
    buildable block as a stand-in just to ask the mod "what's free near the core",
    not a suggestion to build that particular block. Best-effort: folded into
    `state`'s own context every turn, so a turn that never explicitly asks for
    build_candidates still has somewhere concrete to move/build_live toward,
    instead of nothing at all (decide() picks one tool a turn, with no memory of
    an earlier turn's answer carried into this one).

    Deliberately options, not a single verdict: always handing over "the" answer
    (the single nearest tile, the same greedy pick a human reaches for too) made
    her visibly mirror wherever the player was already building, with no decision
    of her own really being made. Distance to the player is given as information,
    not used to silently exclude anything here -- the choice of which one (if
    any) actually fits what is needed right now is left to the model."""
    try:
        sock.sendall(b"GET_BUILD_CANDIDATES;copper-wall\n")
        reply = read_command_reply(sock, "GET_BUILD_CANDIDATES", READ_TIMEOUT)
    except GameUnreachable:
        return []
    candidates = reply.get("data") or []
    player_x, player_y = player.get("x"), player.get("y")
    has_player_pos = isinstance(player_x, (int, float)) and isinstance(player_y, (int, float))
    options = []
    for tile in candidates[:MAX_LIVE_BUILD_OPTIONS]:
        option = tile_to_live(tile)
        if has_player_pos:
            option["tiles_from_player"] = abs(tile["x"] - player_x) + abs(tile["y"] - player_y)
        else:
            option["tiles_from_player"] = None
        options.append(option)
    return options


def build_candidates(arguments):
    block = str(arguments.get("block", "")).strip()
    if not block:
        return failure("build_candidates needs a `block`")

    sock = connect(arguments)
    try:
        core = read_state(sock).get("core", {})
        sock.sendall(f"GET_BUILD_CANDIDATES;{block}\n".encode("utf-8"))
        reply = read_command_reply(sock, "GET_BUILD_CANDIDATES", READ_TIMEOUT)
    finally:
        sock.close()

    if "error" in reply:
        return failure(f"build_candidates: {reply['error']}")

    candidates = [
        {
            "x": tile["x"] - core.get("x", 0) + GRID_OFFSET,
            "y": tile["y"] - core.get("y", 0) + GRID_OFFSET,
            "score": tile.get("score", 0),
            **tile_to_live(tile),
        }
        for tile in reply.get("data", [])
    ]
    if not candidates:
        text = f"No place found to build {block} near the core."
    else:
        shown = ", ".join(f"({c['x']}, {c['y']})" for c in candidates[:5])
        text = f"{len(candidates)} places to build {block}, closest to the core first: {shown}"
    return {
        "content": [{"type": "text", "text": text}],
        "structuredContent": {"block": block, "candidates": candidates},
    }


def build(arguments):
    block = str(arguments.get("block", "")).strip()
    if not block:
        return failure("build needs a `block`")
    try:
        x, y = int(arguments["x"]), int(arguments["y"])
    except (KeyError, TypeError, ValueError):
        return failure("build needs integer `x` and `y`, as given by build_candidates")
    try:
        rotation = int(arguments.get("rotation", 0))
    except (TypeError, ValueError):
        rotation = 0

    sock = connect(arguments)
    try:
        sock.sendall(f"BUILD;{block};{x};{y};{rotation}\n".encode("utf-8"))
        time.sleep(0.3)
        # The mod answers nothing: the next state line says whether it was refused
        # at once (bad tile, missing resources). Whether it later finishes building
        # only shows up in a later `state` call.
        failed = False
        try:
            failed = bool(read_state(sock).get("actionFailed", False))
        except GameUnreachable:
            pass
    finally:
        sock.close()

    if failed:
        return failure(f"build {block} at ({x}, {y}) was refused (bad tile, or not enough resources)")
    return {"content": [{"type": "text", "text": f"Asked to build {block} at ({x}, {y}); it takes a moment."}]}


# --- Playing as a real network player (not through the gateway mod) --------
# A separate process (the bot-client, https://github.com/LyeZinho/mindustry-ia-
# inteface-mod, branch feat/bot-client; a copy of its source ships in
# bot_client/BotClient.java so no other repository needs to be checked out)
# joins the game as a genuine networked player and exposes a tiny control port
# (its own game port + 1 by default) -- this does not go through the gateway
# mod at all. `join_game` below starts it (or notices it is already running)
# the first time anyone asks MiMi to join; `move`/`build_live`/`player_status`
# only talk to its control port once it has.
PLAYER_HOST = os.environ.get("MINDUSTRY_PLAYER_HOST", "127.0.0.1")
PLAYER_PORT = int(os.environ.get("MINDUSTRY_PLAYER_PORT", "6568"))

GAME_HOST = os.environ.get("MINDUSTRY_GAME_HOST", "127.0.0.1")
GAME_PORT = int(os.environ.get("MINDUSTRY_GAME_PORT", "6567"))
GAME_JAR = os.environ.get("MINDUSTRY_GAME_JAR", "")

BOT_CLIENT_DIR = os.path.join(os.path.dirname(os.path.abspath(__file__)), "bot_client")
BOT_CLIENT_CACHE = os.environ.get("MINDUSTRY_BOT_CACHE", os.path.expanduser("~/.cache/mimi-mindustry-bot"))
JOIN_TIMEOUT = float(os.environ.get("MINDUSTRY_JOIN_TIMEOUT", "15"))

# Common install paths for a game jar with the classes bot_client/BotClient.java
# needs (mindustry.net.*, mindustry.gen.Call, mindustry.core.UI...), checked in
# order, first match wins. A dedicated server's server-release.jar works too.
GAME_JAR_GLOBS = [
    "/var/lib/flatpak/app/com.github.Anuken.Mindustry/*/*/*/files/bin/Mindustry.jar",
    os.path.expanduser(
        "~/.local/share/flatpak/app/com.github.Anuken.Mindustry/*/*/*/files/bin/Mindustry.jar"
    ),
    os.path.expanduser("~/.local/share/Mindustry/Mindustry.jar"),
]


def detect_installed_game_version():
    """The exact version string (e.g. "v159.6") of the Flatpak game install,
    if there is one -- used to fetch a matching server jar, since the version
    must match for the real multiplayer handshake to accept the connection."""
    try:
        result = subprocess.run(
            ["flatpak", "list", "--columns=application,version"],
            capture_output=True,
            text=True,
            timeout=5,
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    for line in result.stdout.splitlines():
        if "com.github.Anuken.Mindustry" in line:
            parts = line.split()
            if parts:
                return parts[-1]
    return None


def download_server_jar(version):
    """A dedicated server's jar has every class bot_client/BotClient.java needs
    (mindustry.net.*, mindustry.gen.*...) without needing a graphics backend at
    all -- unlike the installed desktop client jar, which only bundles a real
    windowed backend (no arc.backend.headless), so BotClient fails to compile
    against it. Downloaded once per version, then cached."""
    cached = os.path.join(BOT_CLIENT_CACHE, f"server-release-{version}.jar")
    if os.path.isfile(cached):
        return cached
    url = f"https://github.com/Anuken/Mindustry/releases/download/{version}/server-release.jar"
    os.makedirs(BOT_CLIENT_CACHE, exist_ok=True)
    import urllib.request

    try:
        urllib.request.urlretrieve(url, cached)
    except OSError as error:
        raise GameUnreachable(f"could not download the matching server jar ({url}): {error}") from error
    return cached


def find_game_jar(arguments):
    override = arguments.get("game_jar") or GAME_JAR
    if override:
        if not os.path.isfile(override):
            raise GameUnreachable(f"game_jar {override!r} does not exist")
        return override

    version = detect_installed_game_version()
    if version:
        try:
            return download_server_jar(version)
        except GameUnreachable:
            pass  # fall through to a locally installed jar instead

    import glob

    for pattern in GAME_JAR_GLOBS:
        matches = sorted(glob.glob(pattern))
        if matches:
            return matches[-1]
    raise GameUnreachable(
        "could not find a Mindustry server jar to join with (no Flatpak install "
        "detected, to fetch a matching one, and none found locally either); pass "
        "`game_jar` with its path, or set MINDUSTRY_GAME_JAR"
    )


def bot_client_classes(game_jar):
    """Compiles bot_client/BotClient.java once, reusing the cache if it is
    already up to date, so joining after the first time is instant."""
    classes_dir = os.path.join(BOT_CLIENT_CACHE, "classes")
    marker = os.path.join(classes_dir, "mimi", "BotClient.class")
    source = os.path.join(BOT_CLIENT_DIR, "BotClient.java")
    if os.path.isfile(marker) and os.path.getmtime(marker) >= os.path.getmtime(source):
        return classes_dir
    os.makedirs(classes_dir, exist_ok=True)
    result = subprocess.run(
        ["javac", "-d", classes_dir, "-cp", game_jar, source],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        raise GameUnreachable(f"could not compile the bot client: {result.stderr[-2000:]}")
    return classes_dir


def control_port_status(host, port):
    """None if nothing answers; otherwise the bot-client's own STATUS reply."""
    try:
        sock = socket.create_connection((host, port), timeout=1.0)
    except OSError:
        return None
    try:
        return player_command(sock, "STATUS")
    except GameUnreachable:
        return None
    finally:
        sock.close()


def pid_file(control_host, control_port):
    safe = f"{control_host}_{control_port}".replace("/", "_").replace(":", "_")
    return os.path.join(BOT_CLIENT_CACHE, "pids", f"{safe}.pid")


def already_launched(control_host, control_port):
    """True if a bot-client aimed at this exact control address is still alive,
    whether or not it has joined yet -- control_port_status alone cannot tell this:
    its control port only comes up *after* a successful join, so a client stuck
    mid-handshake (a bad target that never completes one, for instance) looks
    exactly like "nothing running" by that signal alone, and gets relaunched on
    every single call forever otherwise -- a real pile-up of java processes, not a
    hypothetical one, that has crashed this very machine once already."""
    path = pid_file(control_host, control_port)
    try:
        with open(path) as f:
            pid = int(f.read().strip())
    except (OSError, ValueError):
        return False
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    return True


def was_connected_before(control_host, control_port):
    """True if a bot-client was ever launched for this control address, whether or
    not it is still alive -- the difference between "lost the connection" (it was
    running, it is not anymore) and plain "not joined yet" (never even tried),
    which otherwise look identical from a single refused connection alone."""
    return os.path.exists(pid_file(control_host, control_port))


def record_launch(control_host, control_port, pid):
    path = pid_file(control_host, control_port)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write(str(pid))


def join_game(arguments):
    try:
        game_host = str(arguments.get("game_host") or GAME_HOST)
        game_port = int(arguments.get("game_port") or GAME_PORT)
    except (TypeError, ValueError):
        return failure("join_game needs an integer `game_port`")
    control_host = str(arguments.get("player_host") or PLAYER_HOST)
    # Same source of truth move/build_live/player_status use (PLAYER_PORT),
    # not an ad hoc game_port+1 of its own -- the two used to disagree whenever
    # MINDUSTRY_PLAYER_PORT was set to anything other than the default.
    control_port = int(arguments.get("player_port") or PLAYER_PORT)

    # The single most common mistake: giving the gateway's own port (MINDUSTRY_PORT,
    # the mod's private JSON socket) as if it were the game's real multiplayer port.
    # Connecting there is not refused by the OS (the gateway accepts the TCP
    # connection, it just never speaks the real game protocol back), so without this
    # check the join silently hangs instead of failing -- the exact shape of the
    # pile-up `already_launched` now also guards against.
    gateway_port = PORT
    if game_port == gateway_port and not arguments.get("game_jar"):
        return failure(
            f"game_port {game_port} looks like the gateway's own port (MINDUSTRY_PORT), "
            "not the game's real multiplayer port -- they are two different things. "
            "The real one is usually different (6567 by default); pass it as `game_port` "
            "if you know it, or leave `game_port` out to use the default."
        )

    already = control_port_status(control_host, control_port)
    if already is not None:
        return {
            "content": [
                {
                    "type": "text",
                    "text": f"Already running on the control port {control_port}: {already}",
                }
            ],
            "structuredContent": {"control_port": control_port},
        }
    if already_launched(control_host, control_port):
        return {
            "content": [
                {
                    "type": "text",
                    "text": f"Already trying to join {game_host}:{game_port}; "
                    "check again with player_status in a moment.",
                }
            ],
            "structuredContent": {"control_port": control_port},
        }

    try:
        game_jar = find_game_jar(arguments)
        classes_dir = bot_client_classes(game_jar)
    except GameUnreachable as error:
        return failure(str(error))

    os.makedirs(BOT_CLIENT_CACHE, exist_ok=True)
    log_path = os.path.join(BOT_CLIENT_CACHE, "bot-client.log")
    with open(log_path, "ab") as log:
        process = subprocess.Popen(
            ["java", "-cp", f"{classes_dir}:{game_jar}", "mimi.BotClient", game_host, str(game_port)],
            stdout=log,
            stderr=subprocess.STDOUT,
            stdin=subprocess.DEVNULL,
            start_new_session=True,
        )
    record_launch(control_host, control_port, process.pid)

    deadline = time.time() + JOIN_TIMEOUT
    status = None
    while time.time() < deadline:
        status = control_port_status(control_host, control_port)
        if status is not None and status.startswith("OK x="):
            return {
                "content": [
                    {
                        "type": "text",
                        "text": f"Joined {game_host}:{game_port} as a real player: {status}",
                    }
                ],
                "structuredContent": {"control_port": control_port},
            }
        time.sleep(0.5)

    if status is not None:
        return {
            "content": [
                {
                    "type": "text",
                    "text": f"Still connecting to {game_host}:{game_port} ({status}); "
                    f"check again with player_status in a moment.",
                }
            ],
            "structuredContent": {"control_port": control_port},
        }
    return failure(
        f"the bot client did not come up in time; see {log_path} for what it logged"
    )


PLAYER_HOST_PORT_PROPERTIES = {
    "player_host": {"type": "string", "description": "Override MINDUSTRY_PLAYER_HOST for this call"},
    "player_port": {"type": "integer", "description": "Override MINDUSTRY_PLAYER_PORT for this call"},
}


def player_connect(arguments):
    host = str(arguments.get("player_host") or PLAYER_HOST)
    port = int(arguments.get("player_port") or PLAYER_PORT)
    try:
        return socket.create_connection((host, port), timeout=CONNECT_TIMEOUT)
    except OSError as error:
        raise GameUnreachable(
            f"could not connect to the bot-client's control port at {host}:{port} "
            f"({error}); is it running and already joined the game?"
        ) from error


def player_command(sock, text):
    sock.sendall((text + "\n").encode("utf-8"))
    sock.settimeout(READ_TIMEOUT)
    try:
        with sock.makefile("r", encoding="utf-8", errors="replace") as lines:
            line = lines.readline()
    except OSError as error:
        raise GameUnreachable(f"the bot-client did not answer in time ({error})") from error
    if not line:
        raise GameUnreachable("the bot-client closed the connection without answering")
    return line.strip()


def move(arguments):
    try:
        x, y = float(arguments["x"]), float(arguments["y"])
    except (KeyError, TypeError, ValueError):
        return failure("move needs numeric `x` and `y` (world position, not a tile)")

    sock = player_connect(arguments)
    try:
        reply = player_command(sock, f"MOVE {x} {y}")
    finally:
        sock.close()
    if reply.startswith("ERR"):
        return failure(f"move: {reply}")
    return {"content": [{"type": "text", "text": f"Moving toward ({x}, {y}): {reply}"}]}


def build_live(arguments):
    block = str(arguments.get("block", "")).strip()
    if not block:
        return failure("build_live needs a `block`")
    try:
        x, y = int(arguments["x"]), int(arguments["y"])
    except (KeyError, TypeError, ValueError):
        return failure("build_live needs integer tile `x` and `y`")

    sock = player_connect(arguments)
    try:
        reply = player_command(sock, f"BUILD {block} {x} {y}")
    finally:
        sock.close()
    if reply.startswith("ERR"):
        return failure(f"build_live: {reply}")
    return {"content": [{"type": "text", "text": f"Queued {block} at tile ({x}, {y}): {reply}"}]}


def player_status(arguments):
    control_host = str(arguments.get("player_host") or PLAYER_HOST)
    control_port = int(arguments.get("player_port") or PLAYER_PORT)
    try:
        sock = player_connect(arguments)
    except GameUnreachable:
        if not was_connected_before(control_host, control_port):
            return {
                "content": [{"type": "text", "text": "Not joined yet (nothing to connect to)."}],
                "structuredContent": {"connected": False, "was_connected_before": False},
            }
        if already_launched(control_host, control_port):
            # The process is alive, it just has not opened its control port yet
            # (a brief window right after join_game launches it) -- not a loss.
            return {
                "content": [
                    {
                        "type": "text",
                        "text": "Still starting up; check again with player_status in a moment.",
                    }
                ],
                "structuredContent": {"connected": False, "was_connected_before": True},
            }
        return {
            "content": [
                {
                    "type": "text",
                    "text": "Lost the connection (the bot-client is not running anymore, "
                    "most likely kicked or the server closed) -- waiting; only "
                    "join_game again if asked to.",
                }
            ],
            "structuredContent": {"connected": False, "was_connected_before": True},
        }
    try:
        reply = player_command(sock, "STATUS")
    except GameUnreachable as error:
        return failure(str(error))
    finally:
        sock.close()
    return {"content": [{"type": "text", "text": reply}]}


HOST_PORT_PROPERTIES = {
    "host": {"type": "string", "description": "Override MINDUSTRY_HOST for this call, e.g. when told a new game's address"},
    "port": {"type": "integer", "description": "Override MINDUSTRY_PORT for this call, e.g. when told a new game's port"},
}

TOOLS = {
    "state": {
        "run": get_state,
        "description": "A summary of the Mindustry game: wave, core health, power, "
        "resources held, building and unit counts, with the mod's full state as data.",
        "inputSchema": {"type": "object", "properties": dict(HOST_PORT_PROPERTIES)},
    },
    "chat": {
        "run": send_chat,
        "description": "Says a text in the game's chat.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "text": {"type": "string", "description": "What to say"},
                **HOST_PORT_PROPERTIES,
            },
            "required": ["text"],
        },
    },
    "build_candidates": {
        "run": build_candidates,
        "description": "Where a block could be built near the core, closest first. "
        "Use the (x, y) it gives with the `build` tool.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "block": {"type": "string", "description": "Name of the block, e.g. copper-wall"},
                **HOST_PORT_PROPERTIES,
            },
            "required": ["block"],
        },
    },
    "build": {
        "run": build,
        "description": "Builds a block at (x, y) from build_candidates. Costs the "
        "block's resources at once; it takes a moment to finish.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "block": {"type": "string"},
                "x": {"type": "integer"},
                "y": {"type": "integer"},
                "rotation": {"type": "integer", "description": "0 to 3, default 0"},
                **HOST_PORT_PROPERTIES,
            },
            "required": ["block", "x", "y"],
        },
    },
    "join_game": {
        "run": join_game,
        "description": "Starts (or notices it is already running) a real networked "
        "player and has it join the game, so MiMi is actually in it, not just "
        "reading its state through the gateway mod. Builds and launches the "
        "bot-client itself the first time; later calls are fast. Use move/"
        "build_live/player_status afterward to play.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "game_host": {"type": "string", "description": "Override MINDUSTRY_GAME_HOST (the game's own multiplayer address, not the gateway's)"},
                "game_port": {"type": "integer", "description": "Override MINDUSTRY_GAME_PORT (the game's own multiplayer port, not the gateway's)"},
                "game_jar": {"type": "string", "description": "Path to the installed game's jar, if it could not be found automatically"},
                **PLAYER_HOST_PORT_PROPERTIES,
            },
        },
    },
    "move": {
        "run": move,
        "description": "Walks MiMi's own in-game character toward a world position "
        "(not a tile). Needs the bot-client already running and joined as a real "
        "player -- separate from the mimi-gateway mod the other tools use.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "x": {"type": "number", "description": "World x, from player_status"},
                "y": {"type": "number", "description": "World y, from player_status"},
                **PLAYER_HOST_PORT_PROPERTIES,
            },
            "required": ["x", "y"],
        },
    },
    "build_live": {
        "run": build_live,
        "description": "Has MiMi's own in-game character queue a real build plan "
        "at a tile, the same way a human player clicking to build would. Needs "
        "the bot-client already running and joined as a real player, standing "
        "close enough to the tile -- use move first if it is not.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "block": {"type": "string", "description": "Name of the block, e.g. copper-wall"},
                "x": {"type": "integer", "description": "Tile x, not world x"},
                "y": {"type": "integer", "description": "Tile y, not world y"},
                **PLAYER_HOST_PORT_PROPERTIES,
            },
            "required": ["block", "x", "y"],
        },
    },
    "player_status": {
        "run": player_status,
        "description": "MiMi's own in-game character's position and building "
        "state, from the bot-client directly (not the gateway mod).",
        "inputSchema": {"type": "object", "properties": dict(PLAYER_HOST_PORT_PROPERTIES)},
    },
}


def discover(_params):
    return {"supportedVersions": PROTOCOL_VERSIONS, "capabilities": {"tools": {}}}


def list_tools(_params):
    described = [
        {"name": name, "description": tool["description"], "inputSchema": tool["inputSchema"]}
        for name, tool in TOOLS.items()
    ]
    return {"tools": described}


def call_tool(params):
    tool = TOOLS.get(params.get("name"))
    if tool is None:
        raise Refused(-32602, f"there is no tool named {params.get('name')!r}")
    try:
        return tool["run"](params.get("arguments") or {})
    except GameUnreachable as error:
        return failure(str(error))


class Refused(Exception):
    """A request this module cannot answer, with the JSON-RPC error code."""

    def __init__(self, code, message):
        super().__init__(message)
        self.code = code


METHODS = {
    "server/discover": discover,
    "tools/list": list_tools,
    "tools/call": call_tool,
}


def answer(message):
    method = METHODS.get(message.get("method"))
    try:
        if method is None:
            raise Refused(-32601, f"unknown method {message.get('method')}")
        result = {"resultType": "complete", **method(message.get("params") or {})}
        return {"jsonrpc": "2.0", "id": message["id"], "result": result}
    except Refused as refused:
        error = {"code": refused.code, "message": str(refused)}
        return {"jsonrpc": "2.0", "id": message["id"], "error": error}


def main():
    out = sys.stdout
    # The loop ends when MiMi closes the input: that is how a module is told to leave.
    for line in sys.stdin:
        try:
            message = json.loads(line)
        except ValueError:
            continue
        # A message without an id is a notification, and gets no answer.
        if not isinstance(message, dict) or "id" not in message:
            continue
        reply = answer(message)
        out.write(json.dumps(reply) + "\n")
        out.flush()


if __name__ == "__main__":
    main()
