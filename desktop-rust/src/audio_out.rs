//! Real-time audio output backend (Thread 2).
//!
//! Strict real-time rules:
//! - ZERO heap allocations in the audio callback.
//! - NO Mutex/RwLock/blocking calls in the audio callback.
//! - NO `.unwrap()`, `.expect()`, or `panic!()` in the audio callback.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, Stream, StreamConfig};
use ringbuf::traits::Consumer;
use ringbuf::HeapCons;

use crate::protocol::SAMPLE_RATE;

/// Lock-free telemetry shared between Thread 2 (Audio) and Thread 1/3 (CLI/UI).
#[derive(Debug, Default)]
pub struct AudioStats {
    /// Peak amplitude in `[0.0, 1.0]` stored as `f32::to_bits()`.
    pub peak_bits: AtomicU32,
    /// Total output samples where the ring buffer underrun.
    pub underruns: AtomicU64,
    /// Total decoded Opus packets pushed by Thread 1.
    pub packets_rx: AtomicU64,
}

impl AudioStats {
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
    Ok(devices
        .filter_map(|d| d.name().ok())
        .collect())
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

    // Auto-detect VB-Cable ("CABLE Input")
    for dev in devices {
        if let Ok(name) = dev.name() {
            if name.to_lowercase().contains("cable input") {
                return Ok((dev, name));
            }
        }
    }

    Err("VB-Cable ('CABLE Input') not found. Pass --device <name> to override.".to_string())
}

impl CpalVirtualMicSink {
    pub fn start(
        preferred_device: Option<&str>,
        mut consumer: HeapCons<f32>,
        mut monitor_consumer: Option<HeapCons<f32>>,
        stats: Arc<AudioStats>,
    ) -> Result<Self, String> {
        let (device, name) = find_output_device(preferred_device)?;
        let primary_stream = build_output_stream(&device, move |out, channels| {
            let mut peak = 0.0_f32;
            let mut local_underruns = 0_u64;

            for frame in out.chunks_mut(channels) {
                let sample = match consumer.try_pop() {
                    Some(s) => s.clamp(-1.0, 1.0),
                    None => {
                        local_underruns += 1;
                        0.0
                    }
                };
                let abs = sample.abs();
                if abs > peak {
                    peak = abs;
                }
                for ch in frame.iter_mut() {
                    *ch = sample;
                }
            }

            stats.store_peak(peak);
            if local_underruns > 0 {
                stats.underruns.fetch_add(local_underruns, Ordering::Relaxed);
            }
        })?;

        primary_stream
            .play()
            .map_err(|e| format!("Failed to start output stream on '{name}': {e}"))?;

        let monitor_stream = if let Some(mut mon_cons) = monitor_consumer.take() {
            let host = cpal::default_host();
            let mon_dev = host
                .default_output_device()
                .ok_or_else(|| "No default output device for --monitor".to_string())?;
            let stream = build_output_stream(&mon_dev, move |out, channels| {
                for frame in out.chunks_mut(channels) {
                    let sample = mon_cons.try_pop().unwrap_or(0.0).clamp(-1.0, 1.0);
                    for ch in frame.iter_mut() {
                        *ch = sample;
                    }
                }
            })?;
            stream
                .play()
                .map_err(|e| format!("Failed to start monitor stream: {e}"))?;
            Some(stream)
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
            // Pre-allocate scratch once outside the real-time callback
            let mut scratch = vec![0.0_f32; 4096 * channels.max(1)];
            device
                .build_output_stream(
                    &config,
                    move |data: &mut [f32], _| {
                        let _ = &data;
                    },
                    err_cb,
                    None,
                )
                .or_else(|_| {
                    let mut i16_scratch = std::mem::take(&mut scratch);
                    device.build_output_stream(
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
                })
                .map_err(|e| format!("Failed to build i16 output stream: {e}"))
        }
        other => Err(format!("Unsupported output sample format: {other:?}")),
    }
}
