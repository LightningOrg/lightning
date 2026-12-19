# Lightning architecture

This document explains how the framework is put together and why. If you are
here to work on the code, start here.

The published packages are `lightning-discord`, `lightning-discord-core` and
`lightning-discord-macros`; their Rust crate names are `lightning`,
`lightning_core` and `lightning_macros`, so imports and macro paths stay the
same.

## The three crates

```
┌─────────────────────────────────────────────────────────────┐
│ lightning                (runtime)                          │
│   Gateway, HTTP, sharding, registration, Discord conversion  │
│   Voice: voice states + songbird (join, play, moderation)   │
│   ┌──────────────────────────────────────────────────────┐  │
│   │ lightning-core          (core, no network)           │  │
│   │   Command, Context, extractors, Middleware, Reply    │  │
│   │   Responder (trait) · StateMap · Error               │  │
│   └──────────────────────────────────────────────────────┘  │
│   lightning-macros       (procedural macros)                │
│   #[command] #[subcommand] #[autocomplete] #[event]         │
│   #[component] #[main] derive(CommandArgs)                  │
└─────────────────────────────────────────────────────────────┘
```

- **`lightning-core`** does not depend on `tokio` or `twilight-http`: only on
  `twilight-model` data types. It can be used in tests, on a different runtime,
  or even as the basis for another transport.
- **`lightning`** is the facade users depend on (`use lightning::prelude::*`).
  It also owns the voice layer: a live `VoiceStates` cache and a thin wrapper
  over songbird's driver, wired to Lightning's own shards.
- **`lightning-macros`** generates code that always points at `::lightning::…`,
  which is why users only depend on the facade.

## The journey of an event

```
        Gateway (twilight-gateway, queue-backed Shards, one task each)
                                │  Event
                                ▼
                     Runtime::dispatch
             ┌──────────────────┴───────────────────┐
             ▼                                      ▼
    InteractionCreate                        MessageCreate
             │                                      │
    ┌────────┼─────────┐                    starts with the prefix?
    ▼        ▼         ▼                            │
 slash   component   modal                   tokenize + lookup
    │        │         │                            │
    └────────┴─────────┘                            │
             │                                      │
             ▼                                      ▼
   Context { user, guild, channel, options, tokens, state, responder }
                                │
                                ▼
        run_pipeline(global ++ command layers)
                                │
                    ┌───────────┴───────────┐
                    ▼                       ▼
              Middleware::handle         Next::run
                    │                       │
                    └───────────┬───────────┘
                                ▼
                     Command::run (RunFn)
                                │
                     extractors + handler
                                │
                                ▼
                         Result<Reply>
                                │
                                ▼
                  Responder (real HTTP or mock)
```

## Design decisions

### 1. Twilight as the engine, Lightning as the layer

Twilight already solves the boring and hard-to-get-right parts: Gateway with
resume and heartbeats, per-bucket rate limits, optional caching, payload
validation. What it does not provide is ergonomics: registering commands, routing
interactions, parsing options and replying are all manual work.

Lightning does not reimplement the transport: it wraps it. That way we inherit
Twilight's fixes and focus on the product layer.

### 2. `inventory` for auto-registration

`#[command]` emits, alongside the function, a static entry:

```rust
inventory::submit! {
    lightning::Command::new("ping", "Replies with pong")
        .kind(CommandKind::Both)
        .options(<() as CommandArgs>::OPTIONS)
        .handler(__lightning_run_ping)
}
```

`Command` is `const`-constructible (only `&'static str`, slices and function
pointers), so registration costs nothing at runtime: it is just another binary
section. `run()` collects every entry and publishes them to Discord.

Upsides: no lists, no forgotten `use` statements, commands live where they are
used. Downsides: commands cannot capture environment state (that is what the
`State` system is for), and some aggressive linkers may drop entries (mitigated
by `#[used]`, which `inventory` already applies).

### 3. The responder is a trait

```rust
#[async_trait]
pub trait Responder: Send + Sync + 'static {
    async fn respond(&self, reply: Reply) -> Result<()>;
    async fn defer(&self, ephemeral: bool) -> Result<()>;
    async fn followup(&self, reply: Reply) -> Result<()>;
}
```

