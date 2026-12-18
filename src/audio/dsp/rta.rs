use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use uuid::Uuid;

/// Lock-free ring buffer length (power of 2, 2x the FFT window size).
pub const RTA_RING_CAPACITY: usize = 8192;
/// FFT window size used by the Worker-side RTA analyzer (~11.7 Hz/bin @ 48 kHz).
pub const RTA_FFT_SIZE: usize = 4096;
/// Minimum captured samples before the analyzer starts emitting frames.
pub const RTA_MIN_SAMPLES: usize = 512;
/// Number of logarithmically spaced frequency bands across 20 Hz .. 20 kHz.
pub const RTA_BIN_COUNT: usize = 96;
pub const RTA_MIN_FREQ_HZ: f32 = 20.0;
pub const RTA_MAX_FREQ_HZ: f32 = 20_000.0;
pub const RTA_MIN_DB: f32 = -90.0;
pub const RTA_MAX_DB: f32 = 0.0;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RtaSpectrumFrame {
    pub cue_id: Uuid,
    pub sample_rate_hz: u32,
    pub bins_db: Vec<f32>,
}

/// Real-time safe mono audio tap populated from the audio render callback.
///
/// Writers only perform relaxed/release atomic loads and stores when `enabled`
/// is true: zero heap allocations, zero mutexes, and zero blocking operations.
pub struct RtaTap {
    ring: Box<[AtomicU32]>,
    write_pos: AtomicU64,
    enabled: AtomicBool,
    sample_rate_hz: AtomicU32,
}

impl RtaTap {
    pub fn new(sample_rate_hz: u32) -> Self {
        let zero_bits = 0.0_f32.to_bits();
        let ring = (0..RTA_RING_CAPACITY)
            .map(|_| AtomicU32::new(zero_bits))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            ring,
            write_pos: AtomicU64::new(0),
            enabled: AtomicBool::new(false),
            sample_rate_hz: AtomicU32::new(sample_rate_hz.max(1)),
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    pub fn sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz.load(Ordering::Relaxed).max(1)
    }

