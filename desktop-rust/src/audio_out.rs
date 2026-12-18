//! Real-time audio output backend + Jitter Buffer + DSP (Thread 2).
//!
//! Strict real-time rules:
//! - ZERO heap allocations in the audio callback.
//! - NO Mutex/RwLock/blocking calls in the audio callback.
//! - NO `.unwrap()`, `.expect()`, or `panic!()` in the audio callback.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, Stream, StreamConfig};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};

use crate::dsp::{DspConfig, DspProcessor};
use crate::protocol::{FRAME_SAMPLES_10MS, SAMPLE_RATE};

/// Minimum jitter buffer fill before releasing audio after startup or underrun (20 ms).
const JITTER_PRIME_SAMPLES: usize = FRAME_SAMPLES_10MS * 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TransportKind {
    None = 0,
    UsbTcp = 1,
    WifiUdp = 2,
    BtRfcomm = 3,
}

impl TransportKind {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::UsbTcp,
            2 => Self::WifiUdp,
            3 => Self::BtRfcomm,
            _ => Self::None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "LISTENING...",
            Self::UsbTcp => "USB (ADB)",
            Self::WifiUdp => "WI-FI (UDP)",
            Self::BtRfcomm => "BT RFCOMM",
        }
    }
}

/// Lock-free telemetry shared between Thread 2 (Audio) and Thread 1/3 (CLI/UI).
#[derive(Debug, Default)]
pub struct AudioStats {
    /// Whether an Android client is currently connected.
    pub connected: AtomicBool,
    /// Currently active transport (`TransportKind as u8`).
    pub active_transport: AtomicU8,
    /// Peak amplitude in `[0.0, 1.0]` stored as `f32::to_bits()`.
    pub peak_bits: AtomicU32,
    /// Total output frames where the ring buffer underrun.
    pub underruns: AtomicU64,
    /// Total decoded Opus packets pushed by Thread 1.
    pub packets_rx: AtomicU64,
    /// Current ring buffer fill in milliseconds.
    pub jitter_ms: AtomicU32,
    /// Connected peer display name (e.g. phone name or IP).
    pub peer_name: Mutex<String>,
}

impl AudioStats {
    pub fn set_peer_name(&self, name: &str) {
        if let Ok(mut g) = self.peer_name.lock() {
            g.clear();
            g.push_str(name);
        }
    }

