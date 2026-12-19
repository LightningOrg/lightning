# lightning-discord-cli

Development tools for [Lightning](https://github.com/LightningOrg/lightning) bots.

## Install

From crates.io:

```bash
cargo install lightning-discord-cli
```

From the repository:

```bash
cargo install --path crates/lightning-cli
```

Both install a `lightning` binary.

## `lightning dev`

Inside a bot project:

```bash
lightning dev
```

`lightning dev` polls the project, runs `cargo build`, starts the binary and
restarts it whenever a watched file changes. Build errors are shown and the
watcher keeps running, so you can fix the error and the bot starts on the next
save. If the bot exits on its own, the watcher waits for the next change instead
of restarting in a loop.

```text
lightning dev
  project   C:\dev\my-bot
  watching  C:\dev\my-bot

[build] cargo build
[build] ok
[run] C:\dev\my-bot\target\debug\my-bot.exe (pid 1234)
[change] C:\dev\my-bot\src\main.rs
[stop] bot
[build] cargo build
[build] ok
[run] C:\dev\my-bot\target\debug\my-bot.exe (pid 5678)
```

### Options

| Option | Description |
|---|---|
| `-p, --package <NAME>` | Cargo package to build (useful in workspaces) |
| `--bin <NAME>` | Binary to build; required when the package has several |
| `--release` | Build with `--release` |
| `-F, --features <LIST>` | Features to activate, comma separated |
| `--no-default-features` | Do not activate the `default` feature |
| `--manifest-path <PATH>` | Path to `Cargo.toml`; defaults to the nearest one |
| `-w, --watch <PATH>` | Watch only this path, relative to the project root (repeatable) |
| `--poll <MS>` | Poll interval in milliseconds (default `500`) |
| `--debounce <MS>` | Quiet period after a change (default `300`) |
| `-- <ARGS>` | Passed through to the bot |

### What "hot reload" means

The tool rebuilds and **restarts the process**; it does not hot-patch a running
one:

- In-memory state is lost on every restart.
- The Discord gateway session reconnects.
- Global slash command changes can take up to an hour to show up in Discord's
  cache. During development, register commands in a guild with `.guild(id)` so
  changes appear immediately.

The watcher polls instead of using native filesystem events. That keeps it
portable and works on network drives and WSL. It ignores `target/`, VCS and
editor directories, `Cargo.lock`, `.log` files and editor swap files. If your
bot writes files inside the project, narrow the watch paths:

```bash
lightning dev --watch src --watch Cargo.toml
```
