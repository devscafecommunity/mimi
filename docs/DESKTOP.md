# The desktop app

`mimi-desktop` is the `mimi repl` conversation in a window: the same models, the same
configuration and environment variables, the same memories.

```bash
cargo run -p mimi-desktop
cargo run -p mimi-desktop -- "What is a mutex?"   # opens with that question asked
```

It needs what the command line needs: a local Ollama server with the default model pulled
([OLLAMA-LOCAL.md](./OLLAMA-LOCAL.md)), or the keys and endpoint of another backend. A `.env`
file in the directory it starts from is read.

## What it does

- **A conversation.** Type a message and press Enter. The answer is written while the model
  generates it, as Markdown: emphasis, lists, and code in a fixed-width font with its language
  and a "Copy code" button. "Copy" under an answer copies its text.
- **It remembers the conversation** the way a session does: every question is sent with the
  exchanges before it, the conversation may take half of the model's context, and past that
  the oldest exchanges are forgotten with a note that says so
  ([M1.4.3-REPL-IMPLEMENTATION.md](./M1.4.3-REPL-IMPLEMENTATION.md)). The line under the
  composer says how many exchanges the model is still sent. "New conversation" starts over.
- **It uses the memories.** With Neo4j running, each message is given the memories close to it
  ([MEMORY.md](./MEMORY.md)). The bar at the top says how many there are, or why there are none.
  Memories are added with `mimi memory add` or `.remember` in a session; the window does not
  add any yet.
- **It can use module tools mid-conversation.** No separate panel to connect anything: say what
  you did ("entrei no jogo na porta 6859, diz oi") and the model decides, from the message,
  whether one of the installed modules' tools ([MODULES.md](./MODULES.md)) is worth using right
  now, runs it, and the answer talks about what happened in its own words. What it can do is
  also told to it as standing context every turn (not only when a tool runs), so a question
  about its own abilities ("you can play mindustry?") is answered correctly instead of as a
  plain text model that knows nothing of its tools. The bar at the top says how many modules
  were found. A module is discovered once, when first needed: installing one needs a restart
  of the window.
- **It can play Mindustry together, on its own.** No button for this either: saying "play with
  me" (optionally naming the host/port of a game already running) is itself a tool choice, like
  using any module's tool mid-conversation — the model picks the synthetic
  `mindustry.play_together` action, the window starts a loop between messages (every ~4s it
  reads the game's state for context, lets the model decide on one of the `mindustry` tools
  toward a fixed goal: keep the core alive, grow the base), and each turn is shown as its own
  line. Saying "stop playing" is the matching `mindustry.stop_playing` action. A small "● Playing"
  label in the header is the only visual cue while it runs — not a control, just a status. A
  turn that fails (the game unreachable, say) is shown and the next is still tried; only one
  turn runs at a time, so a slow one is never piled onto by the next tick. Asking to play again
  while it is already running only updates the host/port used for future ticks.
- **The answer can be stopped** with the Stop button or Esc. What was written stays on screen
  and is left out of the conversation, so the model is not sent half an answer later.
- **The bar at the top shows the model that answers** and whether its server can be asked. When
  it cannot, the reason is shown with a "Try again" button. A failed answer is shown with its
  reason, where the answer would have been.

| Key | Effect |
|-----|--------|
| Enter | Send the message |
| Shift+Enter | Start a new line in the message |
| Esc | Stop the answer being written |

A link in an answer is not opened: clicking it copies its address. The addresses come from a
model, which can make them up.

## How it is built

The crate is `crates/mimi-desktop`, on [iced](https://iced.rs) 0.14.

| File | What is in it |
|------|---------------|
| `brain.rs` | `Brain`, the trait the window talks to (`status`, and `answer` as a stream of `Piece`, `Done` or `Failed`), and `Mimi`, which implements it with the adapters and memories of `mimi-cli` |
| `tools.rs` | `ModuleTools`: discovers the installed modules once, and lets the model decide whether to use one of their tools before a turn is answered |
| (shared with `mimi play`) | `mimi_cli::ai::play_turn` runs one turn of a module (`crates/mimi-cli/src/ai/play.rs`); the desktop's button loop and `Brain::play_turn` call it directly |
| `app.rs` | The state of the window and what each message does to it |
| `view.rs` | What the window looks like |
| `style.rs` | Palette and widget styles |

The window knows the model only through `Brain`, so its tests drive it with a scripted one.

## Tests

```bash
cargo test -p mimi-desktop
```

- `app.rs`: what the window does (asking, stopping, failures, forgetting, a new conversation)
  and what is on screen, through iced's simulator.
- `tests/brain_with_stand_in.rs`: the real `Mimi` against the local stand-in for the model
  server, from a turn to its events.
- `tests/brain_with_modules.rs`: the real `Mimi` deciding whether to use a module's tool,
  against the shipped `example` module and the local stand-in.
  Also plays a turn against the real `mindustry` module and a mock of the mod's socket.
- `tests/brain_live.rs` (ignored): the real `Mimi` against the local model.

The simulator draws with the software renderer (`ICED_TEST_BACKEND=tiny-skia`, set in
`.cargo/config.toml`), so the tests need neither a GPU nor a display.

To look at the window without opening it, this writes three pictures of it:

```bash
MIMI_DESKTOP_SHOTS=/tmp/shots cargo test -p mimi-desktop -- --ignored draws
```
