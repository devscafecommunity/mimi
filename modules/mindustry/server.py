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
import sys
import time

HOST = os.environ.get("MINDUSTRY_HOST", "127.0.0.1")
PORT = int(os.environ.get("MINDUSTRY_PORT", "9000"))
CONNECT_TIMEOUT = float(os.environ.get("MINDUSTRY_CONNECT_TIMEOUT", "5"))
READ_TIMEOUT = float(os.environ.get("MINDUSTRY_READ_TIMEOUT", "5"))
# Game ticks per second (Mindustry runs at 60), used to turn waveTime into seconds.
TICKS_PER_SECOND = 60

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
    return "\n".join(lines)


def get_state(arguments):
    sock = connect(arguments)
    try:
        state = read_state(sock)
    finally:
        sock.close()
    summary = summarize(state)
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
