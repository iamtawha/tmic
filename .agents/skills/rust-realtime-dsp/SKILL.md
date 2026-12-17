---
name: rust-realtime-dsp
description: Enforces zero-allocation, lock-free real-time audio callback rules, ringbuf usage, and cargo clippy verification in desktop-rust/.
---

# Rust Real-Time DSP

Apply to all audio output and DSP code in `desktop-rust/`.

## Real-Time Audio Thread Rules (Thread 2)
1. **Zero Heap Allocations:** Never allocate (`Vec::new`, `String`, `Box`, `format!`, `to_vec`) inside the `cpal` / `wasapi` audio callback. Pre-allocate all scratch buffers during stream initialization.
2. **Zero Locks:** Never use `Mutex`, `RwLock`, `Condvar`, or blocking channels on the audio thread.
   - Audio data transfer: `ringbuf` (lock-free SPSC `HeapRb` / `StaticRb`).
   - UI stats & DSP toggles: `std::sync::atomic` (`AtomicBool`, `AtomicU32` with `f32::to_bits`/`from_bits`, `Ordering::Relaxed`).
3. **No Panics:** Never call `.unwrap()`, `.expect()`, `panic!()`, or unchecked indexing inside the audio callback. Clamp/fallback gracefully on underrun (output silence `0.0`).
4. **DSP Order:** `RingBuffer Pop` -> `Noise Gate` -> `AI Denoise (nnnoiseless, 480-sample chunks)` -> `AGC/Compressor` -> `EQ/High-Pass` -> `Output + Atomic VU`.
5. **Mandatory Verification:** After any edit in `desktop-rust/`, run:
   ```powershell
   cargo clippy --all-targets -- -D warnings
   cargo test
   ```