    pub fn get_peer_name(&self) -> String {
        self.peer_name
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn store_peak(&self, peak: f32) {
        self.peak_bits.store(peak.to_bits(), Ordering::Relaxed);
    }

    pub fn load_peak(&self) -> f32 {
        f32::from_bits(self.peak_bits.load(Ordering::Relaxed))
    }
}

/// Abstract audio output sink so VB-Cable can later be swapped for a custom `Sysvad` driver.
pub trait AudioSink {
    fn device_name(&self) -> &str;
}

/// `cpal` / WASAPI output sink targeting VB-Cable (`CABLE Input`) + optional headphone monitor.
pub struct CpalVirtualMicSink {
    name: String,
    _primary_stream: Stream,
    _monitor_stream: Option<Stream>,
}

impl AudioSink for CpalVirtualMicSink {
    fn device_name(&self) -> &str {
        &self.name
    }
}

/// Lists all available Windows audio output device names.
pub fn list_output_devices() -> Result<Vec<String>, String> {
    let host = cpal::default_host();
    let devices = host
        .output_devices()
        .map_err(|e| format!("Failed to enumerate output devices: {e}"))?;
    Ok(devices.filter_map(|d| d.name().ok()).collect())
}

fn find_output_device(preferred: Option<&str>) -> Result<(Device, String), String> {
    let host = cpal::default_host();
    let devices: Vec<Device> = host
        .output_devices()
        .map_err(|e| format!("Failed to enumerate output devices: {e}"))?
        .collect();

    if let Some(target) = preferred {
        let target_lower = target.to_lowercase();
        for dev in devices {
            if let Ok(name) = dev.name() {
                if name.to_lowercase().contains(&target_lower) {
                    return Ok((dev, name));
                }
            }
        }
        return Err(format!("Output device matching '{target}' not found"));
    }

    for dev in devices {
        if let Ok(name) = dev.name() {
            if name.to_lowercase().contains("cable input") {
                return Ok((dev, name));
            }
        }
    }

    Err("VB-Cable ('CABLE Input') not found. Pass --device <name> to override.".to_string())
}

/// Pre-allocated state owned exclusively by the real-time audio callback.
struct RealtimeAudioState {
    consumer: HeapCons<f32>,
    monitor_prod: Option<HeapProd<f32>>,
    dsp: DspProcessor,
    dsp_cfg: Arc<DspConfig>,
    stats: Arc<AudioStats>,
    block_480: [f32; FRAME_SAMPLES_10MS],
    block_pos: usize,
    priming: bool,
}

impl RealtimeAudioState {
    #[inline]
    fn next_sample(&mut self) -> (f32, bool) {
        if self.block_pos >= FRAME_SAMPLES_10MS {
            let avail = self.consumer.occupied_len();
            self.stats
                .jitter_ms
                .store(((avail * 1000) / SAMPLE_RATE as usize) as u32, Ordering::Relaxed);

            if self.priming {
                if avail < JITTER_PRIME_SAMPLES {
                    return (0.0, false);
                }
                self.priming = false;
            }

            if avail < FRAME_SAMPLES_10MS {
                self.priming = true;
                return (0.0, true);
            }

            let popped = self.consumer.pop_slice(&mut self.block_480);
            if popped < FRAME_SAMPLES_10MS {
                for s in &mut self.block_480[popped..] {
                    *s = 0.0;
                }
                self.priming = true;
            }

            self.dsp.process_block_480(&mut self.block_480, &self.dsp_cfg);
            if self.dsp_cfg.muted.load(Ordering::Relaxed) {
                self.block_480.fill(0.0);
            }
            if self.dsp_cfg.monitor_enabled.load(Ordering::Relaxed) {
                if let Some(mon) = self.monitor_prod.as_mut() {
                    let _ = mon.push_slice(&self.block_480);
                }
            }
            self.block_pos = 0;
        }

        let s = self.block_480[self.block_pos].clamp(-1.0, 1.0);
        self.block_pos += 1;
        (s, false)
    }
}

impl CpalVirtualMicSink {
    pub fn start(
        preferred_device: Option<&str>,
        consumer: HeapCons<f32>,
        dsp_cfg: Arc<DspConfig>,
        stats: Arc<AudioStats>,
    ) -> Result<Self, String> {
        let (device, name) = find_output_device(preferred_device)?;

        let host = cpal::default_host();
        let (mon_prod, mon_cons) = if host.default_output_device().is_some() {
            let (p, c) = HeapRb::<f32>::new((SAMPLE_RATE as usize) / 10).split();
            (Some(p), Some(c))
        } else {
            (None, None)
        };

        let mut rt_state = RealtimeAudioState {
            consumer,
            monitor_prod: mon_prod,
            dsp: DspProcessor::new(),
            dsp_cfg,
            stats: Arc::clone(&stats),
            block_480: [0.0; FRAME_SAMPLES_10MS],
            block_pos: FRAME_SAMPLES_10MS,
            priming: true,
        };

        let primary_stream = build_output_stream(&device, move |out, channels| {
            let mut peak = 0.0_f32;
            let mut local_underruns = 0_u64;

            for frame in out.chunks_mut(channels) {
                let (sample, underrun) = rt_state.next_sample();
                if underrun {
                    local_underruns += 1;
                }
                let abs = sample.abs();
                if abs > peak {
                    peak = abs;
                }
                for ch in frame.iter_mut() {
                    *ch = sample;
                }
            }

            rt_state.stats.store_peak(peak);
            if local_underruns > 0 {
                rt_state
                    .stats
                    .underruns
                    .fetch_add(local_underruns, Ordering::Relaxed);
            }
        })?;

        primary_stream
            .play()
            .map_err(|e| format!("Failed to start output stream on '{name}': {e}"))?;

        let monitor_stream = if let Some(mut mon_cons) = mon_cons {
            host.default_output_device().and_then(|mon_dev| {
                let stream = build_output_stream(&mon_dev, move |out, channels| {
                    for frame in out.chunks_mut(channels) {
                        let sample = mon_cons.try_pop().unwrap_or(0.0).clamp(-1.0, 1.0);
                        for ch in frame.iter_mut() {
                            *ch = sample;
                        }
                    }
                })
                .ok()?;
                stream.play().ok()?;
                Some(stream)
            })
        } else {
            None
        };

        Ok(Self {
            name,
            _primary_stream: primary_stream,
            _monitor_stream: monitor_stream,
        })
    }
}

fn build_output_stream<F>(device: &Device, mut fill_fn: F) -> Result<Stream, String>
where
    F: FnMut(&mut [f32], usize) + Send + 'static,
{
    let supported = device
        .default_output_config()
        .map_err(|e| format!("Failed to query default output config: {e}"))?;

    let channels = supported.channels() as usize;
    let config = StreamConfig {
        channels: supported.channels(),
        sample_rate: cpal::SampleRate(SAMPLE_RATE),
        buffer_size: cpal::BufferSize::Default,
    };

    let err_cb = |err| {
        eprintln!("[audio] stream error: {err}");
    };

    match supported.sample_format() {
        SampleFormat::F32 => device
            .build_output_stream(
                &config,
                move |data: &mut [f32], _| {
                    fill_fn(data, channels);
                },
                err_cb,
                None,
            )
            .map_err(|e| format!("Failed to build f32 output stream: {e}")),
        SampleFormat::I16 => {
            let mut i16_scratch = vec![0.0_f32; 4096 * channels.max(1)];
            device
                .build_output_stream(
                    &config,
                    move |data: &mut [i16], _| {
                        let needed = data.len().min(i16_scratch.len());
                        fill_fn(&mut i16_scratch[..needed], channels);
                        for (dst, &src) in data[..needed].iter_mut().zip(&i16_scratch[..needed]) {
                            *dst = (src.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                        }
                        for dst in &mut data[needed..] {
                            *dst = 0;
                        }
                    },
                    err_cb,
                    None,
                )
                .map_err(|e| format!("Failed to build i16 output stream: {e}"))
        }
        other => Err(format!("Unsupported output sample format: {other:?}")),
    }
}