In production it is implemented by `TwilightResponder`, which knows whether the
invocation comes from an interaction (token, `create_response`, followups) or a
message (`create_message`). In tests it is implemented by `MockResponder`, which
stores `Reply` values in a `Vec`.

This is the decision that makes the framework genuinely testable: same handler
function, same pipeline and same extractors, no network.

### 4. JSON as the intermediate representation

`Reply` stores text, embeds and components as `serde_json::Value` using Discord's
exact API shape. The runtime converts them to `twilight-model` types when sending
(`serde_json::from_value::<Embed>`).

Why:

- Discord's types change often; the API JSON is the stable contract.
- A single place to fix if Twilight changes a signature.
- Tests validate the final JSON for real (see `convert.rs`).

The cost is one deserialization per message: irrelevant next to API latency.

### 5. The pipeline is built once

`Command::build_layers()` runs at startup, not on every invocation. That lets
stateful layers (`Cooldown` with its `DashMap`) share that state across messages
without globals.

Global layers are concatenated with command layers in declaration order.

### 6. One function, two surfaces

The bridge is the argument struct:

- Discord's `CommandDataOption[]` → `Map<String, Value>` → `T::from_options`.
- `!echo hello 2` → tokenizer → `T::from_prefix`.

`#[derive(CommandArgs)]` generates both parsers from the same fields, so there
are no two definitions that can drift apart. The price is that it only supports
"reasonable" types; for anything exotic you can implement `CommandArgs` by hand.

### 7. Voice rides on the same shard

Joining a voice channel is not an HTTP call: it is gateway opcode 4 on the shard
that owns the guild. Lightning already owns every `Shard`, so `run_shard`
registers a `MessageSender` with the voice subsystem and `Call::join` can send
the update without opening a second gateway connection.

