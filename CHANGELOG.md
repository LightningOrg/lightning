# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this project
adheres to [Semantic Versioning](https://semver.org/).

## [1.0.0] - 2026-12-19

Published on crates.io.

### Changed

- Published package names: `lightning-discord`, `lightning-discord-core`,
  `lightning-discord-macros` and `lightning-discord-cli`. The Rust crate names
  remain `lightning`, `lightning_core` and `lightning_macros`, and the CLI
  binary remains `lightning`, so existing imports and macros do not change.
- Add the framework with `lightning-discord = "1.0"`; install the CLI with
  `cargo install lightning-discord-cli`.

### Notes

- The `lightning` and `lightning-macros` names were already taken on
  crates.io, so this release publishes under the `lightning-discord-*` prefix.

## [0.1.8] - 2026-12-15

Documentation fix.

### Fixed

- `cargo doc --workspace` no longer collides on `target/doc/lightning` on
  Linux: the `lightning` CLI binary is excluded from rustdoc (`doc = false`)
  because its name matches the `lightning` library. This keeps
  `RUSTDOCFLAGS=-D warnings` green.

## [0.1.7] - 2026-12-12

`lightning dev`.

### Added

- `lightning-cli` crate with the `lightning` binary. `lightning dev` polls the
  project, runs `cargo build` and restarts the bot on every change.
- Options: `--package`, `--bin`, `--release`, `--features`,
  `--no-default-features`, `--manifest-path`, `--watch`, `--poll`, `--debounce`
  and passthrough arguments after `--`.
- Build errors keep the watcher alive; the bot starts on the next successful
  build.

### Notes

- This is process-level hot reload: in-memory state and the gateway session are
  not preserved. Use `.guild(id)` during development for instant command
  updates.

## [0.1.6] - 2026-12-05

Queue-backed sharding.

### Added

- `Lightning::queue(...)` accepts any `twilight-gateway-queue::Queue`; every
  shard shares it, so identifies respect `max_concurrency` and the daily
  `session_start_limit`.
- `twilight-gateway-queue` is re-exported.

### Changed

- Shards are built from a shared `Config` with `twilight_gateway::bucket` and
  `Shard::with_config`, replacing the loop that identified every shard at once.
- The default queue is an `InMemoryQueue` built from `/gateway/bot`'s
  `session_start_limit`.

### Note

- Twilight 0.17 removed `ShardManager`; the shared queue plus per-shard tasks is
  its supported replacement.

## [0.1.5] - 2026-11-29

Receiving voice, per-user volume and a transcription hook.

### Added

- `Voice::subscribe()` streams `VoiceFrame`s: 20 ms chunks of 16 kHz mono PCM
  from every connected guild.
- Per-user volume with `set_user_volume`, `user_volume` and `clear_user_volume`
  (`0.0`–`2.0`), applied to frames, segments and transcripts.
- `Voice::subscribe_segments()` yields `VoiceSegment`s cut by an energy VAD,
  tunable with `set_segmenter_config(SegmenterConfig)`.
- `Transcriber` trait and `Voice::transcribe_with()` for pluggable
  speech-to-text providers; `Transcript` carries the guild, user and text.
- Example bot: `/listen` (10 seconds of utterances) and `/volume`.
- `tokio` is re-exported for subscription types.

### Changed

- songbird is built with the `receive` feature and decodes to 16 kHz mono.

## [0.1.4] - 2026-11-20

First-class select menus.

### Added

- `SelectMenu` builder for all five Discord kinds: `text` (classic string
  select), `user`, `role`, `mentionable` and `channel`, with options,
  placeholders, `min_values`, `max_values`, `disabled` and `channel_types`.
- `ActionRow::select(...)`.
- `SelectValue` for the first selected value and `Selected<T>` for typed values
  parsed with `FromToken` (`Selected<Id<UserMarker>>`, `Selected<String>`…).
- Example bot: `/poll` (string select) and `/pick-user` (user select).

### Changed

- `Button` and `SelectMenu` implement `From<_> for serde_json::Value`, so
  `ActionRow::component` accepts either.
- The raw `Values` extractor is now part of the prelude.

## [0.1.3] - 2026-11-19

Subcommands and groups.

### Added

- `#[subcommand(command = "...")]` and optional groups with
  `group = "..."` / `group_description = "..."`.
- `Subcommand` model and `inventory` registration, plus `.subcommand(...)` and
  `.subcommands(...)` on `Lightning` for hand-written commands.
- Nested slash command registration and routing for direct subcommands and
  one level of groups.
- Prefix routing through the same path (`!config set channel ...`), with the
  parent handler as a fallback for `!config`.
- `Context.group`, `Context.subcommand` and `Context.command_path()`.
- Autocomplete for subcommand options with `group` and `subcommand` in
  `#[autocomplete]`.
- `mock_subcommand_context` test helper.

### Changed

- `AutocompleteHandler` now carries the optional group and subcommand path.
- Slash commands with subcommands no longer publish their own scalar options;
  Lightning logs a warning when a parent mixes both.

## [0.1.2] - 2026-11-19

### Added

- Typed autocomplete: `#[autocomplete(command = "...", option = "...")]` binds
  an async handler to a slash command option.
- `AutocompleteChoice`, `ChoiceValue` and `IntoChoices` for returning typed
  suggestions (`Vec<AutocompleteChoice>`, `Vec<String>`, `Vec<&str>`…).
- `Focused` extractor with `parse::<T>()`, `as_i64()` and `as_f64()`.
- `Surface::Autocomplete` and `Context::focused`; handlers can use the same
  extractors as commands (`Context`, `State<T>`…).
- `mock_autocomplete_context` test helper.
- Options with a handler are published to Discord with `autocomplete: true`
  automatically. Responses are capped at 25 choices.

### Changed

- Autocomplete interactions are routed to their handler instead of being
  answered with an empty list.

## [0.1.1] - 2026-11-18

Voice channels land in Lightning.

### Added

- `Voice` extractor: join and leave channels, play local files or any songbird
  input, stop/pause/resume playback and write in the voice channel text chat
  with `voice.say(...)`.
- Voice moderation: `move_to`, `disconnect`, `server_mute`, `server_deafen` and
  stage-channel `suppress`.
- `VoiceStates` extractor: live cache seeded from `GuildCreate` and updated on
  every `VoiceStateUpdate`, with `count`, `members`, `members_with_state` and
  `channel_of`.
- `EventContext` now exposes `voice` and `voice_states`.
- `Error::Voice` for voice-subsystem failures.
- Example bot: `voice-count`, `join`, `leave`, `play` (bundled beep), `say`,
  `move_member`, `disconnect`, `mute` and a `VoiceStateUpdate` logger.

### Changed

- Commands run in spawned tasks, so a slow handler (for example
  `voice.join(...).await`) no longer blocks the shard that must read the voice
  events it is waiting for.
- Prefix messages are pre-filtered: only messages that start with the prefix
  allocate a task.
- Default intents now include `GUILD_VOICE_STATES`.

### Notes

- Audio builds libopus from source: CMake and a C compiler are required.
- Receiving audio (transcription, per-user volume) is not implemented yet.

## [0.1.0] - 2026-11-18

Initial release.

- Slash and prefix commands from one function (`#[command]`).
- Typed arguments (`#[derive(CommandArgs)]`), axum-style extractors.
- tower-style middleware, cooldowns, shared state.
- Buttons, select values and modals (`#[component]`).
- Gateway events (`#[event]`), automatic registration with `inventory`.
- Automatic sharding and a testable `Responder` trait.
