//! Receiving voice: per-user PCM, volume, utterance segmentation and
//! transcription hooks.
//!
//! Songbird decodes every speaker's Opus stream into 20 ms chunks and reports
//! the SSRC of each stream. Lightning maps those SSRCs to users, applies the
//! per-user volume, and publishes:
//!
//! - [`VoiceFrame`]s every 20 ms (raw PCM, 16 kHz mono by default).
//! - [`VoiceSegment`]s: utterances cut by a simple energy VAD, ready for a
//!   speech-to-text provider.
//!
//! Implement [`Transcriber`] and call `Voice::transcribe_with` to receive
//! [`Transcript`]s. No speech model is bundled: you choose the provider.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use dashmap::DashMap;
use lightning_core::Result;
use songbird::Call;
use songbird::events::{CoreEvent, Event, EventContext, EventHandler};
use songbird::model::payload::Speaking;
use tokio::sync::broadcast;
use tracing::warn;
use twilight_model::id::Id;
use twilight_model::id::marker::{GuildMarker, UserMarker};

/// Sample rate used by the decoder.
pub(crate) const SAMPLE_RATE: u32 = 16_000;

/// Channel count used by the decoder.
pub(crate) const CHANNELS: u16 = 1;

/// A 20 ms chunk of decoded audio from one user.
#[derive(Clone, Debug)]
pub struct VoiceFrame {
    /// Guild where the audio was received.
    pub guild_id: Id<GuildMarker>,
    /// User who spoke.
    pub user_id: Id<UserMarker>,
    /// Interleaved 16-bit PCM, native endianness.
    pub samples: Vec<i16>,
    /// Samples per second.
    pub sample_rate: u32,
    /// Interleaved channel count.
    pub channels: u16,
}

impl VoiceFrame {
    /// Duration of the audio.
    pub fn duration(&self) -> Duration {
        duration(self.samples.len(), self.sample_rate, self.channels)
    }
}

/// An utterance: consecutive speech from one user, cut by silence.
#[derive(Clone, Debug)]
pub struct VoiceSegment {
    /// Guild where the audio was received.
    pub guild_id: Id<GuildMarker>,
    /// User who spoke.
    pub user_id: Id<UserMarker>,
    /// Interleaved 16-bit PCM, native endianness.
    pub samples: Vec<i16>,
    /// Samples per second.
    pub sample_rate: u32,
    /// Interleaved channel count.
    pub channels: u16,
}

impl VoiceSegment {
    /// Duration of the utterance.
    pub fn duration(&self) -> Duration {
        duration(self.samples.len(), self.sample_rate, self.channels)
    }
}

/// Text produced by a [`Transcriber`].
#[derive(Clone, Debug)]
pub struct Transcript {
    /// Guild where the audio was received.
    pub guild_id: Id<GuildMarker>,
    /// User who spoke.
    pub user_id: Id<UserMarker>,
    /// Transcribed text.
    pub text: String,
}

/// Turns one utterance into text.
///
/// Implement it with your provider (local Whisper, Deepgram, OpenAI…). The
/// framework handles receiving, volume and segmentation; it only calls this
/// trait with finished utterances.
#[async_trait]
pub trait Transcriber: Send + Sync {
    /// Transcribes one segment.
    ///
    /// Return `Ok(None)` (or an empty string) to ignore the segment.
    ///
    /// # Errors
    ///
    /// Errors are logged and the pipeline keeps running.
    async fn transcribe(&self, segment: &VoiceSegment) -> Result<Option<String>>;
}

/// Tuning for the energy-based voice activity detector.
#[derive(Clone, Copy, Debug)]
pub struct SegmenterConfig {
    /// Silence needed to close an utterance.
    pub silence: Duration,
    /// Utterances shorter than this are discarded as noise.
    pub minimum_speech: Duration,
    /// Hard cap: longer utterances are cut into several segments.
    pub maximum_segment: Duration,
    /// Audio kept before the first speech frame.
    pub padding: Duration,
    /// Normalised RMS threshold (`0.0..=1.0`).
    pub threshold: f32,
}

impl Default for SegmenterConfig {
    fn default() -> Self {
        Self {
            silence: Duration::from_millis(700),
            minimum_speech: Duration::from_millis(200),
            maximum_segment: Duration::from_secs(15),
            padding: Duration::from_millis(200),
            threshold: 0.01,
        }
    }
}

impl SegmenterConfig {
    fn sanitised(mut self) -> Self {
        if !self.threshold.is_finite() {
            self.threshold = Self::default().threshold;
        }
        self.threshold = self.threshold.clamp(0.0, 1.0);
        self
    }
}

