//! `olo-voice`: what Olo does to every microphone's sound, frame by frame
//! (10 ms at 48 kHz), in real time:
//!
//! 1. **Echo cancellation** ([`echo`]): a fullband frequency-domain
//!    Kalman filter, told what the speakers play, then residual echo
//!    suppression from its own estimate of what it left. No delay of its
//!    own. (WebRTC's AEC3, measured here first, cancels linearly only
//!    below 8 kHz, takes ~10 s to converge on speech, adds 9 ms, and its
//!    suppressor chops the near voice when both talk.)
//! 2. **Noise suppression** runs DeepFilterNet3 with two frames of
//!    look-ahead (30 ms total) or its low-delay model without look-ahead
//!    (10 ms). Both apply the residual echo gains to the input spectrum.
//!    Voice limits peaks before analysis and again after synthesis.
//!    Neither limiter adds a frame of delay.
//! 3. **Level normalization**: WebRTC's AGC2 (Sonora): an adaptive
//!    digital gain steered by its neural voice detector, then a limiter.
//!
//! Each can be turned off ([`Settings`]). [`Voice::latency`] says what the
//! chain adds.

use std::time::{Duration, Instant};

pub mod echo;

use ndarray::{ArrayView2, ArrayViewMut2};

/// Samples a frame (10 ms at 48 kHz).
pub const FRAME: usize = 480;
pub const RATE: u32 = 48_000;

pub use olo_protocol::voice::{Mode, Model, Noise, Settings};

static MODEL: &[u8] = include_bytes!("../../../vendor/deep_filter/models/DeepFilterNet3_onnx.tar.gz");
/// DeepFilterNet3-LL (`Model::LowDelay`): no look-ahead. Its pages are read
/// only when it's chosen.
static MODEL_LOW_DELAY: &[u8] = include_bytes!("../../../vendor/deep_filter/models/DeepFilterNet3_ll_onnx.tar.gz");

/// The chain, for one microphone.
pub struct Voice {
    settings: Settings,
    echo: Option<echo::EchoCanceller>,
    noise: Option<df::tract::DfTract>,
    /// The STFT residual echo suppression works in when noise suppression
    /// (which has one) is off.
    spectral: Option<Box<Spectral>>,
    /// The model's look-ahead, in frames.
    lookahead: usize,
    level: Option<sonora::AudioProcessing>,
    input: PeakLimiter,
    synthesis: PeakLimiter,
    scratch: [f32; FRAME],
    /// What each stage does, counted when asked ([`Voice::measure`]).
    measured: Option<Box<Measured>>,
}

/// What one stage of the chain did over a stretch of sound: its time,
/// and the sound's energy going in and coming out.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stage {
    pub frames: u64,
    pub ns: u64,
    pub worst_ns: u64,
    /// Largest absolute sample entering this stage.
    pub peak_in: f32,
    pub energy_in: f64,
    pub energy_out: f64,
}

impl Stage {
    /// How much it turned the sound down (negative) or up, in dB.
    pub fn change_db(&self) -> f64 {
        if self.energy_in <= 1e-12 || self.energy_out <= 1e-12 { 0.0 } else { 10.0 * (self.energy_out / self.energy_in).log10() }
    }

    /// Its time a frame, on average.
    pub fn mean(&self) -> Duration {
        Duration::from_nanos(self.ns / self.frames.max(1))
    }

    fn count(&mut self, t: Instant, before: &[f32; FRAME], after: &[f32; FRAME]) {
        let ns = t.elapsed().as_nanos() as u64;
        self.frames += 1;
        self.ns += ns;
        self.worst_ns = self.worst_ns.max(ns);
        self.energy_in += energy(before);
        self.peak_in = before.iter().map(|x| x.abs()).fold(self.peak_in, f32::max);
        self.energy_out += energy(after);
    }
}

/// Each stage's figures ([`Voice::measure`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Measured {
    pub echo: Stage,
    pub noise: Stage,
    pub level: Stage,
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|v| (*v as f64) * (*v as f64)).sum()
}

/// What runs the chain's arithmetic on this computer: the processor's
/// vector instructions its kernels (tract's, the FFTs') pick at run time.
pub fn accelerated_by() -> String {
    #[cfg(target_arch = "aarch64")]
    {
        "NEON (aarch64)".into()
    }
    #[cfg(target_arch = "x86_64")]
    {
        // The GRUs' 8-bit products (`df::q8`) take AVX-VNNI where it's
        // there.
        let vnni = if df::q8::Kernel::best() == df::q8::Kernel::Vnni { ", AVX-VNNI" } else { "" };
        if std::arch::is_x86_feature_detected!("avx512f") {
            format!("AVX-512{vnni} (x86-64)")
        } else if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma") {
            format!("AVX2, FMA{vnni} (x86-64)")
        } else {
            "SSE (x86-64)".into()
        }
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        format!("no vector instructions ({})", std::env::consts::ARCH)
    }
}

