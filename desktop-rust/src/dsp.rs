//! Zero-allocation studio-grade real-time DSP engine (Thread 2).
//!
//! Processing order:
//! 1. Input Gain
//! 2. High-Pass Filter (80 Hz rumble cut)
//! 3. AI Noise Cancellation (`nnnoiseless` RNNoise + Wet/Dry Mix + VAD telemetry)
//! 4. VAD-Assisted Smooth Noise Gate
//! 5. Tamed AGC & Soft-Knee Peak Limiter
//! 6. 3-Band Voice Clarity EQ (Bass / Mid / Treble + Presets)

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
    pub const fn gains_db(self) -> (f32, f32, f32) {
        match self {
            Self::Neutral => (0.0, 0.0, 0.0),
            Self::MeetingClarity => (-1.5, 2.5, 1.5),
            Self::PodcastWarmth => (2.5, 1.0, 1.0),
            Self::DiscordClean => (-1.0, 2.0, 0.5),
        }
    }
}

/// Lock-free DSP configuration shared between Thread 3 (CLI/UI) and Thread 2 (Audio).
#[derive(Debug)]
pub struct DspConfig {
    pub muted: AtomicBool,
    pub monitor_enabled: AtomicBool,
    pub bypass: AtomicBool,
    pub input_gain_db_bits: AtomicU32,
    pub gate_enabled: AtomicBool,
    pub gate_threshold_db_bits: AtomicU32,
    pub denoise_enabled: AtomicBool,
    pub denoise_mix_bits: AtomicU32,
    pub agc_enabled: AtomicBool,
    pub eq_enabled: AtomicBool,
    pub eq_preset: AtomicU8,
    pub eq_low_db_bits: AtomicU32,
    pub eq_mid_db_bits: AtomicU32,
    pub eq_high_db_bits: AtomicU32,
    pub vad_active: AtomicBool,
}

impl Default for DspConfig {
    fn default() -> Self {
        let (low, mid, high) = EqPreset::DiscordClean.gains_db();
        Self {
            muted: AtomicBool::new(false),
            monitor_enabled: AtomicBool::new(false),
            bypass: AtomicBool::new(false),
            input_gain_db_bits: AtomicU32::new((3.0_f32).to_bits()),
            gate_enabled: AtomicBool::new(true),
            gate_threshold_db_bits: AtomicU32::new((-46.0_f32).to_bits()),
            denoise_enabled: AtomicBool::new(true),
            denoise_mix_bits: AtomicU32::new((0.85_f32).to_bits()),
            agc_enabled: AtomicBool::new(true),
            eq_enabled: AtomicBool::new(true),
            eq_preset: AtomicU8::new(EqPreset::DiscordClean as u8),
            eq_low_db_bits: AtomicU32::new(low.to_bits()),
            eq_mid_db_bits: AtomicU32::new(mid.to_bits()),
            eq_high_db_bits: AtomicU32::new(high.to_bits()),
            vad_active: AtomicBool::new(false),
        }
    }
}

impl DspConfig {
    pub fn input_gain_db(&self) -> f32 {
        f32::from_bits(self.input_gain_db_bits.load(Ordering::Relaxed))
    }

    pub fn set_input_gain_db(&self, db: f32) {
        self.input_gain_db_bits
            .store(db.clamp(-12.0, 18.0).to_bits(), Ordering::Relaxed);
    }

    pub fn gate_threshold_db(&self) -> f32 {
        f32::from_bits(self.gate_threshold_db_bits.load(Ordering::Relaxed))
    }

    pub fn set_gate_threshold_db(&self, db: f32) {
        self.gate_threshold_db_bits
            .store(db.clamp(-80.0, -10.0).to_bits(), Ordering::Relaxed);
    }

    pub fn denoise_mix(&self) -> f32 {
        f32::from_bits(self.denoise_mix_bits.load(Ordering::Relaxed))
    }