    pub fn set_sample_rate_hz(&self, sample_rate_hz: u32) {
        self.sample_rate_hz
            .store(sample_rate_hz.max(1), Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn write_position(&self) -> u64 {
        self.write_pos.load(Ordering::Acquire)
    }

    /// Downmixes one interleaved audio frame into the mono RTA ring buffer when enabled.
    #[inline]
    pub fn push_frame(&self, frame: &[f32]) {
        self.push_frame_scaled(frame, 1.0);
    }

    /// Downmixes one interleaved audio frame scaled by `gain` into the mono RTA ring buffer when enabled.
    #[inline]
    pub fn push_frame_scaled(&self, frame: &[f32], gain: f32) {
        if !self.enabled.load(Ordering::Relaxed) || frame.is_empty() {
            return;
        }
        let mut sum = 0.0_f32;
        for &sample in frame {
            sum += sample;
        }
        let gain = if gain.is_finite() { gain } else { 0.0 };
        let mono = (sum / frame.len() as f32) * gain;
        let mono = if mono.is_finite() { mono } else { 0.0 };
        let pos = self.write_pos.load(Ordering::Relaxed);
        let idx = (pos as usize) & (RTA_RING_CAPACITY - 1);
        self.ring[idx].store(mono.to_bits(), Ordering::Relaxed);
        self.write_pos.store(pos.wrapping_add(1), Ordering::Release);
    }

    /// Copies the latest `min(available, out.len())` samples right-aligned into `out`,
    /// zero-padding any leading unused entries, and returns the count copied.
    pub fn read_latest(&self, out: &mut [f32]) -> usize {
        out.fill(0.0);
        if out.is_empty() {
            return 0;
        }
        let write_pos = self.write_pos.load(Ordering::Acquire);
        let avail = (write_pos as usize).min(RTA_RING_CAPACITY);
        let count = avail.min(out.len());
        if count == 0 {
            return 0;
        }
        let start_pos = write_pos.saturating_sub(count as u64);
        let out_start = out.len() - count;
        for i in 0..count {
            let ring_idx = ((start_pos + i as u64) as usize) & (RTA_RING_CAPACITY - 1);
            let sample = f32::from_bits(self.ring[ring_idx].load(Ordering::Relaxed));
            out[out_start + i] = if sample.is_finite() { sample } else { 0.0 };
        }
        count
    }
}

/// Returns `(low_hz, center_hz, high_hz)` for log-spaced RTA band `bin` in `0..bin_count`.
pub fn rta_bin_band_hz(bin: usize, bin_count: usize) -> (f32, f32, f32) {
    let total = bin_count.max(1) as f32;
    let ratio = RTA_MAX_FREQ_HZ / RTA_MIN_FREQ_HZ;
    let t0 = (bin as f32 / total).clamp(0.0, 1.0);
    let t1 = ((bin + 1) as f32 / total).clamp(0.0, 1.0);
    let low = RTA_MIN_FREQ_HZ * ratio.powf(t0);
    let high = RTA_MIN_FREQ_HZ * ratio.powf(t1);
    let center = (low * high).sqrt();
    (low, center, high)
}

/// Reusable FFT-based log-spectrum analyzer run from the Worker control thread.
pub struct RtaAnalyzer {
    fft: Arc<dyn Fft<f32>>,
    hann_window: Vec<f32>,
    time_buf: Vec<f32>,
    fft_buf: Vec<Complex<f32>>,
    mag_buf: Vec<f32>,
    scratch: Vec<Complex<f32>>,
    bins_db: Vec<f32>,
}

impl Default for RtaAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl RtaAnalyzer {
    pub fn new() -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(RTA_FFT_SIZE);
        let scratch_len = fft.get_inplace_scratch_len();
        let denom = (RTA_FFT_SIZE.saturating_sub(1)).max(1) as f32;
        let hann_window = (0..RTA_FFT_SIZE)
            .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / denom).cos()))
            .collect();

        Self {
            fft,
            hann_window,
            time_buf: vec![0.0; RTA_FFT_SIZE],
            fft_buf: vec![Complex::new(0.0, 0.0); RTA_FFT_SIZE],
            mag_buf: vec![0.0; RTA_FFT_SIZE / 2 + 1],
            scratch: vec![Complex::new(0.0, 0.0); scratch_len],
            bins_db: vec![RTA_MIN_DB; RTA_BIN_COUNT],
        }
    }

    /// Computes a `RTA_BIN_COUNT`-bin dBFS spectrum (`20 Hz .. 20 kHz`) from `tap`.
    /// Returns `None` if the tap does not yet contain `RTA_MIN_SAMPLES` samples.
    pub fn analyze_tap(&mut self, cue_id: Uuid, tap: &RtaTap) -> Option<RtaSpectrumFrame> {
        let copied = tap.read_latest(&mut self.time_buf);
        if copied < RTA_MIN_SAMPLES {
            return None;
        }
        let sample_rate_hz = tap.sample_rate_hz();
        self.analyze_samples_slice(cue_id, sample_rate_hz, copied)
    }

    fn analyze_samples_slice(
        &mut self,
        cue_id: Uuid,
        sample_rate_hz: u32,
        populated_tail_len: usize,
    ) -> Option<RtaSpectrumFrame> {
        let count = populated_tail_len.clamp(1, RTA_FFT_SIZE);
        let active_start = RTA_FFT_SIZE - count;

        // Subtract block DC mean across populated samples to prevent DC leakage
        // from skewing the lowest frequency bins (20..40 Hz).
        let mean = self.time_buf[active_start..].iter().sum::<f32>() / count as f32;
        let mut coherent_window_sum = 0.0_f32;
        for (i, slot) in self.fft_buf.iter_mut().enumerate() {
            if i >= active_start {
                let w = self.hann_window[i];
                coherent_window_sum += w;
                *slot = Complex::new((self.time_buf[i] - mean) * w, 0.0);
            } else {
                *slot = Complex::new(0.0, 0.0);
            }
        }

        self.fft
            .process_with_scratch(&mut self.fft_buf, &mut self.scratch);

        // Normalize so a full-scale sine wave of peak amplitude 1.0 reads ~0.0 dBFS.
        let norm = (0.5 * coherent_window_sum).max(1e-6);
        let nyquist_bin = RTA_FFT_SIZE / 2;
        self.mag_buf[0] = 0.0;
        for k in 1..nyquist_bin {
            self.mag_buf[k] = self.fft_buf[k].norm() / norm;
        }
        self.mag_buf[nyquist_bin] = self.fft_buf[nyquist_bin].norm() / (norm * 2.0);

        let df = (sample_rate_hz.max(1) as f32) / (RTA_FFT_SIZE as f32);
        let nyquist_hz = sample_rate_hz.max(1) as f32 * 0.5;
        let min_linear = 10.0_f32.powf(RTA_MIN_DB / 20.0);

        for (bin, dst_db) in self.bins_db.iter_mut().enumerate() {
            let (f_lo, f_c, f_hi) = rta_bin_band_hz(bin, RTA_BIN_COUNT);
            if f_lo >= nyquist_hz {
                *dst_db = RTA_MIN_DB;
                continue;
            }
            let b_lo = (f_lo / df).clamp(1.0, nyquist_bin as f32);
            let b_hi = (f_hi.min(nyquist_hz) / df).clamp(1.0, nyquist_bin as f32);
            let b_c = (f_c.min(nyquist_hz) / df).clamp(1.0, nyquist_bin as f32);

            let k_center_lo = (b_c.floor() as usize).clamp(1, nyquist_bin);
            let k_center_hi = (k_center_lo + 1).min(nyquist_bin);
            let frac = (b_c - k_center_lo as f32).clamp(0.0, 1.0);
            let mut mag =
                self.mag_buf[k_center_lo] * (1.0 - frac) + self.mag_buf[k_center_hi] * frac;

            let k_start = (b_lo.ceil() as usize).clamp(1, nyquist_bin);
            let k_end = (b_hi.floor() as usize).clamp(1, nyquist_bin);
            if k_start <= k_end {
                for &bin_mag in &self.mag_buf[k_start..=k_end] {
                    mag = mag.max(bin_mag);
                }
            }

            let db = if mag <= min_linear {
                RTA_MIN_DB
            } else {
                (20.0 * mag.log10()).clamp(RTA_MIN_DB, RTA_MAX_DB)
            };
            *dst_db = db;
        }

        Some(RtaSpectrumFrame {
            cue_id,
            sample_rate_hz,
            bins_db: self.bins_db.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    #[test]
    fn disabled_tap_ignores_frames_and_keeps_write_position_unchanged() {
        let tap = RtaTap::new(48_000);
        assert!(!tap.is_enabled());
        tap.push_frame(&[0.5, -0.5]);
        tap.push_frame(&[0.8, 0.8]);
        assert_eq!(tap.write_position(), 0);
        let mut buf = [0.0_f32; 16];
        assert_eq!(tap.read_latest(&mut buf), 0);
    }

    #[test]
    fn one_khz_sine_peaks_at_1khz_bin_near_zero_dbfs() {
        let sample_rate = 48_000_u32;
        let tap = RtaTap::new(sample_rate);
        tap.set_enabled(true);
        for n in 0..RTA_FFT_SIZE {
            let phase = TAU * 1_000.0 * n as f32 / sample_rate as f32;
            let sample = phase.sin();
            tap.push_frame(&[sample, sample]);
        }
        let mut analyzer = RtaAnalyzer::new();
        let frame = analyzer
            .analyze_tap(Uuid::new_v4(), &tap)
            .expect("RTA frame for 4096 samples");
        assert_eq!(frame.bins_db.len(), RTA_BIN_COUNT);

        let (peak_bin, &peak_db) = frame
            .bins_db
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .expect("non-empty bins");
        let (lo_hz, _, hi_hz) = rta_bin_band_hz(peak_bin, RTA_BIN_COUNT);
        assert!(
            lo_hz <= 1_080.0 && hi_hz >= 920.0,
            "expected 1 kHz peak, landed in [{lo_hz:.1}, {hi_hz:.1}] Hz (bin {peak_bin})"
        );
        assert!(
            peak_db > -2.5 && peak_db <= 0.0,
            "expected near 0 dBFS peak, got {peak_db:.2} dBFS"
        );
        assert!(
            frame.bins_db[RTA_BIN_COUNT - 1] < -55.0,
            "20 kHz bin should be near floor for pure 1 kHz sine, got {:.2}",
            frame.bins_db[RTA_BIN_COUNT - 1]
        );
    }

    #[test]
    fn silent_tap_produces_floor_spectrum() {
        let tap = RtaTap::new(48_000);
        tap.set_enabled(true);
        for _ in 0..RTA_FFT_SIZE {
            tap.push_frame(&[0.0, 0.0]);
        }
        let mut analyzer = RtaAnalyzer::new();
        let frame = analyzer
            .analyze_tap(Uuid::new_v4(), &tap)
            .expect("RTA frame");
        assert!(frame
            .bins_db
            .iter()
            .all(|&db| (db - RTA_MIN_DB).abs() < 1e-4));
    }

    #[test]
    fn short_initial_capture_still_reports_accurate_level() {
        let sample_rate = 48_000_u32;
        let tap = RtaTap::new(sample_rate);
        tap.set_enabled(true);
        for n in 0..768 {
            let sample = (TAU * 2_000.0 * n as f32 / sample_rate as f32).sin();
            tap.push_frame(&[sample, sample]);
        }
        let mut analyzer = RtaAnalyzer::new();
        let frame = analyzer
            .analyze_tap(Uuid::new_v4(), &tap)
            .expect("RTA frame for 768 samples");
        let peak_db = frame.bins_db.iter().copied().fold(RTA_MIN_DB, f32::max);
        assert!(
            peak_db > -3.0 && peak_db <= 0.0,
            "short capture sine peak should read near 0 dBFS, got {peak_db:.2}"
        );
    }
}