/// The window [`spectrum`] looks at: 2048 samples, 43 ms.
pub const SPECTRUM_WINDOW: usize = 2048;
/// The lowest and highest frequencies [`spectrum`] gives, Hz.
pub const SPECTRUM_LOW: f32 = 60.0;
pub const SPECTRUM_HIGH: f32 = 16_000.0;

/// How loud a voice comes in: a microphone's active speech level, in dB
/// of full scale, so a quiet one can be boosted by what it lacks
/// (`olo_protocol::voice::suggested_boost`). The mean power of the frames
/// someone speaks in, over the last three seconds of speech, as speech
/// levels are stated (ITU-T P.56, whose nominal level is -26 dB): a
/// frame is speech when it's well above the microphone's noise floor
/// (12 dB, and above -70 dB), and counts when it's within
/// [`ACTIVE_BELOW_DB`] of the mean of those (the tails and breaths
/// between words don't). None until two seconds of speech were heard.
/// The floor follows the quiet down at once and rises a dB a second, so a
/// long stretch of talk doesn't become the floor.
///
/// A microphone 20 dB quieter reads 20 dB lower. (The mean of the frames'
/// levels in dB, the first measure, read 13: its fixed gate dropped the
/// quiet one's soft frames, and the mean of what was left stood higher.
/// Played into a private sound server, 2026-11-16.)
#[derive(Debug, Clone)]
pub struct SpeechLevel {
    floor: Option<f32>,
    /// The powers of the last speech frames (a ring).
    recent: [f32; SPEECH_KEPT],
    at: usize,
    frames: u32,
}

/// Three seconds of speech frames kept, two heard before a level is said.
const SPEECH_KEPT: usize = 300;
const SPEECH_HEARD: u32 = 200;
/// A speech frame counts toward the level when it's within this of the
/// mean power of the speech frames kept (P.56's activity threshold is
/// 15.9 dB under the level).
pub const ACTIVE_BELOW_DB: f32 = 15.0;

impl Default for SpeechLevel {
    fn default() -> SpeechLevel {
        SpeechLevel { floor: None, recent: [0.0; SPEECH_KEPT], at: 0, frames: 0 }
    }
}

impl SpeechLevel {
    /// One 10 ms frame (`FRAME` samples) as it came from the microphone.
    pub fn add(&mut self, frame: &[f32]) {
        let power = frame.iter().map(|&x| sample(x).powi(2)).sum::<f32>() / frame.len().max(1) as f32;
        let db = 10.0 * power.max(1e-12).log10();
        let floor = match self.floor {
            Some(f) if db >= f => f + 0.01,
            _ => db,
        };
        self.floor = Some(floor);
        if db > -70.0 && db > floor + 12.0 {
            self.recent[self.at] = power;
            self.at = (self.at + 1) % SPEECH_KEPT;
            self.frames = self.frames.saturating_add(1);
        }
    }

    /// The voice's active speech level (dB of full scale), once two
    /// seconds of speech were heard.
    pub fn speech_db(&self) -> Option<f32> {
        if self.frames < SPEECH_HEARD {
            return None;
        }
        let kept = &self.recent[..(self.frames as usize).min(SPEECH_KEPT)];
        let mean = kept.iter().sum::<f32>() / kept.len() as f32;
        let gate = mean * 10f32.powf(-ACTIVE_BELOW_DB / 10.0);
        let (sum, n) = kept.iter().filter(|p| **p >= gate).fold((0.0f32, 0u32), |(s, n), p| (s + p, n + 1));
        Some(10.0 * (sum / n.max(1) as f32).max(1e-12).log10())
    }
}

/// Reject corrupt float samples before they can enter the FFT or the echo
/// history. Leave ample headroom for a hot source and 30 dB of boost. The
/// echo filter multiplies spectral powers, so finite f32 alone isn't enough.
fn sample(x: f32) -> f32 {
    if x.abs() <= 65_536.0 { x } else { 0.0 }
}

/// Limit peaks within the frame already in hand and recover gradually
/// across frames. Each stage remembers its own gain.
struct PeakLimiter {
    gain: f32,
    hold: u8,
}

impl PeakLimiter {
    const UNITY: Self = Self { gain: 1.0, hold: 0 };

