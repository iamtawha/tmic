//! Zero-allocation real-time DSP engine (Thread 2).
//!
//! Processing order:
//! 1. Noise Gate
//! 2. AI Noise Cancellation (`nnnoiseless` RNNoise, 480-sample / 10 ms frames)
//! 3. AGC & Dynamic Range Compressor + Safety Limiter
//! 4. Voice Clarity & EQ (80 Hz HPF + 3-band EQ presets)

use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

use nnnoiseless::DenoiseState;

use crate::protocol::{FRAME_SAMPLES_10MS, SAMPLE_RATE};

const RNNOISE_SCALE: f32 = 32_767.0;
const INV_RNNOISE_SCALE: f32 = 1.0 / 32_767.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EqPreset {
    Neutral = 0,
    MeetingClarity = 1,
    PodcastWarmth = 2,
    DiscordClean = 3,
}

impl EqPreset {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::MeetingClarity,
            2 => Self::PodcastWarmth,
            3 => Self::DiscordClean,
            _ => Self::Neutral,
        }
    }

    /// Returns `(low_db, mid_db, high_db)` shelf/peaking gains.
    const fn gains_db(self) -> (f32, f32, f32) {
        match self {
            Self::Neutral => (0.0, 0.0, 0.0),
            Self::MeetingClarity => (-3.0, 3.5, 4.0),
            Self::PodcastWarmth => (3.0, 1.0, 2.0),
            Self::DiscordClean => (-4.0, 2.5, 3.0),
        }
    }
}

/// Lock-free DSP configuration shared between Thread 3 (CLI/UI) and Thread 2 (Audio).
#[derive(Debug)]
pub struct DspConfig {
    pub muted: AtomicBool,
    pub bypass: AtomicBool,
    pub gate_enabled: AtomicBool,
    pub gate_threshold_db_bits: AtomicU32,
    pub denoise_enabled: AtomicBool,
    pub agc_enabled: AtomicBool,
    pub eq_enabled: AtomicBool,
    pub eq_preset: AtomicU8,
}

impl Default for DspConfig {
    fn default() -> Self {
        Self {
            muted: AtomicBool::new(false),
            bypass: AtomicBool::new(false),
            gate_enabled: AtomicBool::new(true),
            gate_threshold_db_bits: AtomicU32::new((-48.0_f32).to_bits()),
            denoise_enabled: AtomicBool::new(true),
            agc_enabled: AtomicBool::new(true),
            eq_enabled: AtomicBool::new(true),
            eq_preset: AtomicU8::new(EqPreset::DiscordClean as u8),
        }
    }
}

impl DspConfig {
    pub fn gate_threshold_db(&self) -> f32 {
        f32::from_bits(self.gate_threshold_db_bits.load(Ordering::Relaxed))
    }

    pub fn set_gate_threshold_db(&self, db: f32) {
        self.gate_threshold_db_bits
            .store(db.clamp(-80.0, -10.0).to_bits(), Ordering::Relaxed);
    }

    pub fn eq_preset(&self) -> EqPreset {
        EqPreset::from_u8(self.eq_preset.load(Ordering::Relaxed))
    }

    pub fn set_eq_preset(&self, preset: EqPreset) {
        self.eq_preset.store(preset as u8, Ordering::Relaxed);
    }
}

/// Simple attack/release Noise Gate with smooth gain transitions.
struct NoiseGate {
    envelope: f32,
    gain: f32,
    attack_coeff: f32,
    release_coeff: f32,
}

impl NoiseGate {
    fn new(sample_rate: f32) -> Self {
        // ~2 ms attack, ~80 ms release
        Self {
            envelope: 0.0,
            gain: 0.0,
            attack_coeff: (-1.0 / (0.002 * sample_rate)).exp(),
            release_coeff: (-1.0 / (0.080 * sample_rate)).exp(),
        }
    }

