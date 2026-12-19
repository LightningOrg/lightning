# Lightning

[![CI](https://github.com/LightningOrg/lightning/actions/workflows/ci.yml/badge.svg)](https://github.com/LightningOrg/lightning/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![Rust 1.85+](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](https://www.rust-lang.org)

**Discord bots at lightning speed.**

Lightning is a Rust framework for building Discord bots with one central idea:
if you can write an `async` function, you can write a command.

```rust
/// Replies with pong
#[command]
async fn ping(ctx: Context) -> Reply {
    Reply::text(format!("pong, {}!", ctx.user.name))
}
```

That's it. That command already answers both `/ping` and `!ping`, gets registered
with Discord, and can be tested without a network connection.

> **Status:** 1.0.0. The API follows semantic versioning.
> Engine: [twilight](https://twilight.rs) `0.18`.

---

## Why another framework?

| | Lightning | Serenity | Raw Twilight |
|---|---|---|---|
| Slash commands | ✅ `#[command]` macro | ✅ macro | ❌ manual |
| Prefix commands | ✅ **the same command** | ⚠️ separate system | ❌ manual |
| Automatic registration | ✅ `inventory` | ❌ manual list | ❌ manual list |
| Typed arguments | ✅ `Args<T>` + derive | ⚠️ manual parsing | ❌ manual |
| axum-style extractors | ✅ `Context`, `State<T>`, `Guild`… | ❌ | ❌ |
| tower-style middleware | ✅ `next.run(ctx)` | ⚠️ hooks | ❌ |
| Testing without Discord | ✅ `Responder` is a trait | ⚠️ hand-rolled mocks | ❌ |
| Sharding | ✅ automatic | ✅ | ⚠️ manual |
| Hot reload | ✅ `lightning dev` | ❌ | ❌ |
| Voice | ✅ join, play, moderate | ✅ via songbird | ⚠️ via songbird |

Lightning's personality comes from three decisions:

1. **One command, two surfaces.** One function, one argument struct, but it
   answers to both `/echo` and `!echo`.
2. **Everything is discovered.** You write the function and the framework finds
   it.
3. **Everything is testable.** Sending messages is a trait: in production it
   speaks HTTP with Discord; in tests it points at a `Vec`.

---

## Installation

Lightning is published on crates.io as **`lightning-discord`**. It exposes the
`lightning` crate name, so the code examples below do not change:

```toml
# Cargo.toml
[dependencies]
lightning-discord = "1.0"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

Contributors working inside this repository can still use the path dependency
`lightning = { path = "crates/lightning" }`.

Rust **1.85+** (edition 2024). Voice playback builds libopus from source, so you
also need **CMake** and a C compiler (`winget install Kitware.CMake` on Windows,
`apt install cmake build-essential` on Debian/Ubuntu).

---

## 30 seconds

```rust
use lightning::prelude::*;

/// Replies with pong
#[command]
async fn ping(ctx: Context) -> Reply {
    Reply::text(format!("pong, {}!", ctx.user.name))
}

#[lightning::main]
async fn main() {
    Lightning::new()
        .token_from_env()   // reads DISCORD_TOKEN
        .prefix("!")        // also enables prefix commands
        .run()
        .await
        .expect("the bot crashed");
}
```

```powershell
$env:DISCORD_TOKEN = "your-token"
cargo run -p examples-basics
```

On startup you'll see the banner:

```
  Lightning v1.0.0
  ─────────────────────────────────────
  Bot         Lightning#1234
  Servers     3
  Commands    6
  Shards      1
```

---

## The mental model

### One command, two surfaces

```rust
#[command]
async fn ping(ctx: Context) -> Reply { /* /ping and !ping */ }
```

The `kind` attribute changes this when you need to:

```rust
#[command(kind = "slash")]   // only /ping
#[command(kind = "prefix")]  // only !ping
```

Aliases only affect the prefix surface:

```rust
#[command(aliases = ["say", "repeat"])]
async fn echo(/* … */) {}
```

### Arguments

Declare a normal struct and derive `CommandArgs`. The **field doc comments
become the Discord option descriptions**:

```rust
#[derive(CommandArgs)]
struct Echo {
    /// What the bot should repeat
    text: String,
    /// How many times to repeat it
    times: Option<u8>,
}

#[command]
async fn echo(args: Args<Echo>) -> Reply {
    let times = args.times.unwrap_or(1);
    Reply::text(args.text.repeat(times as usize))
}
```

- `/echo text: hello times: 2` → typed Discord options.
- `!echo hello 2` → positional parser with quotes (`!echo "hello world" 2`).
- `Option<T>` fields are optional on both surfaces.
- Mark a field `#[arg(rest)]` to capture the rest of the line into a `String`.

Supported types: `String`, integers, `f32`/`f64`, `bool`, `char`, `Id<T>`,
`Option<T>`, `Vec<T>` and `serde_json::Value`.

### Subcommands and groups

Keep one root command and attach handlers with `#[subcommand]`:

```rust
/// Manage the bot configuration
#[command]
async fn config() {
    // Prefix fallback for `!config`; slash users always pick a subcommand.
}

/// Show the current configuration
#[subcommand(command = "config")]
async fn show() -> Reply {
    Reply::text("everything is fine")
}

#[derive(CommandArgs)]
struct ChannelSetting {
    /// Channel to use
    channel: String,
}

/// Change the output channel
#[subcommand(command = "config", group = "set", group_description = "Change settings")]
async fn channel(args: Args<ChannelSetting>) -> Reply {
    Reply::text(format!("channel set to {}", args.channel))
}
```

- `/config show` and `/config set channel channel:#logs` are registered as
  nested Discord options.
- Prefix commands use the same path: `!config show` and
  `!config set channel #logs`.
- The root handler is only a prefix fallback (`!config`). Slash users always
  select a subcommand, as Discord requires.
- A root cannot mix scalar options with subcommands; if it does, Lightning logs
  a warning at startup and publishes only the subcommands.
- `ctx.command` is the root (`config`); `ctx.group` and `ctx.subcommand` carry
  the rest, and `ctx.command_path()` formats the full path.
- Subcommands accept the same extractors and middleware as normal commands.
- `Autocomplete` supports nested options with
  `#[autocomplete(command = "config", group = "set", subcommand = "channel", option = "channel")]`.

### Autocomplete

Declare an `#[autocomplete]` handler for a command option and Discord will call
it on every keystroke. The handler gets a `Focused` (the option being typed) and
returns typed choices:

```rust
#[derive(CommandArgs)]
struct FruitQuery {
    /// Fruit to look up
    fruit: String,
}

const FRUITS: &[&str] = &["apple", "apricot", "banana", "blueberry"];

#[command]
async fn fruit(args: Args<FruitQuery>) -> Reply {
    Reply::text(format!("You picked **{}**.", args.fruit))
}

#[autocomplete(command = "fruit", option = "fruit")]
async fn fruit_autocomplete(focused: Focused) -> Vec<AutocompleteChoice> {
    let query = focused.value.to_ascii_lowercase();

    FRUITS
        .iter()
        .filter(|fruit| fruit.contains(&query))
        .map(|fruit| AutocompleteChoice::text(*fruit, *fruit))
        .collect()
}
```

- The command option is registered with `autocomplete: true` automatically.
- Handlers accept the same extractors as commands (`Context`, `State<T>`,
  `Guild`…), but skip middleware and only run on slash commands.
- Return `Vec<AutocompleteChoice>` for text/integer/number choices,
  `Vec<String>`/`Vec<&str>` for simple text lists, or `()` for no suggestions.
- `AutocompleteChoice::integer` and `::number` attach typed values.
- Discord caps responses at 25 choices; Lightning truncates longer lists.
- Keep handlers fast (ideally in-memory): Discord only waits a few seconds.

> **Tip:** `Focused::parse::<T>()` converts the typed text, which Discord always
> sends as a `String` (even for integer and number options).

### Extractors

The function signature is the documentation: ask for what you need and
Lightning injects it.

| Extractor | What you get |
|---|---|
| `Context` | user, guild, channel, interaction… |
| `Args<T>` | typed arguments |
| `State<T>` | a state injected with `.state(…)` |
| `Guild` | guild id (fails in DMs) |
| `Member` | the member who invoked the command |
| `Author` | author as a `User` |
| `ChannelId` | current channel |
| `Message` | source message (prefix) |
| `Interaction` | the raw interaction |
| `Values` | raw values from a select menu |
| `SelectValue` | first value of a select menu |
| `Selected<T>` | typed values (`Selected<Id<UserMarker>>`) |
| `Focused` | the option being typed (autocomplete) |

### Middleware

Layers that wrap execution, following the same idea as tower.

```rust
use std::time::Duration;

let bot = Lightning::new()
    .middleware(Cooldown::per_user(Duration::from_secs(3)));
```

You can write your own with a closure…

```rust
let logging = |ctx: Context, next: Next| async move {
    println!("-> {}", ctx.command);
    next.run(ctx).await
};
```

…or with the trait, if you need state:

```rust
#[lightning::async_trait]
impl Middleware for AdminsOnly {
    async fn handle(&self, ctx: Context, next: Next) -> Result<Reply> {
        if !is_admin(&ctx) {
            return Err(Error::Forbidden);
        }
        next.run(ctx).await
    }
}
```

Per command too:

```rust
#[command(middleware = [Cooldown::per_user(Duration::from_secs(30))])]
async fn slow() -> Reply { /* … */ }
```

### State

```rust
struct Db(sqlx::PgPool);

let pool = /* your pool */;

Lightning::new().state(Db(pool));
// or, if you prefer sharing the Arc:
// Lightning::new().state_arc(std::sync::Arc::new(Db(pool)));
```

```rust
#[command]
async fn users(db: State<Db>) -> Reply {
    let total = sqlx::query_scalar("select count(*) from users")
        .fetch_one(&db.0)
        .await?;
    Reply::text(format!("{total} users"))
}
```

### Buttons and modals

```rust
#[command]
async fn confirm() -> Reply {
    Reply::text("Are you sure?").components(vec![
        ActionRow::new()
            .button(Button::success(r#"confirm:{"choice":"yes"}"#, "Yes"))
            .button(Button::danger(r#"confirm:{"choice":"no"}"#, "No")),
    ])
}

#[component("confirm")]  // handles any custom_id starting with `confirm`
async fn on_confirm(args: Args<Choice>) -> Reply {
    match args.choice.as_str() {
        "yes" => Reply::text("done!"),
        _ => Reply::text("cancelled"),
    }
}
```

The part after `:` is parsed as JSON and delivered as `Args<T>`, so a button's
state travels **typed**. Modals are answered with
`Reply::new().modal(Modal::new("id", "Title").text_input(...))`.

### Select menus

All five Discord kinds share one builder: classic string selects plus user, role,
mentionable and channel pickers.

```rust
#[command]
async fn poll() -> Reply {
    Reply::text("What is the best color?").components(vec![
        ActionRow::new().select(
            SelectMenu::text("poll", "Choose a color")
                .option("red", "Red")
                .option("green", "Green")
                .option("blue", "Blue"),
        ),
    ])
}

#[component("poll")]
async fn on_poll(values: Selected<String>) -> Reply {
    Reply::text(format!("you picked {}", values.join(", ")))
}
```

Values arrive as raw strings in `Values`, as a single `SelectValue`, or typed
with `Selected<T>`. Picker values are snowflakes, so
`Selected<Id<UserMarker>>`, `Selected<Id<RoleMarker>>` and
`Selected<Id<ChannelMarker>>` parse them for you:

```rust
#[command(guild_only)]
async fn pick_user() -> Reply {
    Reply::text("Who should get a cookie?").components(vec![
        ActionRow::new().select(SelectMenu::user("pick-user", "Choose a member")),
    ])
}

#[component("pick-user")]
async fn on_pick_user(values: Selected<Id<UserMarker>>) -> Reply {
    let Some(user) = values.first() else {
        return Reply::text("no one selected").ephemeral();
    };

    Reply::text(format!("<@{}> gets a cookie", user.get()))
}
```

Selects are **components**, not commands: same `#[component]` dispatcher, same
middleware, same `Reply`. Channel menus can be narrowed with
`.channel_types([ChannelType::GuildText])`, and every kind accepts
`.min_values(..)`, `.max_values(..)` and `.disabled(..)`.

### Events

```rust
use lightning::model::incoming::MemberAdd;

#[event(MemberAdd)]
async fn welcome(event: &MemberAdd) {
    println!("{} joined", event.user.name);
}
```

Add a second parameter to receive an `EventContext` with HTTP, state and voice:

```rust
#[event(MessageCreate)]
async fn log(event: &MessageCreate, ctx: EventContext) {
    let _ = ctx.http;
}
```

### Voice channels

Lightning keeps a live voice-state cache and routes gateway voice updates
through the right shard, so joining, playing audio and moderating is plain
`async` code:

```rust
#[command(guild_only)]
async fn join(ctx: Context, voice: Voice, states: VoiceStates, user: UserId) -> Result<Reply> {
    let guild = ctx.guild_id()?;
    let channel = states
        .channel_of(guild, user.0)
        .ok_or_else(|| Error::Voice("join a voice channel first".into()))?;

    let connection = voice.join(guild, channel).await?;
    connection.play_file("assets/beep.wav").await;

    Ok(Reply::text(format!("connected to <#{channel}>")))
}
```

| Need | API |
|---|---|
| Count who is in a channel | `states.count(channel)`, `states.members(channel)` |
| Join / leave | `voice.join(guild, channel)`, `voice.leave(guild)` |
| Play audio | `connection.play_file(path)`, `connection.play_input(input)` |
| Stop / pause | `connection.stop()`, `connection.pause()`, `connection.resume()` |
| Write in the channel chat | `voice.say(channel, "hello")` |
| Receive audio | `voice.subscribe()` (frames), `voice.subscribe_segments()` (utterances) |
| Per-user gain | `voice.set_user_volume(user, gain)` |
| Transcribe | implement `Transcriber` + `voice.transcribe_with(...)` |
| Move / disconnect / mute / deafen | `voice.move_to(...)`, `voice.disconnect(...)`, `voice.server_mute(...)`, `voice.server_deafen(...)` |
| Suppress (stage channels) | `voice.suppress(guild, user, channel)` |

The cache is seeded from `GuildCreate` and kept up to date with every
`VoiceStateUpdate`; it is available as the `VoiceStates` extractor and as
`ctx.voice_states` inside event handlers.

> **Audio dependencies:** decoding and Opus encoding are provided by
> [songbird](https://github.com/serenity-rs/songbird). The build compiles libopus
> through CMake, so you need `cmake` and a C compiler. GitHub runners and most
> dev machines already have both. Moderation, counting and text chat work
> without touching audio at all.

`VoiceStateUpdate` handlers need the `GUILD_VOICE_STATES` intent, which is part
of Lightning's defaults. If you call `.intents(...)`, remember to include it.

### Listening and transcription

While connected, Lightning decodes every speaker to **16 kHz mono PCM** in 20 ms
frames. Subscribe to raw audio or to utterances cut by an energy VAD:

```rust
let mut frames = voice.subscribe();
while let Ok(frame) = frames.recv().await {
    // frame.user_id, frame.samples: Vec<i16>, frame.sample_rate, frame.channels
}

let mut segments = voice.subscribe_segments();
while let Ok(segment) = segments.recv().await {
    // segment.samples is a finished utterance, ready for speech-to-text
}
```

Both streams include every guild the bot is connected to; filter by `guild_id`
if you only care about one. Run the loops in a spawned task: they end when the
receiver is dropped.

Per-user volume applies to **what the bot hears** (frames, segments and
transcripts), not to other members' clients:

```rust
voice.set_user_volume(user_id, 0.5); // 0.0 = mute, 1.0 = normal, 2.0 = 200 %
voice.user_volume(user_id);         // 0.5
```

To transcribe, implement `Transcriber` and let Lightning run it over the
segment stream. No model is bundled: plug local Whisper, Deepgram, OpenAI, etc.

```rust
struct Provider;

#[lightning::async_trait]
impl Transcriber for Provider {
    async fn transcribe(&self, segment: &VoiceSegment) -> Result<Option<String>> {
        // send segment.samples (16 kHz mono i16) to your provider
        Ok(Some("hello".into()))
    }
}

let mut transcripts = voice.transcribe_with(Arc::new(Provider));
while let Ok(transcript) = transcripts.recv().await {
    println!("{}: {}", transcript.user_id, transcript.text);
}
```

Tune the detector with `voice.set_segmenter_config(SegmenterConfig { .. })`
(silence, minimum speech, maximum segment, padding and normalised RMS
threshold).

> **CPU:** receiving decodes every speaker's Opus stream while the bot is
> connected. It is the main cost of voice; if you only play music, keep it in
> mind.

### Sharding

Lightning asks Discord for the recommended shard count, builds a
`twilight-gateway-queue` queue from the `session_start_limit`, and runs one
shard per task. Every shard shares the queue, so identifies respect
`max_concurrency` and the daily session limit instead of bursting at startup.

```rust
Lightning::new().shards(4) // force a count
```

To plug your own queue (tune the identify pacing, or share it with another
process through a custom `Queue` implementation):

```rust
use std::time::Duration;

use lightning::twilight_gateway_queue::InMemoryQueue;

Lightning::new().queue(InMemoryQueue::new(1, 1_000, Duration::from_secs(3_600), 1_000))
```

> Twilight 0.17 removed `ShardManager`; the supported replacement is a shared
> `Queue` plus `Shard::with_config`, which is exactly what Lightning does.
> Resume and heartbeats stay inside each `Shard`.

### Hot reload (`lightning dev`)

Install the CLI from crates.io:

```bash
cargo install lightning-discord-cli
```

Or from this repository:

```bash
cargo install --path crates/lightning-cli
```

Inside your bot project:

```bash
lightning dev
```

It watches the project, rebuilds with `cargo build` and restarts the bot when a
file changes. Build errors keep the watcher alive, so you can fix the code and
save again. If the bot exits on its own, it waits for the next change instead of
restarting in a loop.

```bash
lightning dev --bin my-bot --features dev -- --some-arg
```

Common options: `--package`, `--bin`, `--release`, `--features`,
`--manifest-path`, `--watch` (relative to the project root), `--poll`,
`--debounce` and `--` for bot arguments. See
[`crates/lightning-cli`](crates/lightning-cli) for the full list.

> **Process restart, not hot patching.** In-memory state is lost and the
> gateway reconnects. Use `.guild(id)` during development so slash command
> changes appear immediately instead of waiting for Discord's global cache.

### Testing

```rust
use lightning::testing::mock_context;

#[tokio::test]
async fn ping_replies() {
    let (ctx, responder) = mock_context("ping");

    let reply = ping(ctx.clone()).await;
    ctx.reply(reply).await.unwrap();

    assert_eq!(
        responder.last().unwrap().content.as_deref(),
        Some("pong, test!"),
    );
}
```

No network, no token, no Discord.

---

## `#[command]` reference

| Attribute | Example | Description |
|---|---|---|
| `name` | `name = "echo"` | Command name |
| `description` | `description = "Repeats"` | Falls back to the doc comment |
| `kind` | `kind = "slash"` | `slash`, `prefix` or `both` (default) |
| `aliases` | `aliases = ["say"]` | Prefix aliases |
| `guild_only` | `guild_only` | Guilds only |
| `nsfw` | `nsfw` | Marks the command as NSFW |
| `permissions` | `permissions = 8` | Default permissions (bits) |
| `middleware` | `middleware = [MyLayer]` | Command-specific layers |
| `auto_register` | `auto_register = "false"` | Disables auto-registration |

### `#[subcommand]` reference

```rust
#[subcommand(command = "config", group = "set", group_description = "Change settings")]
async fn channel(args: Args<ChannelSetting>) -> Reply { /* … */ }
```

| Field | Description |
|---|---|
| `command` | Parent command (**required**) |
| `group` | Optional subcommand group (`set`) |
| `group_description` | Description of the group; defaults to the group name |
| `name` | Subcommand name; defaults to the function name |
| `description` | Falls back to the doc comment |
| `aliases` | Prefix aliases |
| `middleware` | Subcommand-specific layers |

Handlers are registered automatically with `inventory`; you never list them.

### `#[autocomplete]` reference

```rust
#[autocomplete(command = "fruit", option = "fruit")]
async fn fruits(focused: Focused) -> Vec<AutocompleteChoice> { /* … */ }
```

| Field | Description |
|---|---|
| `command` | Name of the command that owns the option |
| `group` | Group of the subcommand, if the option is nested |
| `subcommand` | Subcommand that owns the option, if nested |
| `option` | Name of the option to autocomplete |

Handlers are registered automatically with `inventory`; you never list them.

---

## Repository layout

```
Lightning/
├── crates/
│   ├── lightning-core/    # package lightning-discord-core
│   ├── lightning-macros/  # package lightning-discord-macros
│   ├── lightning/         # package lightning-discord; crate name lightning
│   └── lightning-cli/     # package lightning-discord-cli; binary lightning
├── examples/
│   └── basics/            # complete example bot
├── ARCHITECTURE.md        # how it works inside and why
└── Cargo.toml             # workspace
```

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets
cargo run -p examples-basics
```

---

## Roadmap

- [x] Voice: join, playback, text-in-voice chat and moderation.
- [x] Typed autocomplete (`#[autocomplete]`).
- [x] Subcommands and groups (`#[subcommand]`).
- [x] First-class select menus.
- [x] Receiving voice (transcription) and per-user volume.
- [x] Sharding through `twilight-gateway-queue` (`ShardManager` was removed in Twilight 0.17).
- [x] `lightning dev` with hot reload.
- [x] Publishing to crates.io (`lightning-discord`, `lightning-discord-core`, `lightning-discord-macros`, `lightning-discord-cli`).

---

## License

MIT OR Apache-2.0. Pick whichever you prefer:

- [`LICENSE-MIT`](LICENSE-MIT)
- [`LICENSE-APACHE`](LICENSE-APACHE)