    fn apply(&mut self, frame: &mut [f32; FRAME]) {
        // Bend the peak gently towards full scale. Use one target gain
        // for the crest so neighbouring samples keep their proportions.
        const KNEE: f32 = 0.99;
        const ROOM: f32 = 0.999 - KNEE;
        let peak = frame.iter().map(|x| x.abs()).fold(0.0, f32::max);
        let before = self.gain;
        if peak <= KNEE && before == 1.0 {
            return;
        }
        let excess = (peak - KNEE).max(0.0);
        let ceiling = KNEE + ROOM * excess / (ROOM + excess);
        let target = ceiling / peak.max(KNEE);
        if target <= before {
            self.gain = target;
            self.hold = 2;
            if target < before {
                Self::attack(frame, before, target, ceiling);
                return;
            }
        } else if self.hold > 0 {
            self.hold -= 1;
        } else {
            // At most half a dB per 10 ms, and never above the requested gain.
            self.gain = (before * 1.059254).min(target);
        }
        let step = (self.gain - before) / FRAME as f32;
        for (i, x) in frame.iter_mut().enumerate() {
            *x *= before + step * (i + 1) as f32;
        }
    }

    fn attack(frame: &mut [f32; FRAME], before: f32, target: f32, ceiling: f32) {
        // Reach the new gain before the first loud sample. If it
        // comes in the first millisecond, a jump straight to the
        // frame's peak reduction can cut a rising syllable in two.
        // Ramp the divisor up as slowly as every sample allows.
        const ATTACK: usize = FRAME / 10;
        let first = frame.iter().position(|x| x.abs() * before >= ceiling).unwrap_or(FRAME);
        let start = before.recip();
        let end = target.recip();
        let mut step = (end - start) / first.max(ATTACK) as f32;
        if first < ATTACK {
            for (i, x) in frame[..ATTACK].iter().enumerate() {
                step = step.max((x.abs() / ceiling - start) / (i + 1) as f32);
            }
        }
        for (i, x) in frame.iter_mut().enumerate() {
            *x /= (start + step * (i + 1) as f32).min(end);
        }
    }
}

/// The level in each of `bands` bands from [`SPECTRUM_LOW`] to
/// [`SPECTRUM_HIGH`], spaced evenly in log frequency (as hearing goes), of
/// the last [`SPECTRUM_WINDOW`] samples of `x` (48 kHz; fewer: what there
/// is): dB, a full-scale sine reading 0, through a Hann window. For a live
/// view of what the chain does (Preferences ▸ Sound ▸ Voice Processing ▸
/// Try It): under 40 µs a call (`a_spectrum_finds_a_tone`).
pub fn spectrum(x: &[f32], bands: usize) -> Vec<f32> {
    use std::cell::RefCell;
    thread_local! {
        static FFT: RefCell<Option<(std::sync::Arc<dyn realfft::RealToComplex<f32>>, Vec<f32>, Vec<realfft::num_complex::Complex32>, Vec<f32>)>> = const { RefCell::new(None) };
    }
    const N: usize = SPECTRUM_WINDOW;
    FFT.with(|cell| {
        let mut cell = cell.borrow_mut();
        let (fft, input, output, window) = cell.get_or_insert_with(|| {
            let fft = realfft::RealFftPlanner::<f32>::new().plan_fft_forward(N);
            let (input, output) = (fft.make_input_vec(), fft.make_output_vec());
            let window = (0..N).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos()).collect();
            (fft, input, output, window)
        });
        let tail = &x[x.len().saturating_sub(N)..];
        input.fill(0.0);
        let at = N - tail.len();
        for (i, v) in tail.iter().enumerate() {
            input[at + i] = v * window[at + i];
        }
        let _ = fft.process(input, output);
        // A full-scale sine through the window peaks at N/4 in its bin.
        let full = (N as f32 / 4.0).powi(2);
        let hz_per_bin = RATE as f32 / N as f32;
        let ratio = (SPECTRUM_HIGH / SPECTRUM_LOW).powf(1.0 / bands.max(1) as f32);
        (0..bands)
            .map(|b| {
                let (lo, hi) = (SPECTRUM_LOW * ratio.powi(b as i32), SPECTRUM_LOW * ratio.powi(b as i32 + 1));
                let (from, to) = ((lo / hz_per_bin).round() as usize, ((hi / hz_per_bin).round() as usize).max((lo / hz_per_bin).round() as usize + 1));
                let bins = &output[from.min(output.len() - 1)..to.min(output.len())];
                let power = bins.iter().map(|c| c.norm_sqr()).fold(0.0f32, f32::max);
                (10.0 * (power / full).max(1e-12).log10()).max(-120.0)
            })
            .collect()
    })
}

/// A recording put through the chain with some settings, at its own pace
/// ([`trial`]).
#[derive(Debug, Clone)]
pub struct Trial {
    pub settings: Settings,
    /// What came out, lined up with what went in (the chain's delay taken
    /// off).
    pub out: Vec<f32>,
    /// What the chain delays the sound by (its look-ahead).
    pub latency: Duration,
    /// Its time a frame: the median and the worst.
    pub frame_median: Duration,
    pub frame_worst: Duration,
    pub measured: Measured,
}