    pub fn set_denoise_mix(&self, mix: f32) {
        self.denoise_mix_bits
            .store(mix.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn eq_preset(&self) -> EqPreset {
        EqPreset::from_u8(self.eq_preset.load(Ordering::Relaxed))
    }

    pub fn set_eq_preset(&self, preset: EqPreset) {
        self.eq_preset.store(preset as u8, Ordering::Relaxed);
        let (l, m, h) = preset.gains_db();
        self.eq_low_db_bits.store(l.to_bits(), Ordering::Relaxed);
        self.eq_mid_db_bits.store(m.to_bits(), Ordering::Relaxed);
        self.eq_high_db_bits.store(h.to_bits(), Ordering::Relaxed);
    }

    pub fn eq_bands_db(&self) -> (f32, f32, f32) {
        (
            f32::from_bits(self.eq_low_db_bits.load(Ordering::Relaxed)),
            f32::from_bits(self.eq_mid_db_bits.load(Ordering::Relaxed)),
            f32::from_bits(self.eq_high_db_bits.load(Ordering::Relaxed)),
        )
    }

    pub fn set_eq_bands_db(&self, low: f32, mid: f32, high: f32) {
        self.eq_low_db_bits.store(low.clamp(-12.0, 12.0).to_bits(), Ordering::Relaxed);
        self.eq_mid_db_bits.store(mid.clamp(-12.0, 12.0).to_bits(), Ordering::Relaxed);
        self.eq_high_db_bits.store(high.clamp(-12.0, 12.0).to_bits(), Ordering::Relaxed);
    }
}

/// VAD-assisted Noise Gate with smooth attack/release & hysteresis.
struct NoiseGate {
    envelope: f32,
    gain: f32,
    attack_coeff: f32,
    release_coeff: f32,
    vad_hold_frames: u8,
}

impl NoiseGate {
    fn new(sample_rate: f32) -> Self {
        Self {
            envelope: 0.0,
            gain: 0.0,
            attack_coeff: (-1.0 / (0.002 * sample_rate)).exp(),
            release_coeff: (-1.0 / (0.140 * sample_rate)).exp(),
            vad_hold_frames: 0,
        }
    }

    #[inline]
    fn process_block(&mut self, samples: &mut [f32], threshold_db: f32, vad_prob: Option<f32>) {
        let open_thresh = db_to_linear(threshold_db);
        let close_thresh = db_to_linear(threshold_db - 5.0);

        if let Some(vad) = vad_prob {
            if vad >= 0.40 {
                self.vad_hold_frames = 18; // ~180 ms hangover for natural word tails
            } else if self.vad_hold_frames > 0 {
                self.vad_hold_frames -= 1;
            }
        }

        for s in samples.iter_mut() {
            let level = s.abs();
            let env_coeff = if level > self.envelope {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.envelope = env_coeff * self.envelope + (1.0 - env_coeff) * level;

            let vad_open = vad_prob.is_some() && self.vad_hold_frames > 0;
            let target_gain = if self.envelope >= open_thresh || vad_open {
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

/// Tamed RMS-based AGC + soft-knee compressor + hard safety limiter.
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
            release_coeff: (-1.0 / (0.300 * sample_rate)).exp(),
        }
    }

    #[inline]
    fn process_block(&mut self, samples: &mut [f32]) {
        const TARGET_RMS: f32 = 0.14;
        const MIN_SPEECH_RMS: f32 = 0.015;
        const MAX_GAIN: f32 = 2.0; // +6 dB cap so background noise isn't pumped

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

            self.current_gain = 0.9992 * self.current_gain + 0.0008 * desired_gain;
            let mut y = *s * self.current_gain;

            let abs_y = y.abs();
            if abs_y > 0.78 {
                let excess = abs_y - 0.78;
                let compressed = 0.78 + excess / (1.0 + excess * 4.5);
                y = compressed.copysign(y);
            }
            *s = y.clamp(-0.96, 0.96);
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
    last_gains: (f32, f32, f32),
    hpf: Biquad,
    low: Biquad,
    mid: Biquad,
    high: Biquad,
}

impl VoiceEq {
    fn new(sample_rate: f32, gains: (f32, f32, f32)) -> Self {
        let mut eq = Self {
            sample_rate,
            last_gains: gains,
            hpf: Biquad::high_pass(sample_rate, 80.0, 0.707),
            low: Biquad::identity(),
            mid: Biquad::identity(),
            high: Biquad::identity(),
        };
        eq.apply_gains(gains);
        eq
    }

    fn apply_gains(&mut self, gains: (f32, f32, f32)) {
        self.last_gains = gains;
        self.low = Biquad::low_shelf(self.sample_rate, 180.0, gains.0);
        self.mid = Biquad::peaking(self.sample_rate, 1800.0, 1.0, gains.1);
        self.high = Biquad::high_shelf(self.sample_rate, 5500.0, gains.2);
    }

    #[inline]
    fn process_hpf_only(&mut self, samples: &mut [f32]) {
        for s in samples.iter_mut() {
            *s = self.hpf.process_sample(*s);
        }
    }

    #[inline]
    fn process_bands(&mut self, samples: &mut [f32], gains: (f32, f32, f32)) {
        if (gains.0 - self.last_gains.0).abs() > 0.05
            || (gains.1 - self.last_gains.1).abs() > 0.05
            || (gains.2 - self.last_gains.2).abs() > 0.05
        {
            self.apply_gains(gains);
        }
        for s in samples.iter_mut() {
            let x = self.low.process_sample(*s);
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
            eq: VoiceEq::new(sr, EqPreset::DiscordClean.gains_db()),
            rnnoise_in: [0.0; FRAME_SAMPLES_10MS],
            rnnoise_out: [0.0; FRAME_SAMPLES_10MS],
        }
    }

    /// Processes exactly one 480-sample (10 ms @ 48 kHz) block in-place with zero allocations.
    pub fn process_block_480(&mut self, block: &mut [f32; FRAME_SAMPLES_10MS], cfg: &DspConfig) {
        if cfg.bypass.load(Ordering::Relaxed) {
            cfg.vad_active.store(false, Ordering::Relaxed);
            return;
        }

        // 1. Input Gain
        let in_gain = db_to_linear(cfg.input_gain_db());
        if (in_gain - 1.0).abs() > 0.005 {
            for s in block.iter_mut() {
                *s = (*s * in_gain).clamp(-1.0, 1.0);
            }
        }

        // 2. 80 Hz High-Pass Filter (cleans sub-bass rumble before RNNoise/Gate)
        self.eq.process_hpf_only(block);

        // 3. AI Noise Cancellation (nnnoiseless) + Wet/Dry Mix
        let vad_prob = if cfg.denoise_enabled.load(Ordering::Relaxed) {
            for (dst, &src) in self.rnnoise_in.iter_mut().zip(block.iter()) {
                *dst = src * RNNOISE_SCALE;
            }
            let vad = self
                .denoise
                .process_frame(&mut self.rnnoise_out, &self.rnnoise_in);
            let mix = cfg.denoise_mix();
            let dry_mix = 1.0 - mix;
            for (dst, &wet_raw) in block.iter_mut().zip(self.rnnoise_out.iter()) {
                let wet = wet_raw * INV_RNNOISE_SCALE;
                *dst = (wet * mix + *dst * dry_mix).clamp(-1.0, 1.0);
            }
            cfg.vad_active.store(vad >= 0.40, Ordering::Relaxed);
            Some(vad)
        } else {
            cfg.vad_active.store(false, Ordering::Relaxed);
            None
        };

        // 4. VAD-assisted Noise Gate
        if cfg.gate_enabled.load(Ordering::Relaxed) {
            self.gate
                .process_block(block, cfg.gate_threshold_db(), vad_prob);
        }

        // 5. Tamed AGC & Limiter
        if cfg.agc_enabled.load(Ordering::Relaxed) {
            self.agc.process_block(block);
        }

        // 6. 3-Band Voice Clarity EQ
        if cfg.eq_enabled.load(Ordering::Relaxed) {
            self.eq.process_bands(block, cfg.eq_bands_db());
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
        cfg.set_input_gain_db(0.0);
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
            *s = 0.25 * (2.0 * PI * 440.0 * (i as f32) / 48_000.0).sin();
        }
        dsp.process_block_480(&mut block, &cfg);
        assert!(block.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    }
}