    #[inline]
    fn process_block(&mut self, samples: &mut [f32], threshold_db: f32) {
        let open_thresh = db_to_linear(threshold_db);
        let close_thresh = db_to_linear(threshold_db - 4.0); // 4 dB hysteresis

        for s in samples.iter_mut() {
            let level = s.abs();
            let env_coeff = if level > self.envelope {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.envelope = env_coeff * self.envelope + (1.0 - env_coeff) * level;

            let target_gain = if self.envelope >= open_thresh {
                1.0
            } else if self.envelope <= close_thresh {
                0.0
            } else {
                self.gain
            };

            let g_coeff = if target_gain > self.gain {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.gain = g_coeff * self.gain + (1.0 - g_coeff) * target_gain;
            *s *= self.gain;
        }
    }
}

/// RMS-based AGC + soft-knee compressor + hard safety limiter.
struct AgcCompressor {
    rms_env: f32,
    current_gain: f32,
    attack_coeff: f32,
    release_coeff: f32,
}

impl AgcCompressor {
    fn new(sample_rate: f32) -> Self {
        Self {
            rms_env: 0.0,
            current_gain: 1.0,
            attack_coeff: (-1.0 / (0.015 * sample_rate)).exp(),
            release_coeff: (-1.0 / (0.250 * sample_rate)).exp(),
        }
    }

    #[inline]
    fn process_block(&mut self, samples: &mut [f32]) {
        const TARGET_RMS: f32 = 0.14; // ~ -17 dBFS speech target
        const MIN_SPEECH_RMS: f32 = 0.008; // avoid boosting pure noise floor
        const MAX_GAIN: f32 = 4.0; // +12 dB cap

        for s in samples.iter_mut() {
            let sq = *s * *s;
            let coeff = if sq > self.rms_env {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.rms_env = coeff * self.rms_env + (1.0 - coeff) * sq;
            let rms = self.rms_env.sqrt();

            let desired_gain = if rms > MIN_SPEECH_RMS {
                (TARGET_RMS / rms).clamp(0.5, MAX_GAIN)
            } else {
                1.0
            };

            self.current_gain = 0.999 * self.current_gain + 0.001 * desired_gain;
            let mut y = *s * self.current_gain;

            // Soft-knee saturation above 0.75 + hard safety clamp
            let abs_y = y.abs();
            if abs_y > 0.75 {
                let excess = abs_y - 0.75;
                let compressed = 0.75 + excess / (1.0 + excess * 4.0);
                y = compressed.copysign(y);
            }
            *s = y.clamp(-0.98, 0.98);
        }
    }
}

/// Direct Form II Transposed Biquad filter (zero allocation).
#[derive(Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    const fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn high_pass(sample_rate: f32, freq: f32, q: f32) -> Self {
        let w0 = 2.0 * PI * freq / sample_rate;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: (-(1.0 + cos_w0)) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn peaking(sample_rate: f32, freq: f32, q: f32, gain_db: f32) -> Self {
        if gain_db.abs() < 0.05 {
            return Self::identity();
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha / a;
        Self {
            b0: (1.0 + alpha * a) / a0,
            b1: (-2.0 * cos_w0) / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha / a) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn low_shelf(sample_rate: f32, freq: f32, gain_db: f32) -> Self {
        if gain_db.abs() < 0.05 {
            return Self::identity();
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate;
        let cos_w0 = w0.cos();
        let sqrt_a2 = 2.0 * a.sqrt() * (w0.sin() * 0.5 * 2.0_f32.sqrt());
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + sqrt_a2;
        Self {
            b0: (a * ((a + 1.0) - (a - 1.0) * cos_w0 + sqrt_a2)) / a0,
            b1: (2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0,
            b2: (a * ((a + 1.0) - (a - 1.0) * cos_w0 - sqrt_a2)) / a0,
            a1: (-2.0 * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0,
            a2: ((a + 1.0) + (a - 1.0) * cos_w0 - sqrt_a2) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn high_shelf(sample_rate: f32, freq: f32, gain_db: f32) -> Self {
        if gain_db.abs() < 0.05 {
            return Self::identity();
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate;
        let cos_w0 = w0.cos();
        let sqrt_a2 = 2.0 * a.sqrt() * (w0.sin() * 0.5 * 2.0_f32.sqrt());
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + sqrt_a2;
        Self {
            b0: (a * ((a + 1.0) + (a - 1.0) * cos_w0 + sqrt_a2)) / a0,
            b1: (-2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0,
            b2: (a * ((a + 1.0) + (a - 1.0) * cos_w0 - sqrt_a2)) / a0,
            a1: (2.0 * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0,
            a2: ((a + 1.0) - (a - 1.0) * cos_w0 - sqrt_a2) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process_sample(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

struct VoiceEq {
    sample_rate: f32,
    active_preset: EqPreset,
    hpf: Biquad,
    low: Biquad,
    mid: Biquad,
    high: Biquad,
}

impl VoiceEq {
    fn new(sample_rate: f32, preset: EqPreset) -> Self {
        let mut eq = Self {
            sample_rate,
            active_preset: preset,
            hpf: Biquad::high_pass(sample_rate, 80.0, 0.707),
            low: Biquad::identity(),
            mid: Biquad::identity(),
            high: Biquad::identity(),
        };
        eq.apply_preset(preset);
        eq
    }

    fn apply_preset(&mut self, preset: EqPreset) {
        self.active_preset = preset;
        let (low_db, mid_db, high_db) = preset.gains_db();
        self.low = Biquad::low_shelf(self.sample_rate, 180.0, low_db);
        self.mid = Biquad::peaking(self.sample_rate, 1800.0, 1.0, mid_db);
        self.high = Biquad::high_shelf(self.sample_rate, 5500.0, high_db);
    }

    #[inline]
    fn process_block(&mut self, samples: &mut [f32], preset: EqPreset) {
        if preset != self.active_preset {
            self.apply_preset(preset);
        }
        for s in samples.iter_mut() {
            let x = self.hpf.process_sample(*s);
            let x = self.low.process_sample(x);
            let x = self.mid.process_sample(x);
            *s = self.high.process_sample(x).clamp(-1.0, 1.0);
        }
    }
}

/// Complete real-time DSP processor owned exclusively by Thread 2.
pub struct DspProcessor {
    gate: NoiseGate,
    denoise: Box<DenoiseState<'static>>,
    agc: AgcCompressor,
    eq: VoiceEq,
    rnnoise_in: [f32; FRAME_SAMPLES_10MS],
    rnnoise_out: [f32; FRAME_SAMPLES_10MS],
}

impl DspProcessor {
    pub fn new() -> Self {
        let sr = SAMPLE_RATE as f32;
        Self {
            gate: NoiseGate::new(sr),
            denoise: DenoiseState::new(),
            agc: AgcCompressor::new(sr),
            eq: VoiceEq::new(sr, EqPreset::DiscordClean),
            rnnoise_in: [0.0; FRAME_SAMPLES_10MS],
            rnnoise_out: [0.0; FRAME_SAMPLES_10MS],
        }
    }

    /// Processes exactly one 480-sample (10 ms @ 48 kHz) block in-place with zero allocations.
    pub fn process_block_480(&mut self, block: &mut [f32; FRAME_SAMPLES_10MS], cfg: &DspConfig) {
        if cfg.bypass.load(Ordering::Relaxed) {
            return;
        }

        if cfg.gate_enabled.load(Ordering::Relaxed) {
            self.gate.process_block(block, cfg.gate_threshold_db());
        }

        if cfg.denoise_enabled.load(Ordering::Relaxed) {
            for (dst, &src) in self.rnnoise_in.iter_mut().zip(block.iter()) {
                *dst = src * RNNOISE_SCALE;
            }
            self.denoise
                .process_frame(&mut self.rnnoise_out, &self.rnnoise_in);
            for (dst, &src) in block.iter_mut().zip(self.rnnoise_out.iter()) {
                *dst = (src * INV_RNNOISE_SCALE).clamp(-1.0, 1.0);
            }
        }

        if cfg.agc_enabled.load(Ordering::Relaxed) {
            self.agc.process_block(block);
        }

        if cfg.eq_enabled.load(Ordering::Relaxed) {
            self.eq.process_block(block, cfg.eq_preset());
        }
    }
}

impl Default for DspProcessor {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_gate_attenuates_quiet_floor() {
        let mut dsp = DspProcessor::new();
        let cfg = DspConfig::default();
        cfg.denoise_enabled.store(false, Ordering::Relaxed);
        cfg.agc_enabled.store(false, Ordering::Relaxed);
        cfg.eq_enabled.store(false, Ordering::Relaxed);
        cfg.set_gate_threshold_db(-30.0);

        let mut block = [0.0005_f32; FRAME_SAMPLES_10MS];
        for _ in 0..10 {
            dsp.process_block_480(&mut block, &cfg);
        }
        assert!(block.iter().all(|&s| s.abs() < 0.0001));
    }

    #[test]
    fn full_dsp_chain_is_finite_and_bounded() {
        let mut dsp = DspProcessor::new();
        let cfg = DspConfig::default();
        cfg.set_eq_preset(EqPreset::MeetingClarity);

        let mut block = [0.0_f32; FRAME_SAMPLES_10MS];
        for (i, s) in block.iter_mut().enumerate() {
            // Simulated 440 Hz vocal-level sine wave
            *s = 0.25 * (2.0 * PI * 440.0 * (i as f32) / 48_000.0).sin();
        }
        dsp.process_block_480(&mut block, &cfg);
        assert!(block.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    }
}