/// `input` (48 kHz mono) through the chain with `settings`, frame by
/// frame as the live service does, timed, after a boost by `gain` (1:
/// none). Echo cancellation is left off: a recording has no speakers'
/// sound beside it to take out.
pub fn trial(settings: Settings, gain: f32, input: &[f32]) -> Result<Trial, String> {
    let settings = Settings { enabled: true, echo_cancellation: false, ..settings };
    let mut voice = Voice::new(settings)?;
    voice.measure();
    let delay = voice.latency_samples();
    let frames = input.len().div_ceil(FRAME) + delay.div_ceil(FRAME);
    let mut out = Vec::with_capacity(frames * FRAME);
    let mut times = Vec::with_capacity(frames);
    let (mut frame, mut processed) = ([0.0f32; FRAME], [0.0f32; FRAME]);
    for i in 0..frames {
        let from = (i * FRAME).min(input.len());
        let to = ((i + 1) * FRAME).min(input.len());
        frame.fill(0.0);
        frame[..to - from].copy_from_slice(&input[from..to]);
        let t = Instant::now();
        voice.capture_with_gain(&frame, gain, &mut processed);
        times.push(t.elapsed());
        out.extend_from_slice(&processed);
    }
    let out: Vec<f32> = out.into_iter().skip(delay).take(input.len()).collect();
    times.sort();
    let measured = voice.measured().copied().unwrap_or_default();
    Ok(Trial { settings, out, latency: voice.latency(), frame_median: times.get(times.len() / 2).copied().unwrap_or_default(), frame_worst: times.last().copied().unwrap_or_default(), measured })
}

impl std::fmt::Debug for Voice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Voice").field("settings", &self.settings).finish()
    }
}

fn stream() -> sonora::StreamConfig {
    sonora::StreamConfig::new(RATE, 1)
}

impl Voice {
    /// Set up the chain (loading a model takes a moment: off the
    /// real-time thread).
    pub fn new(settings: Settings) -> Result<Voice, String> {
        Voice::with_model(
            settings,
            match settings.model {
                Model::DeepFilterNet3 => MODEL,
                Model::LowDelay => MODEL_LOW_DELAY,
            },
        )
    }