The two payloads Discord answers with (`VOICE_STATE_UPDATE` for the bot and
`VOICE_SERVER_UPDATE`) are fed back into the `Call` from the event loop, which
completes the connection. Audio itself is delegated to
[songbird](https://github.com/serenity-rs/songbird)'s driver; Lightning only
implements its `VoiceUpdate` and `GenericSharder` seams, which keeps songbird
from depending on Twilight at all.

Commands are spawned instead of awaited inside the shard loop. That detail is
what makes `voice.join(..).await` possible: if the shard were busy waiting for
the handler, it could not read the very events the handler is waiting for.

The voice-state cache (`VoiceStates`) is seeded from `GuildCreate` and updated
on every `VoiceStateUpdate`. It is intentionally small: only the states the
count queries need, no members, roles or channels.

### 8. Autocomplete is registered, not configured

`#[autocomplete(command = "search", option = "query")]` emits an
`AutocompleteHandler` entry (command name, option name and `AutocompleteFn`)
through `inventory`, just like a command. Two things follow from that:

- At registration time, `convert::to_commands` walks the handlers and marks the
  matching options with `autocomplete: true`. The user does not repeat the
  option metadata anywhere.
- At runtime, an `ApplicationCommandAutocomplete` interaction is routed by
  `(command name, group, subcommand, focused option)` to the handler. The
  handler receives a `Context` with `surface = Autocomplete` and the `Focused`
  extractor, and its choices are converted to Discord's `CommandOptionChoice`
  model.

Autocomplete deliberately bypasses the middleware pipeline: it fires on every
keystroke and a cooldown would be both wrong and annoying. Responses are capped
at 25 choices and names/values at 100 characters before they reach Discord.

### 9. Subcommands are nested inventory entries

`#[subcommand]` emits a separate `Subcommand` entry (parent command, optional
group, name, options and handler) through `inventory`. The parent remains a
normal `#[command]`; there is no list of children to maintain.

Two conversions happen at boundaries:

- At registration, `convert::to_commands` groups the entries under their parent
  and publishes Discord's nested `SUB_COMMAND_GROUP` / `SUB_COMMAND` options.
  Scalar options of the parent are ignored when it has subcommands, because
  Discord rejects that mix.
- At runtime, slash interactions are routed by the selected
  `(group, subcommand)` path and prefix messages by the first one or two tokens
  after the root (`!config set channel …`). The chosen entry supplies the
  handler and its middleware layers; the parent supplies `guild_only`.

The parent handler is a prefix-only fallback (`!config`); slash commands always
require a subcommand. `Context.command` stays the root name, while
`Context.group`, `Context.subcommand` and `Context.command_path()` expose the
rest. Autocomplete entries carry the same path, so identical option names in
different subcommands do not collide.

### 10. Select menus are components, not a new surface

A select menu is JSON like a button: `SelectMenu` writes the component payload
(type 3, 5, 6, 7 or 8), `ActionRow::select` wraps it and Twilight validates it
when the reply is sent. Nothing new is registered at startup and no macro is
involved.

Inbound, Discord sends a `MessageComponent` interaction with the selected
values. The existing `#[component]` dispatcher fills `Context.values`; `Values`
exposes them raw, `SelectValue` takes the first one and `Selected<T>` parses
every entry with `FromToken`, the same trait behind the prefix parser. That is
why `Selected<Id<UserMarker>>` works without one type per select kind. Replies
use response type 7 (update message), which is what a selection expects.

### 11. Receiving voice is a pipeline

Songbird's `receive` feature decodes every SSRC in the call into 20 ms PCM
chunks and emits `VoiceTick`. Lightning turns that into a small pipeline:

1. `SpeakingStateUpdate` maps SSRCs to user ids (Discord includes the user id
   there; RTP packets only carry the SSRC).
2. Each tick is filtered to decoded audio, mapped to a user, and passed through
   the per-user gain.
3. The result is published as a `VoiceFrame` and fed to an energy VAD that
   emits `VoiceSegment`s on silence.
4. An optional `Transcriber` consumes segments and produces `Transcript`s.

Decoding is fixed to 16 kHz mono, the usual input for speech-to-text and cheaper
than 48 kHz stereo. The framework deliberately does not bundle a model: it owns
the audio path and the provider is a trait, so local Whisper, Deepgram, OpenAI
and friends are interchangeable.

The handlers live on the same `Call` as playback, so receiving adds no gateway
connection of its own. Per-user volume only changes what the bot hears; it does
not travel back to Discord.

### 12. Shards share one queue

Twilight removed `ShardManager` in 0.17. The supported replacement is a `Queue`
that gates every IDENTIFY: a shard asks the queue for permission and waits for
its turn, while resume and heartbeats stay inside the shard.

Lightning builds one `InMemoryQueue` from `/gateway/bot`'s
`session_start_limit` (concurrency, remaining starts and reset window) and puts
it behind a small `ShardQueue` newtype so every `Config` clone shares the same
queue. Shards are created with `twilight_gateway::bucket` and
`Shard::with_config`, one task each. The result is the old manager behaviour
without a manager: Discord's identify rate limit is respected, a custom queue
can coordinate several processes, and the dispatcher still owns one `Shard` per
task.

## The life of a response

1. The handler returns `impl IntoReply` (`Reply`, `String`, `()`,
   `Result<T, Error>`…).
2. `IntoReply::into_reply` normalizes it to `Reply`.
3. If `defer` was called, the responder sends a *followup*; otherwise it sends
   the initial response (type 4, or type 7 for components).
4. An empty `Reply` sends nothing: that lets you call `ctx.defer().await?` and
   then decide not to reply.
5. An `Err` becomes an ephemeral `❌ …` message and is logged with `tracing`.

## Known limits (MVP)

- Subcommands: one group level, matching Discord's limit; a parent cannot mix
  its own options with subcommands.
- Sharding: one process runs every shard; the default queue is in-memory.
  Cross-process coordination needs a custom `Queue`.
- Voice: receiving and segmentation are implemented, but no speech model is
  bundled (implement `Transcriber`); audio requires `cmake` to build libopus.
- Select menus: supported in messages; `Modal` still builds only text inputs.
- No guild cache: if you need members or roles, use HTTP or add
  `twilight-cache-inmemory` in your own layer.
- `Reply` does not support attachments or `payload_json`.

## Adding a command surface to the framework

1. `#[command]` generates a `RunFn` and the `inventory` entry.
2. `Runtime::dispatch` finds the command by name.
3. It builds the `Context` (interaction or message).
4. It runs `run_pipeline` and replies through the `Responder`.

Components (buttons, select menus and modals) already work that way: they reuse
`RunFn`, the pipeline and `Context`; only how the context is built and how the
`custom_id` and values are read change.
