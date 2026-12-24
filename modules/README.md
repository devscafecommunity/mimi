# modules/

Each folder here with a `module.toml` is a MiMi module: an addon that gives MiMi tools.

```console
$ mimi modules list
$ mimi modules tools example
$ mimi modules call example echo '{"text": "olá"}'
```

`example/` is the one to copy to write your own. [docs/MODULES.md](../docs/MODULES.md)
explains the manifest, what the program has to do, and how to use an MCP server as a
module.
