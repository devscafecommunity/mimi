#!/usr/bin/env python3
"""An example MiMi module, with nothing but the standard library.

MiMi starts this program and writes one JSON-RPC message per line to its standard input.
The program answers each request with one line on its standard output. That is the Model
Context Protocol over stdio, so any MCP client can use this program as well.

To make a module of your own: copy this folder, change `TOOLS`, and keep standard output
for the answers only (write logs to standard error).
"""

import json
import sys

PROTOCOL_VERSIONS = ["2026-07-28"]


def echo(arguments):
    return str(arguments["text"])


def add(arguments):
    return str(arguments["a"] + arguments["b"])


# What this module can do: for each tool, what the model is told and the function to run.
TOOLS = {
    "echo": {
        "run": echo,
        "description": "Says the text back.",
        "inputSchema": {
            "type": "object",
            "properties": {"text": {"type": "string", "description": "What to say back"}},
            "required": ["text"],
        },
    },
    "add": {
        "run": add,
        "description": "Adds two numbers.",
        "inputSchema": {
            "type": "object",
            "properties": {"a": {"type": "number"}, "b": {"type": "number"}},
            "required": ["a", "b"],
        },
    },
}


class Refused(Exception):
    """A request this module cannot answer, with the JSON-RPC error code."""

    def __init__(self, code, message):
        super().__init__(message)
        self.code = code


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
        text, failed = tool["run"](params.get("arguments") or {}), False
    except KeyError as missing:
        # The tool ran and failed: the model is told why, so it can try again.
        text, failed = f"{params['name']} needs the argument {missing}", True
    except (TypeError, ValueError) as error:
        text, failed = f"{params['name']} could not use its arguments: {error}", True
    return {"content": [{"type": "text", "text": text}], "isError": failed}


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
    # The loop ends when MiMi closes the input: that is how a module is told to leave.
    for line in sys.stdin:
        try:
            message = json.loads(line)
        except ValueError:
            continue
        # A message without an id is a notification, and gets no answer.
        if not isinstance(message, dict) or "id" not in message:
            continue
        print(json.dumps(answer(message)), flush=True)


if __name__ == "__main__":
    main()