/// Shared receiving pipeline: volume, frames, segments.
pub(crate) struct AudioHub {
    frames: broadcast::Sender<VoiceFrame>,
    segments: broadcast::Sender<VoiceSegment>,
    volumes: DashMap<Id<UserMarker>, f32>,
    segmenter: Mutex<Segmenter>,
}

impl AudioHub {
    pub(crate) fn new() -> Self {
        let (frames, _) = broadcast::channel(512);
        let (segments, _) = broadcast::channel(64);

        Self {
            frames,
            segments,
            volumes: DashMap::new(),
            segmenter: Mutex::new(Segmenter::new(SegmenterConfig::default())),
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<VoiceFrame> {
        self.frames.subscribe()
    }

    pub(crate) fn subscribe_segments(&self) -> broadcast::Receiver<VoiceSegment> {
        self.segments.subscribe()
    }

    pub(crate) fn set_volume(&self, user_id: Id<UserMarker>, gain: f32) {
        self.volumes.insert(user_id, sanitise_gain(gain));
    }

    pub(crate) fn volume(&self, user_id: Id<UserMarker>) -> f32 {
        self.volumes.get(&user_id).map(|gain| *gain).unwrap_or(1.0)
    }

    pub(crate) fn clear_volume(&self, user_id: Id<UserMarker>) {
        self.volumes.remove(&user_id);
    }

    pub(crate) fn set_segmenter_config(&self, config: SegmenterConfig) {
        self.segmenter
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_config(config);
    }

    pub(crate) fn forget_user(&self, guild_id: Id<GuildMarker>, user_id: Id<UserMarker>) {
        self.segmenter
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .forget_user(guild_id, user_id);
    }

    pub(crate) fn forget_guild(&self, guild_id: Id<GuildMarker>) {
        self.segmenter
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .forget_guild(guild_id);
    }

    pub(crate) fn push(
        &self,
        guild_id: Id<GuildMarker>,
        user_id: Id<UserMarker>,
        samples: &[i16],
        sample_rate: u32,
        channels: u16,
    ) {
        if samples.is_empty() {
            return;
        }

        let gain = self.volume(user_id);
        let mut samples = samples.to_vec();
        apply_gain(&mut samples, gain);

        let segment = {
            let mut segmenter = self
                .segmenter
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            segmenter.push(guild_id, user_id, &samples, sample_rate, channels)
        };

        let _ = self.frames.send(VoiceFrame {
            guild_id,
            user_id,
            samples,
            sample_rate,
            channels,
        });

        if let Some(segment) = segment {
            let _ = self.segments.send(segment);
        }
    }
}

/// Maps RTP SSRCs to user ids using speaking-state updates.
#[derive(Default)]
struct SsrcMap {
    users: Mutex<HashMap<u32, Id<UserMarker>>>,
}

impl SsrcMap {
    fn apply(&self, speaking: &Speaking) {
        if let Some(user_id) = speaking.user_id.as_ref() {
            self.lock().insert(speaking.ssrc, Id::new(user_id.0));
        }
    }

    fn user(&self, ssrc: u32) -> Option<Id<UserMarker>> {
        self.lock().get(&ssrc).copied()
    }

    fn forget(&self, user_id: Id<UserMarker>) {
        self.lock().retain(|_, mapped| *mapped != user_id);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u32, Id<UserMarker>>> {
        self.users
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct SpeakingHandler {
    map: Arc<SsrcMap>,
}

#[async_trait]
impl EventHandler for SpeakingHandler {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        if let EventContext::SpeakingStateUpdate(speaking) = ctx {
            self.map.apply(speaking);
        }
        None
    }
}

struct DisconnectHandler {
    guild_id: Id<GuildMarker>,
    map: Arc<SsrcMap>,
    hub: Arc<AudioHub>,
}

#[async_trait]
impl EventHandler for DisconnectHandler {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        if let EventContext::ClientDisconnect(disconnect) = ctx {
            let user_id = Id::new(disconnect.user_id.0);
            self.map.forget(user_id);
            self.hub.forget_user(self.guild_id, user_id);
        }
        None
    }
}

struct TickHandler {
    guild_id: Id<GuildMarker>,
    map: Arc<SsrcMap>,
    hub: Arc<AudioHub>,
}

#[async_trait]
impl EventHandler for TickHandler {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        if let EventContext::VoiceTick(tick) = ctx {
            for (ssrc, data) in &tick.speaking {
                let Some(samples) = data.decoded_voice.as_deref() else {
                    continue;
                };
                let Some(user_id) = self.map.user(*ssrc) else {
                    continue;
                };

                self.hub
                    .push(self.guild_id, user_id, samples, SAMPLE_RATE, CHANNELS);
            }
        }
        None
    }
}

/// Registers the receiving pipeline on a fresh `Call`.
pub(crate) fn attach(call: &mut Call, guild_id: Id<GuildMarker>, hub: Arc<AudioHub>) {
    let map = Arc::new(SsrcMap::default());

    call.add_global_event(
        Event::Core(CoreEvent::SpeakingStateUpdate),
        SpeakingHandler {
            map: Arc::clone(&map),
        },
    );
    call.add_global_event(
        Event::Core(CoreEvent::ClientDisconnect),
        DisconnectHandler {
            guild_id,
            map: Arc::clone(&map),
            hub: Arc::clone(&hub),
        },
    );
    call.add_global_event(
        Event::Core(CoreEvent::VoiceTick),
        TickHandler { guild_id, map, hub },
    );
}

/// Runs a transcriber over the segment stream until the output is dropped.
pub(crate) async fn run_transcriber(
    transcriber: Arc<dyn Transcriber>,
    mut segments: broadcast::Receiver<VoiceSegment>,
    transcripts: broadcast::Sender<Transcript>,
) {
    loop {
        tokio::select! {
            () = transcripts.closed() => break,
            result = segments.recv() => match result {
                Ok(segment) => match transcriber.transcribe(&segment).await {
                    Ok(Some(text)) if !text.trim().is_empty() => {
                        let _ = transcripts.send(Transcript {
                            guild_id: segment.guild_id,
                            user_id: segment.user_id,
                            text,
                        });
                    }
                    Ok(_) => {}
                    Err(error) => warn!(%error, "transcriber failed"),
                },
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    warn!(skipped, "transcriber is falling behind");
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }
}

/// Accumulates per-user frames into utterances.
struct Segmenter {
    config: SegmenterConfig,
    users: HashMap<(Id<GuildMarker>, Id<UserMarker>), UserState>,
}

impl Segmenter {
    fn new(config: SegmenterConfig) -> Self {
        Self {
            config: config.sanitised(),
            users: HashMap::new(),
        }
    }

    fn set_config(&mut self, config: SegmenterConfig) {
        self.config = config.sanitised();
    }

    fn forget_user(&mut self, guild_id: Id<GuildMarker>, user_id: Id<UserMarker>) {
        self.users.remove(&(guild_id, user_id));
    }

    fn forget_guild(&mut self, guild_id: Id<GuildMarker>) {
        self.users.retain(|(guild, _), _| *guild != guild_id);
    }

    fn push(
        &mut self,
        guild_id: Id<GuildMarker>,
        user_id: Id<UserMarker>,
        samples: &[i16],
        sample_rate: u32,
        channels: u16,
    ) -> Option<VoiceSegment> {
        if samples.is_empty() {
            return None;
        }

        let sample_rate = sample_rate.max(1);
        let channels = channels.max(1);
        let config = self.config;

        let minimum = samples_for(config.minimum_speech, sample_rate, channels).max(1);
        let silence = samples_for(config.silence, sample_rate, channels).max(1);
        let maximum = samples_for(config.maximum_segment, sample_rate, channels).max(minimum);
        let padding = samples_for(config.padding, sample_rate, channels);

        let is_speech = rms(samples) >= config.threshold;

        let state = self.users.entry((guild_id, user_id)).or_default();
        state.sample_rate = sample_rate;
        state.channels = channels;

        if is_speech {
            if !state.speaking {
                state.speaking = true;
                state.speech_samples = 0;
                state.silence_samples = 0;
                state.buffer.clear();
                state.buffer.extend(state.pre.drain(..));
            }

            state.buffer.extend_from_slice(samples);
            state.speech_samples += samples.len();
        } else if state.speaking {
            state.buffer.extend_from_slice(samples);
            state.silence_samples += samples.len();
        } else {
            state.pre.extend(samples.iter().copied());
            let excess = state.pre.len().saturating_sub(padding);
            for _ in 0..excess {
                state.pre.pop_front();
            }

            return None;
        }

        if state.buffer.len() >= maximum {
            return state.finish(guild_id, user_id, minimum);
        }

        if state.speaking && state.silence_samples >= silence {
            return state.finish(guild_id, user_id, minimum);
        }

        None
    }
}

#[derive(Default)]
struct UserState {
    buffer: Vec<i16>,
    pre: VecDeque<i16>,
    speaking: bool,
    speech_samples: usize,
    silence_samples: usize,
    sample_rate: u32,
    channels: u16,
}

impl UserState {
    fn finish(
        &mut self,
        guild_id: Id<GuildMarker>,
        user_id: Id<UserMarker>,
        minimum_speech: usize,
    ) -> Option<VoiceSegment> {
        let long_enough = self.speech_samples >= minimum_speech;
        let samples = std::mem::take(&mut self.buffer);

        self.speaking = false;
        self.speech_samples = 0;
        self.silence_samples = 0;
        self.pre.clear();

        long_enough.then_some(VoiceSegment {
            guild_id,
            user_id,
            samples,
            sample_rate: self.sample_rate,
            channels: self.channels,
        })
    }
}

fn duration(samples: usize, sample_rate: u32, channels: u16) -> Duration {
    if sample_rate == 0 || channels == 0 {
        return Duration::ZERO;
    }

    let frames = samples / usize::from(channels);

    Duration::from_secs_f64(frames as f64 / f64::from(sample_rate))
}

fn samples_for(duration: Duration, sample_rate: u32, channels: u16) -> usize {
    (duration.as_secs_f64() * f64::from(sample_rate) * f64::from(channels)).round() as usize
}

fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }

    let sum = samples
        .iter()
        .map(|sample| {
            let value = f32::from(*sample) / 32_768.0;
            value * value
        })
        .sum::<f32>();

    (sum / samples.len() as f32).sqrt()
}

fn sanitise_gain(gain: f32) -> f32 {
    if gain.is_finite() {
        gain.clamp(0.0, 2.0)
    } else {
        1.0
    }
}

fn apply_gain(samples: &mut [i16], gain: f32) {
    let gain = sanitise_gain(gain);
    if (gain - 1.0).abs() <= f32::EPSILON {
        return;
    }

    for sample in samples {
        let scaled = f32::from(*sample) * gain;
        *sample = scaled.round().clamp(-32_768.0, 32_767.0) as i16;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn guild() -> Id<GuildMarker> {
        Id::new(1)
    }

    fn user() -> Id<UserMarker> {
        Id::new(2)
    }

    fn frame(samples: usize) -> Vec<i16> {
        (0..samples)
            .map(|index| {
                let t = index as f32 / 16_000.0;
                ((t * 440.0 * 2.0 * PI).sin() * 0.2 * 32_767.0) as i16
            })
            .collect()
    }

    fn silence(samples: usize) -> Vec<i16> {
        vec![0; samples]
    }

    fn config() -> SegmenterConfig {
        SegmenterConfig {
            silence: Duration::from_millis(100),
            minimum_speech: Duration::from_millis(60),
            maximum_segment: Duration::from_secs(1),
            padding: Duration::from_millis(40),
            threshold: 0.01,
        }
    }

    #[test]
    fn gain_scales_and_clamps() {
        let mut samples = [10_000, -10_000];
        apply_gain(&mut samples, 0.5);
        assert_eq!(samples, [5_000, -5_000]);

        let mut samples = [30_000, -30_000];
        apply_gain(&mut samples, 2.0);
        assert_eq!(samples, [32_767, -32_768]);

        let mut samples = [1_234];
        apply_gain(&mut samples, f32::NAN);
        assert_eq!(samples, [1_234]);
    }

    #[test]
    fn segmenter_builds_an_utterance() {
        let mut segmenter = Segmenter::new(config());
        let speech = frame(320);
        let silence = silence(320);

        for _ in 0..3 {
            assert!(
                segmenter
                    .push(guild(), user(), &silence, 16_000, 1)
                    .is_none()
            );
        }

        for _ in 0..10 {
            assert!(
                segmenter
                    .push(guild(), user(), &speech, 16_000, 1)
                    .is_none()
            );
        }

        let mut segment = None;
        for _ in 0..6 {
            segment = segmenter.push(guild(), user(), &silence, 16_000, 1);
            if segment.is_some() {
                break;
            }
        }

        let segment = segment.expect("the utterance should be emitted");
        assert_eq!(segment.user_id, user());
        assert_eq!(segment.guild_id, guild());
        assert_eq!(segment.samples.len(), 17 * 320);
        assert!((segment.duration().as_secs_f32() - 0.34).abs() < 0.001);
    }

    #[test]
    fn segmenter_discards_short_blips() {
        let mut segmenter = Segmenter::new(config());
        let speech = frame(320);
        let silence = silence(320);

        assert!(
            segmenter
                .push(guild(), user(), &speech, 16_000, 1)
                .is_none()
        );

        for _ in 0..6 {
            assert!(
                segmenter
                    .push(guild(), user(), &silence, 16_000, 1)
                    .is_none()
            );
        }
    }

    #[test]
    fn segmenter_splits_long_speech() {
        let mut segmenter = Segmenter::new(SegmenterConfig {
            maximum_segment: Duration::from_millis(100),
            minimum_speech: Duration::from_millis(20),
            silence: Duration::from_millis(700),
            padding: Duration::from_millis(0),
            threshold: 0.01,
        });
        let speech = frame(320);

        let mut segments = 0;
        for _ in 0..15 {
            if segmenter
                .push(guild(), user(), &speech, 16_000, 1)
                .is_some()
            {
                segments += 1;
            }
        }

        assert_eq!(segments, 3);
    }

    struct LengthTranscriber;

    #[async_trait]
    impl Transcriber for LengthTranscriber {
        async fn transcribe(&self, segment: &VoiceSegment) -> Result<Option<String>> {
            Ok(Some(segment.samples.len().to_string()))
        }
    }

    #[tokio::test]
    async fn transcriber_runner_emits_transcripts() {
        let (segment_tx, segment_rx) = broadcast::channel(8);
        let (transcript_tx, mut transcript_rx) = broadcast::channel(8);

        let task = tokio::spawn(run_transcriber(
            Arc::new(LengthTranscriber),
            segment_rx,
            transcript_tx,
        ));

        segment_tx
            .send(VoiceSegment {
                guild_id: guild(),
                user_id: user(),
                samples: vec![1; 10],
                sample_rate: 16_000,
                channels: 1,
            })
            .expect("the runner should be listening");

        let transcript = tokio::time::timeout(Duration::from_secs(1), transcript_rx.recv())
            .await
            .expect("the transcript should arrive")
            .expect("the channel should stay open");

        assert_eq!(transcript.text, "10");
        assert_eq!(transcript.user_id, user());

        task.abort();
    }

    fn env_usize(name: &str, default: usize) -> usize {
        std::env::var(name)
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    }

    fn mib(bytes: usize) -> f64 {
        bytes as f64 / (1024.0 * 1024.0)
    }

    /// Measures the VAD buffers retained per active speaker.
    ///
    /// The default `maximum_segment` is 15 s, so a continuously speaking user
    /// oscillates between an empty buffer and ~480 KiB of PCM. This probe skips
    /// the first cycle and reports the steady-state average and peak.
    ///
    /// Run with:
    ///
    /// ```text
    /// LIGHTNING_VOICE_USERS=25 cargo test -p lightning --lib voice_memory_probe -- --ignored --exact --nocapture
    /// ```
    #[test]
    #[ignore = "manual memory probe; run with --ignored --exact --nocapture"]
    fn voice_memory_probe() {
        let users = env_usize("LIGHTNING_VOICE_USERS", 10).max(1);
        let seconds = env_usize("LIGHTNING_VOICE_SECONDS", 15).max(1);
        let config = SegmenterConfig::default();
        let warmup = config.maximum_segment.as_secs() as usize + 1;

        let mut segmenter = Segmenter::new(config);
        let speech = frame(320);
        let mut samples = Vec::new();
        let mut peak = 0_usize;

        for index in 0..(warmup + seconds) * 50 {
            for user_index in 0..users {
                segmenter.push(
                    guild(),
                    Id::new(100 + user_index as u64),
                    &speech,
                    16_000,
                    1,
                );
            }

            if index % 50 == 0 && index / 50 >= warmup {
                let bytes: usize = segmenter
                    .users
                    .values()
                    .map(|state| {
                        (state.buffer.capacity() + state.pre.capacity())
                            * std::mem::size_of::<i16>()
                    })
                    .sum();

                samples.push(bytes);
                peak = peak.max(bytes);
            }
        }

        let average = samples.iter().copied().sum::<usize>() / samples.len().max(1);
        let segment_bytes = config.maximum_segment.as_secs_f64() * 16_000.0 * 2.0;
        let broadcast_queue = (segment_bytes * 64.0) as usize;

        println!("voice_probe users={users} seconds={seconds}");
        println!(
            "vad_avg={:.2} MiB ({:.0} KiB/user)",
            mib(average),
            average as f64 / 1024.0 / users as f64
        );
        println!(
            "vad_peak={:.2} MiB ({:.0} KiB/user)",
            mib(peak),
            peak as f64 / 1024.0 / users as f64
        );
        println!(
            "broadcast_worst_case={:.1} MiB (64 queued segments of 15 s)",
            mib(broadcast_queue)
        );
    }
}