    /// [`Voice::new`], noise suppressed by the DeepFilterNet model `model`
    /// (its exported tarball) whatever the settings say.
    pub fn with_model(settings: Settings, model: &[u8]) -> Result<Voice, String> {
        let on = settings.enabled;
        let echo = (on && settings.echo_cancellation).then(echo::EchoCanceller::new);
        let (noise, lookahead) = if on && settings.noise != Noise::Off {
            let params = df::tract::DfParams::from_bytes(model).map_err(|e| e.to_string())?;
            // Frames of noise alone (under -10 dB local SNR) are taken down
            // to the limit; otherwise both decoders always run (35 is the
            // model's own SNR ceiling). The library's defaults skip the deep
            // filter above 20 dB, leaving the low band to the ERB mask,
            // which isn't trained for it: with look-ahead, that chops the
            // voice wherever it is clean.
            let runtime = df::tract::RuntimeParams::default_with_ch(1).with_atten_lim(settings.noise.limit_db()).with_thresholds(-10.0, 35.0, 35.0);
            let d = df::tract::DfTract::new(params, &runtime).map_err(|e| e.to_string())?;
            let la = d.lookahead;
            (Some(d), la)
        } else {
            (None, 0)
        };
        let level = (on && settings.normalize).then(|| {
            let config = sonora::Config {
                gain_controller2: Some(sonora::config::GainController2 {
                    // Loud talkers brought down as well as quiet ones up.
                    adaptive_digital: Some(sonora::config::AdaptiveDigital {
                        max_attenuation_db: 20.0,
                        // From where it is, not 15 dB up (WebRTC's, for quiet
                        // laptop microphones): the first words of a loud one
                        // came out at -3 dBFS.
                        initial_gain_db: 0.0,
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            };
            sonora::AudioProcessing::builder().config(config).capture_config(stream()).render_config(stream()).build()
        });
        let spectral = (echo.is_some() && noise.is_none()).then(|| Box::new(Spectral::new()));
        Ok(Voice { settings, echo, noise, spectral, lookahead, level, input: PeakLimiter::UNITY, synthesis: PeakLimiter::UNITY, scratch: [0.0; FRAME], measured: None })
    }

    pub fn settings(&self) -> Settings {
        self.settings
    }

    /// Count what each stage does from now (time, peak input and energy
    /// in and out): for trying settings out ([`trial`]); the live path doesn't.
    pub fn measure(&mut self) {
        self.measured = Some(Box::default());
    }

    pub fn measured(&self) -> Option<&Measured> {
        self.measured.as_deref()
    }

    /// What the chain delays the sound by, in samples: the STFT's window (a
    /// frame beyond the frame) and the noise model's look-ahead.
    pub fn latency_samples(&self) -> usize {
        if self.noise.is_some() || self.spectral.is_some() { FRAME * (1 + self.lookahead) } else { 0 }
    }

    /// [`Voice::latency_samples`] as a time.
    pub fn latency(&self) -> Duration {
        Duration::from_secs_f64(self.latency_samples() as f64 / RATE as f64)
    }

    /// What the speakers are playing (for echo cancellation), a frame.
    pub fn render(&mut self, frame: &[f32; FRAME]) {
        if let Some(e) = &mut self.echo {
            e.render(&frame.map(sample));
        }
    }

    /// Start a recording or change microphones without carrying over
    /// the gain reduction from an earlier peak.
    pub fn reset_peak_limits(&mut self) {
        self.input = PeakLimiter::UNITY;
        self.synthesis = PeakLimiter::UNITY;
    }

    /// The microphone's frame, processed into `out`.
    pub fn capture(&mut self, frame: &[f32; FRAME], out: &mut [f32; FRAME]) {
        self.capture_with_gain(frame, 1.0, out);
    }

    /// Apply the microphone's boost in float. Keep the echo canceller
    /// linear, even when the microphone or the prediction exceeds full scale.
    pub fn capture_with_gain(&mut self, frame: &[f32; FRAME], gain: f32, out: &mut [f32; FRAME]) {
        // (Counted only when asked: a branch a stage otherwise.)
        let counting = self.measured.is_some();
        let start = || counting.then(Instant::now);
        let mic = frame.map(|x| sample(x * gain));
        if let Some(e) = &mut self.echo {
            let t = start();
            e.cancel(&mic, out);
            if let (Some(t), Some(m)) = (t, &mut self.measured) {
                m.echo.count(t, &mic, out);
            }
        } else {
            out.copy_from_slice(&mic);
        }
        self.input.apply(out);
        let gains = self.echo.as_ref().map(|e| &e.gains()[..]);
        let t = start();
        let denoised = self.noise.is_some();
        if let Some(d) = &mut self.noise {
            self.scratch.copy_from_slice(out);
            let noisy = ArrayView2::from_shape((1, FRAME), &self.scratch[..]).expect("a frame");
            let enhanced = ArrayViewMut2::from_shape((1, FRAME), &mut out[..]).expect("a frame");
            if d.process_with_gains(noisy, enhanced, gains).is_err() {
                out.copy_from_slice(&self.scratch);
            }
        } else if let (Some(s), Some(g)) = (&mut self.spectral, gains) {
            self.scratch.copy_from_slice(out);
            s.apply(&self.scratch, g, out);
        }
        if denoised && let (Some(t), Some(m)) = (t, &mut self.measured) {
            m.noise.count(t, &self.scratch, out);
        }
        // Synthesis can overshoot. Sonora clips on input, before its
        // own limiter. With normalization off the recorder gets this directly.
        if denoised || self.spectral.is_some() {
            self.synthesis.apply(out);
        }
        if let Some(l) = &mut self.level {
            let t = start();
            self.scratch.copy_from_slice(out);
            if l.process_capture_f32(&[&self.scratch], &mut [&mut out[..]]).is_err() {
                out.copy_from_slice(&self.scratch);
            }
            if let (Some(t), Some(m)) = (t, &mut self.measured) {
                m.level.count(t, &self.scratch, out);
            }
        }
    }
}

/// An STFT the same as DeepFilterNet's (960-point Vorbis window, 480 hop),
/// to apply residual echo gains in when noise suppression is off.
struct Spectral {
    state: df::DFState,
    spectrum: Vec<df::Complex32>,
}

impl Spectral {
    fn new() -> Spectral {
        Spectral { state: df::DFState::new(RATE as usize, 2 * FRAME, FRAME, 32, 2), spectrum: vec![df::Complex32::default(); echo::BINS] }
    }

    fn apply(&mut self, input: &[f32; FRAME], gains: &[f32], out: &mut [f32; FRAME]) {
        self.state.analysis(input, &mut self.spectrum);
        for (x, g) in self.spectrum.iter_mut().zip(gains) {
            *x *= *g;
        }
        self.state.synthesis(&mut self.spectrum, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A voice at -40 dB over a room's hush at -65 is measured at -40,
    /// once two seconds of it were heard; the hush alone is no voice.
    #[test]
    fn a_voice_is_measured_over_the_hush() {
        let tone = |db: f32, k: usize| -> [f32; FRAME] {
            let amp = 10f32.powf(db / 20.0) * std::f32::consts::SQRT_2;
            std::array::from_fn(|i| amp * (2.0 * std::f32::consts::PI * 220.0 * (k * FRAME + i) as f32 / RATE as f32).sin())
        };
        let mut level = SpeechLevel::default();
        for k in 0..300 {
            level.add(&tone(-65.0, k));
        }
        assert_eq!(level.speech_db(), None, "the hush is no voice");
        // Speech in bursts (half a second on, a quarter off), 4 s of it.
        for k in 0..600 {
            level.add(&tone(if k % 75 < 50 { -40.0 } else { -65.0 }, k));
            if k == 150 {
                assert_eq!(level.speech_db(), None, "not yet two seconds of it");
            }
        }
        let got = level.speech_db().expect("measured");
        assert!((got + 40.0).abs() < 0.5, "{got}");
    }

    /// A voice of loud and soft frames, with tails far under both: the
    /// tails don't count, and the same voice 20 dB quieter reads 20 dB
    /// lower (the first measure read 13).
    #[test]
    fn a_quieter_voice_reads_as_much_lower() {
        let heard = |down: f32| {
            let mut level = SpeechLevel::default();
            for k in 0..600usize {
                // Loud, soft, loud, a tail: -20, -30, -20, -55 dB.
                let db = [-20.0f32, -30.0, -20.0, -55.0][k % 4] - down;
                let amp = 10f32.powf(db / 20.0) * std::f32::consts::SQRT_2;
                let frame: [f32; FRAME] = std::array::from_fn(|i| amp * (2.0 * std::f32::consts::PI * 220.0 * (k * FRAME + i) as f32 / RATE as f32).sin());
                level.add(&frame);
            }
            level.speech_db().expect("measured")
        };
        let (as_it_is, quieter) = (heard(0.0), heard(20.0));
        // The mean power of the loud and soft frames (two at -20 to one
        // at -30), the tails left out: -21.6 dB.
        assert!((as_it_is + 21.6).abs() < 0.3, "{as_it_is}");
        assert!((as_it_is - quieter - 20.0).abs() < 0.1, "{as_it_is} and {quieter}");
    }

    /// What measuring and boosting a frame cost (`--ignored --nocapture`,
    /// release): the sound thread does both for every 10 ms frame while
    /// something records.
    #[test]
    #[ignore]
    fn speech_level_cost() {
        // (Three frames of a voice, one of the room's hush.)
        let frames: Vec<[f32; FRAME]> =
            (0..1000usize).map(|k| std::array::from_fn(|i| if k % 4 == 3 { 0.0005 } else { 0.05 } * (2.0 * std::f32::consts::PI * 220.0 * (k * FRAME + i) as f32 / RATE as f32).sin())).collect();
        let mut level = SpeechLevel::default();
        let t = Instant::now();
        let mut said = 0.0f32;
        for _ in 0..100 {
            for f in &frames {
                level.add(std::hint::black_box(f));
                said += level.speech_db().unwrap_or(0.0);
            }
        }
        let measure = t.elapsed().as_nanos() as f64 / 100_000.0;
        let t = Instant::now();
        let mut sum = 0.0f32;
        let mut voice = Voice::new(Settings { echo_cancellation: false, normalize: false, noise: Noise::Off, ..Settings::default() }).unwrap();
        let mut out = [0.0; FRAME];
        for _ in 0..100 {
            for f in &frames {
                voice.capture_with_gain(std::hint::black_box(f), 7.94, &mut out);
                sum += out[17];
            }
        }
        let boost = t.elapsed().as_nanos() as f64 / 100_000.0;
        eprintln!("a 10 ms frame: {measure:.0} ns measured and its level said, {boost:.0} ns boosted ({said} {sum})");
    }

    /// A loud syllable crosses a frame boundary on a quiet microphone.
    /// Keep both sides of the crest in proportion, then recover between
    /// syllables without a step at each new frame.
    #[test]
    fn a_boost_keeps_the_shape_of_a_loud_crest() {
        let settings = Settings { noise: Noise::Off, normalize: false, ..Settings::default() };
        let mut quiet = vec![0.01; 60 * FRAME];
        let edge = 2 * FRAME;
        quiet[edge - 2..edge + 2].copy_from_slice(&[0.25, 0.5, -0.5, -0.25]);
        let out = trial(settings, 10.0, &quiet).unwrap().out;
        assert_eq!(out[0], quiet[0] * 10.0);
        let peak = out[edge - 1];
        assert!((0.95..1.0).contains(&peak), "{peak}");
        for (x, y) in quiet[edge - 2..edge + 2].iter().zip(&out[edge - 2..edge + 2]) {
            assert!((y - x * peak / 0.5).abs() < 1e-5, "{y} for {x} at peak {peak}");
        }
        let recovery = &out[edge + 2..];
        assert!(recovery.windows(2).all(|w| (0.0..0.0001).contains(&(w[1] - w[0]))));
        assert_eq!(*out.last().unwrap(), quiet[0] * 10.0);
    }

    /// A syllable starts at the end of a frame. The next frame starts
    /// at full scale and reaches its peak a millisecond later.
    #[test]
    fn a_rising_voice_does_not_step_down_at_the_frame_boundary() {
        let settings = Settings { noise: Noise::Off, normalize: false, ..Settings::default() };
        let mut mic = [0.0; 2 * FRAME];
        for (i, x) in mic[FRAME - 16..FRAME + 48].iter_mut().enumerate() {
            *x = i as f32 / 160.0;
        }
        let out = trial(settings, 10.0, &mic).unwrap().out;
        let rise = &out[FRAME - 16..FRAME + 48];
        let step = rise.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        eprintln!("largest step in the rise {step}");
        assert!(step <= 1.0 / 16.0 + 1e-5);
        assert!(rise.iter().all(|v| (0.0..1.0).contains(v)));
    }

    /// A broken sample on either stream must not poison the echo filter.
    #[test]
    fn bad_samples_do_not_spoil_the_next_words() {
        let settings = Settings { noise: Noise::Off, normalize: false, ..Settings::default() };
        for speakers in [false, true] {
            let mut voice = Voice::new(settings).unwrap();
            let mut out = [0.0; FRAME];
            let mut broken = [0.0; FRAME];
            broken[..4].copy_from_slice(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX]);
            if speakers {
                voice.render(&broken);
            }
            voice.capture(if speakers { &[0.0; FRAME] } else { &broken }, &mut out);
            for _ in 0..3 {
                voice.capture(&[0.1; FRAME], &mut out);
                assert!(out.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
            }
            assert!((out[FRAME / 2] - 0.1).abs() < 1e-4);
        }
    }

    /// A voice-like tone that comes and goes, in steady noise.
    fn sample(seconds: f32) -> Vec<f32> {
        let n = (RATE as f32 * seconds) as usize;
        let mut seed = 12345u32;
        (0..n)
            .map(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5;
                let t = i as f32 / RATE as f32;
                let voiced = if (t * 2.0).fract() < 0.5 { 0.2 * ((2.0 * std::f32::consts::PI * 220.0 * t).sin() + 0.5 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()) } else { 0.0 };
                voiced + 0.05 * noise
            })
            .collect()
    }

    /// A trial says what each stage did, and what comes out lines up with
    /// what went in.
    #[test]
    fn a_spectrum_finds_a_tone() {
        let tone = |hz: f32, amp: f32| (0..4800).map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin()).collect::<Vec<f32>>();
        let bands = 48;
        let s = spectrum(&tone(1000.0, 1.0), bands);
        let loudest = (0..bands).max_by(|a, b| s[*a].total_cmp(&s[*b])).unwrap();
        let ratio = (SPECTRUM_HIGH / SPECTRUM_LOW).powf(1.0 / bands as f32);
        let (lo, hi) = (SPECTRUM_LOW * ratio.powi(loudest as i32), SPECTRUM_LOW * ratio.powi(loudest as i32 + 1));
        assert!((lo..hi).contains(&1000.0), "{lo}..{hi}");
        // Full scale reads about 0 dB; 20 dB down, 20 dB less.
        assert!(s[loudest].abs() < 1.5, "{}", s[loudest]);
        let quiet = spectrum(&tone(1000.0, 0.1), bands);
        assert!((s[loudest] - quiet[loudest] - 20.0).abs() < 0.5);
        // Far from it, far down; silence at the floor.
        assert!(s[0] < -60.0 && s[bands - 1] < -60.0, "{s:?}");
        assert!(spectrum(&[0.0; 100], bands).iter().all(|v| *v <= -119.0));
        let t = std::time::Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(spectrum(&tone(500.0, 0.5), bands));
        }
        eprintln!("spectrum: {:.1} µs a call", t.elapsed().as_secs_f64() * 1e6 / 1000.0);
    }

    #[test]
    fn a_trial_measures_each_stage() {
        let input = sample(3.0);
        let off = trial(Settings { noise: Noise::Off, normalize: false, ..Settings::default() }, 1.0, &input).unwrap();
        assert_eq!(off.out.len(), input.len());
        assert_eq!(off.latency, Duration::ZERO);
        assert!(off.out.iter().zip(&input).all(|(a, b)| (a - b).abs() < 1e-6), "nothing on: the sound as it was");
        let strong = trial(Settings { noise: Noise::Strong, normalize: false, ..Settings::default() }, 1.0, &input).unwrap();
        assert_eq!(strong.out.len(), input.len());
        assert_eq!(strong.latency, Duration::from_millis(30));
        assert!(strong.measured.noise.frames > 0 && strong.measured.noise.change_db() < 0.0, "{:?}", strong.measured.noise);
        assert!(strong.frame_worst >= strong.frame_median && strong.frame_median > Duration::ZERO);
        // Lined up: the tone where it was (it sounds a quarter second in
        // every half), against the noise alone after it.
        let e = |x: &[f32], from: f32, to: f32| energy(&x[(from * RATE as f32) as usize..(to * RATE as f32) as usize]);
        assert!(e(&strong.out, 1.02, 1.23) > 4.0 * e(&strong.out, 1.27, 1.48));
        // The noise alone: taken well down.
        assert!(e(&strong.out, 1.27, 1.48) < 0.25 * e(&input, 1.27, 1.48), "{} {}", e(&strong.out, 1.27, 1.48), e(&input, 1.27, 1.48));
        assert!(!accelerated_by().is_empty());
    }

    /// Counts the heap's allocations, each thread its own (other tests
    /// run beside: `allocations_a_frame`).
    struct Counting;
    thread_local! {
        static ALLOCATIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }
    fn counted() -> u64 {
        ALLOCATIONS.with(|a| a.get())
    }
    unsafe impl std::alloc::GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
            let _ = ALLOCATIONS.try_with(|a| a.set(a.get() + 1));
            unsafe { std::alloc::System.alloc(l) }
        }
        unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
            unsafe { std::alloc::System.dealloc(p, l) }
        }
        unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, n: usize) -> *mut u8 {
            let _ = ALLOCATIONS.try_with(|a| a.set(a.get() + 1));
            unsafe { std::alloc::System.realloc(p, l, n) }
        }
    }
    #[global_allocator]
    static COUNTING: Counting = Counting;

    /// The heap's allocations a frame on the live path, every stage on
    /// (`cargo test --release -p olo-voice allocations_a_frame -- --ignored
    /// --nocapture`).
    #[test]
    #[ignore]
    fn allocations_a_frame() {
        for (what, settings) in [
            ("all", Settings { enabled: true, echo_cancellation: true, ..Settings::default() }),
            ("echo", Settings { enabled: true, echo_cancellation: true, noise: Noise::Off, normalize: false, ..Settings::default() }),
            ("noise", Settings { enabled: true, echo_cancellation: false, normalize: false, ..Settings::default() }),
            ("level", Settings { enabled: true, echo_cancellation: false, noise: Noise::Off, ..Settings::default() }),
        ] {
            allocations_with(what, settings);
        }
    }

    fn allocations_with(what: &str, settings: Settings) {
        let input = sample(5.0);
        let mut v = Voice::new(settings).unwrap();
        let (mut f, mut o) = ([0.0f32; FRAME], [0.0f32; FRAME]);
        let far = [0.01f32; FRAME];
        // (Warmed up first: what's made once.)
        for chunk in input.chunks_exact(FRAME).take(50) {
            f.copy_from_slice(chunk);
            v.render(&far);
            v.capture(&f, &mut o);
        }
        let before = counted();
        let mut frames = 0;
        for chunk in input.chunks_exact(FRAME).skip(50) {
            f.copy_from_slice(chunk);
            v.render(&far);
            v.capture(&f, &mut o);
            frames += 1;
        }
        let n = counted() - before;
        eprintln!("{what}: {:.1} allocations a frame ({n} in {frames})", n as f64 / frames as f64);
    }

    /// The live path's time a frame, not measuring (`cargo test --release
    /// -p olo-voice live_frame_time -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn live_frame_time() {
        let input = sample(20.0);
        let mut v = Voice::new(Settings { enabled: true, echo_cancellation: false, ..Settings::default() }).unwrap();
        let (mut f, mut o) = ([0.0f32; FRAME], [0.0f32; FRAME]);
        let mut times = Vec::new();
        for chunk in input.chunks_exact(FRAME) {
            f.copy_from_slice(chunk);
            let t = Instant::now();
            v.capture(&f, &mut o);
            times.push(t.elapsed());
        }
        times.sort();
        eprintln!("live frame: median {:?}, 99th {:?}", times[times.len() / 2], times[times.len() * 99 / 100]);
        // As live: a frame every 10 ms, the processor idle between.
        let mut v = Voice::new(Settings { enabled: true, echo_cancellation: false, ..Settings::default() }).unwrap();
        let mut times = Vec::new();
        let start = Instant::now();
        for (i, chunk) in input.chunks_exact(FRAME).take(300).enumerate() {
            let due = start + Duration::from_millis(10 * i as u64);
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            f.copy_from_slice(chunk);
            let t = Instant::now();
            v.capture(&f, &mut o);
            times.push(t.elapsed());
        }
        times.sort();
        eprintln!("paced frame (every 10 ms): median {:?}, 99th {:?}, worst {:?}", times[times.len() / 2], times[times.len() * 99 / 100], times[times.len() - 1]);
        // Each stage's share (measured, echo cancellation on too).
        let mut v = Voice::new(Settings { enabled: true, echo_cancellation: true, ..Settings::default() }).unwrap();
        v.measure();
        let silence = [0.0f32; FRAME];
        for chunk in input.chunks_exact(FRAME) {
            f.copy_from_slice(chunk);
            v.render(&silence);
            v.capture(&f, &mut o);
        }
        let m = v.measured().unwrap();
        let per = |s: &Stage| s.ns as f64 / s.frames.max(1) as f64 / 1000.0;
        eprintln!("a frame: echo {:.0} µs, noise {:.0} µs, level {:.0} µs ({})", per(&m.echo), per(&m.noise), per(&m.level), accelerated_by());
    }
}
