# Modules: addons that give MiMi tools

A module lets MiMi see and act on something outside itself: a game, a calendar, a device.
It is a folder with a `module.toml` and a program. MiMi starts the program and speaks the
[Model Context Protocol](https://modelcontextprotocol.io) (MCP) with it over its standard
input and output.

Two things follow from that choice:

- **A module is written in any language.** It needs no Rust and MiMi is not rebuilt. A
  module that crashes does not take MiMi down.
- **An MCP server is a module as it is.** A `module.toml` that names its command is
  enough (see [Using an MCP server](#using-an-mcp-server-as-a-module)).

MiMi finds modules, shows their tools, runs a tool you name, or lets the model choose
one itself and the arguments for it.

## Commands

```console
$ mimi modules list
example  A small example: says a text back and adds two numbers

$ mimi modules tools example
echo(text)  Says the text back.
add(a, b)  Adds two numbers.

$ mimi modules call example add '{"a": 2, "b": 40}'
42
```

- `mimi modules list` reads the manifests and starts nothing. A folder whose manifest is
  wrong is listed as `Not a module:` with the reason.
- `mimi modules tools <module>` starts the module and lists its tools with their
  arguments; optional arguments are in brackets.
- `mimi modules call <module> <tool> [arguments]` runs one tool. The arguments are one
  JSON object; without them the tool gets `{}`.
- `mimi modules ask <module> "<task>"` starts the module, shows the model its tools
  (name, description, arguments) and asks it to choose one and the arguments for it,
  with structured output. MiMi then runs that tool. The model's own answer is shown
  first, with its reason when it gives one, then the tool's own answer:

  ```console
  $ mimi modules ask example "What is 7 plus 35?"
  add
  42
  ```

  A choice that is not one of the module's tools, or an answer that is not the document
  asked for, fails the command instead of guessing. `--output json` shows the tool, the
  arguments, the reason and the tool's outcome together.
- `--output json` after `modules` prints a document instead: `mimi modules --output json
  tools example` has each tool's full JSON Schema.

Each command starts the program, uses it and closes it.

| Exit code | When |
|-----------|------|
| 0 | The command worked |
| 1 | The tool ran and reported a failure (its text is printed), or the module could not be started, stopped, took too long or refused the request |
| 2 | The arguments are not a JSON object |
| 3 | The module's `module.toml` is wrong |
| 4, 5, 6 | `ask` only: the model's own backend failed — network, auth, or model not found, same as `mimi query` |
| 6 | There is no module of that name |

## Where modules live

MiMi looks in these folders, and the first one wins when two modules have the same name:

1. `modules/` under the directory MiMi is run from
2. `~/.mimi/modules/`

`MIMI_MODULES_DIR` replaces both with the folders it names (several are separated as in
`PATH`).

The name of a module is the name of its folder: lowercase letters, digits, `-` and `_`.

## The manifest

```toml
# modules/example/module.toml
description = "A small example: says a text back and adds two numbers"
command = ["python3", "server.py"]
```

| Key | Required | Meaning |
|-----|----------|---------|
| `description` | yes | One line that says what the module is for |
| `command` | yes | The program and its arguments. It runs in the module's folder |
| `[env]` | no | Variables the program is given |
| `era` | no | `"modern"` or `"legacy"`, to skip the question MiMi asks to find the protocol version (below). Default: ask |
| `startup_timeout_secs` | no | How long the program may take to answer the first request. Default 20 |
| `call_timeout_secs` | no | How long one request may take. Default 60 |

A key MiMi does not know is an error, so a typo is not silently ignored.

**The program does not get MiMi's environment.** It inherits `PATH`, `HOME`, `USER`,
`LANG`, `LC_ALL` and the temporary-directory variables (on Windows also `SystemRoot`,
`USERPROFILE`, `APPDATA` and `LOCALAPPDATA`), plus what `[env]` names. API keys and
passwords set for MiMi stay with MiMi. A module that needs a key gets it through `[env]`.

A module is a program that runs with your user's permissions. Install only modules you
trust, as you would any program.

## Writing a module

Copy `modules/example/`. Its `server.py` is about a hundred lines of Python with no
dependencies: change the `TOOLS` table and the functions it names.

What the program has to do:

1. Read one JSON-RPC 2.0 message per line from standard input.
2. Answer each request (a message with an `id`) with one line on standard output.
   Messages without an `id` are notifications and get no answer.
3. Write nothing else to standard output. Logs go to standard error; when the program
   stops, MiMi shows its last 15 lines of standard error.
4. Exit when standard input closes.

The requests MiMi sends:

| Method | The answer's `result` |
|--------|-----------------------|
| `server/discover` | `{"supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}}` |
| `tools/list` | `{"tools": [{"name", "description", "inputSchema"}]}`; `nextCursor` when there are more pages |
| `tools/call` with `{"name", "arguments"}` | `{"content": [{"type": "text", "text": "..."}], "isError": false}` |

A tool that ran and failed answers with `"isError": true` and says why in its text: that
text is what a model reads to try again. A request the module cannot answer at all (an
unknown tool or method) gets a JSON-RPC `error` instead.

MiMi shows the text of an answer. Content that is not text (an image, a resource) is
shown as its kind in brackets, like `[image]`.

`crates/mimi-modules/src/bin/example.rs` is the same module in Rust.

## Using an MCP server as a module

Make a folder with a manifest that names the server's command:

```toml
# ~/.mimi/modules/time/module.toml
description = "The time in any timezone"
command = ["uvx", "mcp-server-time"]
startup_timeout_secs = 90
```

```console
$ mimi modules call time get_current_time '{"timezone": "Europe/Lisbon"}'
{"timezone":"Europe/Lisbon","datetime":"2026-12-24T13:29:32+00:00","day_of_week":"Thursday","is_dst":false}
```

The first start can be slow while the package manager downloads the server, hence the
longer `startup_timeout_secs`.

## Protocol versions

MCP changed how a conversation starts. Up to version 2025-11-25 the client opens with an
`initialize` handshake. From 2026-07-28 there is no handshake and every request carries
its version.

MiMi speaks both. It first asks `server/discover`: a server that answers with its
versions is spoken to the new way, and a server that refuses the question, or stays
silent for `startup_timeout_secs`, gets the handshake. `era` in the manifest skips the
question; set `era = "legacy"` for an old server that stays silent, so that starting it
does not wait for the timeout.

Versions MiMi speaks: 2026-07-28, 2025-11-25, 2025-06-18, 2025-03-26 and 2024-11-05.

## Limits

- Only tools are used. Resources, prompts and subscriptions are not.
- A tool that asks for more input in the middle of a call (elicitation, sampling) is
  refused: MiMi has nothing to answer it with yet.
- Only the stdio transport: a server reached over HTTP cannot be a module.
- A module is started for each command, so it keeps no state between commands.
- The Docker image has `mimi` only: no `modules/` folder and no Python.

## Letting the model decide, turn after turn

`mimi play <module>` has the model choose and run one tool every turn, instead of a
person naming it each time:

```console
$ mimi play mindustry --task "Keep the core alive and growing" --turns 20
Turn 1: build_candidates
3 places to build mechanical-drill, closest to the core first: (18, 15), (12, 15), (16, 11)
Turn 2: build
Asked to build mechanical-drill at (18, 15); it takes a moment.
...
```

- A module's `state` tool (when it has one) is read before each turn and given to the
  model as context, and is not itself offered as a choice: asking the model whether to
  look at the situation would be circular when the situation is already in hand.
- `--turns N` (default 10) stops after N turns; `--turns 0` plays until stopped
  (Ctrl+C). `--interval-secs` (default 2) is the pause between turns.
- A turn that fails — the model answering something odd, the tool refusing — is
  printed and the next turn is still tried; the command only fails outright before the
  first turn, for a module that is not there or cannot be started.

The desktop app (`crates/mimi-desktop`, [DESKTOP.md](./DESKTOP.md)) does the same thing
inside the conversation itself: no separate panel to connect a module. Say what you
did ("entrei no jogo na porta 6859, diz oi") and the model decides whether a tool is
worth using and with what arguments; `mindustry`'s tools take an optional `host`/`port`
for exactly this, overriding the manifest's default for that one call.

## Modules shipped with MiMi

- `modules/example`: says a text back, adds two numbers. The one to copy to write a
  module of your own.
- `modules/mindustry`: reads a running [Mindustry](https://mindustrygame.github.io/)
  game's state, talks in its chat, and builds, through the
  [`mimi-gateway`](https://github.com/LyeZinho/mindustry-ia-inteface-mod) mod — the
  game side has to be running separately, with that mod loaded. Its own
  `modules/mindustry/README.md` has the setup. Every tool takes an optional `host`/
  `port`, for a game started on another address than `MINDUSTRY_HOST`/`MINDUSTRY_PORT`.

## Tested with

- The example module in Python and in Rust, the Rust one also started as a legacy server.
- Two servers MiMi does not own: `@modelcontextprotocol/server-everything` (Node) and
  `mcp-server-time` (Python), on Linux. Listing tools and calling them worked, and so did
  a tool reporting a failure.
- Not tried: Windows and macOS.
