//! Real-time safe, N-channel spectral Resonance Suppressor inspired by oeksound soothe3.
//!
//! Uses preallocated root-Hann Overlap-Add STFT pipelines across `1..=N` native channels
//! with zero audio-thread heap allocations, perceptual log-envelope peak detection,
//! interactive EQ weighting sensitivity curves, `Linked` / `Mid-Side` / `Per-Ch` modes,
//! `Soft` / `Hard` knees, time-aligned `Delta` audition and `Mix`, and lock-free FFT telemetry.

use super::dynamics::{db_to_linear_f64, DynamicsMeterAtomics};
use super::rta::rta_bin_band_hz;
use super::{DspAudioBlock, DspParameterError, DspPrepareError, DspProcessSpec, DspProcessor};
use crate::cue::{
    EqFilterType, LimOversampling, ResonanceSuppressorSettings, SuppressorBand, SuppressorLinkMode,
    SuppressorMode, SuppressorQuality, MAX_SPATIAL_PARTICIPATION_CHANNELS, MAX_SUPPRESSOR_BANDS,
    MAX_SUPPRESSOR_BAND_Q, MAX_SUPPRESSOR_SENSITIVITY_DB, MIN_SUPPRESSOR_BAND_Q,
    MIN_SUPPRESSOR_SENSITIVITY_DB,
};
use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::f32::consts::{FRAC_1_SQRT_2, PI};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

pub const SUP_PARAM_BYPASS: u32 = 1;
pub const SUP_PARAM_MODE: u32 = 2;
pub const SUP_PARAM_QUALITY: u32 = 3;
pub const SUP_PARAM_OVERSAMPLING: u32 = 4;
pub const SUP_PARAM_DEPTH: u32 = 5;
pub const SUP_PARAM_SHARPNESS: u32 = 6;
pub const SUP_PARAM_SELECTIVITY: u32 = 7;
pub const SUP_PARAM_ATTACK_MS: u32 = 8;
pub const SUP_PARAM_RELEASE_MS: u32 = 9;
pub const SUP_PARAM_LINK: u32 = 10;
pub const SUP_PARAM_MS_BALANCE: u32 = 11;
pub const SUP_PARAM_DELTA: u32 = 12;
pub const SUP_PARAM_TRIM_DB: u32 = 13;
pub const SUP_PARAM_MIX: u32 = 14;
pub const SUP_PARAM_BAND_COUNT: u32 = 15;
pub const SUP_PARAM_PARTICIPATION_BASE: u32 = 100;
pub const SUP_PARAM_BAND_BASE: u32 = 300;
pub const SUP_BAND_STRIDE: u32 = 8;
pub const SUP_BAND_FIELD_ENABLED: u32 = 0;
pub const SUP_BAND_FIELD_TYPE: u32 = 1;
pub const SUP_BAND_FIELD_FREQ: u32 = 2;
pub const SUP_BAND_FIELD_SENSITIVITY: u32 = 3;
pub const SUP_BAND_FIELD_Q: u32 = 4;

pub const SUPPRESSOR_SPECTRUM_BINS: usize = 96;
const LOG_GRID_BINS: usize = 192;
const MAX_FFT_SIZE: usize = 4096;
const MAX_HALF_BINS: usize = MAX_FFT_SIZE / 2 + 1;
const MIN_FREQ_HZ: f32 = 20.0;
const MAX_FREQ_HZ: f32 = 20_000.0;
const BYPASS_SMOOTH_SECS: f64 = 0.010;
const PARAM_SMOOTH_SECS: f64 = 0.025;
const DENORMAL_FLUSH: f32 = 1e-18;
const MAX_CUT_DB: f32 = 36.0;

/// Lock-free 96-bin spectral input + suppression telemetry cell shared with the control thread.
pub struct SuppressorSpectrumAtomics {
    has_data: AtomicBool,
    in_bins_bits: [AtomicU32; SUPPRESSOR_SPECTRUM_BINS],
    red_bins_bits: [AtomicU32; SUPPRESSOR_SPECTRUM_BINS],
}

impl Default for SuppressorSpectrumAtomics {
    fn default() -> Self {
        Self::new()
    }
}

impl SuppressorSpectrumAtomics {
    pub fn new() -> Self {
        let min_in = (-90.0_f32).to_bits();
        let zero_red = 0.0_f32.to_bits();
        Self {
            has_data: AtomicBool::new(false),
            in_bins_bits: std::array::from_fn(|_| AtomicU32::new(min_in)),
            red_bins_bits: std::array::from_fn(|_| AtomicU32::new(zero_red)),
        }
    }

    #[inline]
    pub fn record_bins(
        &self,
        input_bins_db: &[f32; SUPPRESSOR_SPECTRUM_BINS],
        reduction_db: &[f32; SUPPRESSOR_SPECTRUM_BINS],
    ) {
        for i in 0..SUPPRESSOR_SPECTRUM_BINS {
            let in_db = if input_bins_db[i].is_finite() {
                input_bins_db[i].clamp(-90.0, 6.0)
            } else {
                -90.0
            };
            let prev_in = f32::from_bits(self.in_bins_bits[i].load(Ordering::Relaxed));
            let next_in = if !prev_in.is_finite() || in_db > prev_in {
                in_db
            } else {
                prev_in * 0.72 + in_db * 0.28
            };
            self.in_bins_bits[i].store(next_in.to_bits(), Ordering::Relaxed);

            let red = if reduction_db[i].is_finite() {
                reduction_db[i].clamp(0.0, MAX_CUT_DB)
            } else {
                0.0
            };
            let prev_red = f32::from_bits(self.red_bins_bits[i].load(Ordering::Relaxed));
            let next_red = if !prev_red.is_finite() || red > prev_red {
                red
            } else {
                prev_red
            };
            self.red_bins_bits[i].store(next_red.to_bits(), Ordering::Relaxed);
        }
        self.has_data.store(true, Ordering::Release);
    }

    pub fn take_reading(&self) -> Option<(Vec<f32>, Vec<f32>)> {
        if !self.has_data.swap(false, Ordering::AcqRel) {
            return None;
        }
        let mut input = Vec::with_capacity(SUPPRESSOR_SPECTRUM_BINS);
        let mut reduction = Vec::with_capacity(SUPPRESSOR_SPECTRUM_BINS);
        let zero_red = 0.0_f32.to_bits();
        for i in 0..SUPPRESSOR_SPECTRUM_BINS {
            let in_val = f32::from_bits(self.in_bins_bits[i].load(Ordering::Relaxed));
            input.push(if in_val.is_finite() {
                in_val.clamp(-90.0, 6.0)
            } else {
                -90.0
            });
            let red_val = f32::from_bits(self.red_bins_bits[i].swap(zero_red, Ordering::Relaxed));
            reduction.push(if red_val.is_finite() {
                red_val.clamp(0.0, MAX_CUT_DB)
            } else {
                0.0
            });
        }
        Some((input, reduction))
    }
}

struct CachedFftBasis {
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    root_hann: Vec<f32>,
}

fn shared_fft_bases() -> &'static [CachedFftBasis; 4] {
    static BASES: OnceLock<[CachedFftBasis; 4]> = OnceLock::new();
    BASES.get_or_init(|| {
        let mut planner = FftPlanner::<f32>::new();
        SuppressorQuality::ALL.map(|quality| {
            let fft_size = quality.fft_size();
            let forward = planner.plan_fft_forward(fft_size);
            let inverse = planner.plan_fft_inverse(fft_size);
            let root_hann = (0..fft_size)
                .map(|i| (PI * (i as f32 + 0.5) / fft_size as f32).sin())
                .collect();
            CachedFftBasis {
                forward,
                inverse,
                root_hann,
            }
        })
    })
}

struct StftPlanSet {
    fft_size: usize,
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    root_hann: &'static [f32],
    fft_scratch: Vec<Complex<f32>>,
    ifft_scratch: Vec<Complex<f32>>,
    bin_weighting: Vec<f32>,
    bin_to_log_idx: Vec<f32>,
    display_bin_ranges: [(usize, usize); SUPPRESSOR_SPECTRUM_BINS],
}

impl StftPlanSet {
    fn new(quality: SuppressorQuality, sample_rate_hz: f32) -> Self {
        let fft_size = quality.fft_size();
        let basis = &shared_fft_bases()[quality.to_index()];
        let forward = basis.forward.clone();
        let inverse = basis.inverse.clone();
        let fwd_scratch = forward.get_inplace_scratch_len();
        let inv_scratch = inverse.get_inplace_scratch_len();
        let root_hann = basis.root_hann.as_slice();

        let half = fft_size / 2 + 1;
        let df = sample_rate_hz.max(1.0) / fft_size as f32;
        let log_min = MIN_FREQ_HZ.log2();
        let log_span = (MAX_FREQ_HZ / MIN_FREQ_HZ).log2().max(1e-6);
        let mut bin_to_log_idx = vec![0.0_f32; half];
        for (k, slot) in bin_to_log_idx.iter_mut().enumerate().skip(1) {
            let f = (k as f32 * df).clamp(MIN_FREQ_HZ, MAX_FREQ_HZ);
            let t = ((f.log2() - log_min) / log_span).clamp(0.0, 1.0);
            *slot = t * (LOG_GRID_BINS - 1) as f32;
        }

        let mut display_bin_ranges = [(1usize, 1usize); SUPPRESSOR_SPECTRUM_BINS];
        for (b, slot) in display_bin_ranges.iter_mut().enumerate() {
            let (low_hz, _, high_hz) = rta_bin_band_hz(b, SUPPRESSOR_SPECTRUM_BINS);
            let k_lo = ((low_hz / df).floor() as usize).clamp(1, fft_size / 2);
            let k_hi = ((high_hz / df).ceil() as usize).clamp(k_lo, fft_size / 2);
            *slot = (k_lo, k_hi);
        }

        Self {
            fft_size,
            forward,
            inverse,
            root_hann,
            fft_scratch: vec![Complex::new(0.0, 0.0); fwd_scratch],
            ifft_scratch: vec![Complex::new(0.0, 0.0); inv_scratch],
            bin_weighting: vec![1.0_f32; half],
            bin_to_log_idx,
            display_bin_ranges,
        }
    }

    fn rebuild_weighting(
        &mut self,
        bands: &[SuppressorBand],
        active_band_count: usize,
        sample_rate_hz: f32,
    ) {
        let df = sample_rate_hz.max(1.0) / self.fft_size as f32;
        let slice = &bands[..active_band_count.min(bands.len())];
        self.bin_weighting[0] = 0.0;
        for (k, w) in self.bin_weighting.iter_mut().enumerate().skip(1) {
            let freq = k as f32 * df;
            *w = if freq < MIN_FREQ_HZ * 0.9 || freq > MAX_FREQ_HZ * 1.05 {
                0.0
            } else {
                ResonanceSuppressorSettings::evaluate_weighting_gain(slice, freq)
            };
        }
    }
}

/// Real-time safe N-channel STFT dynamic resonance suppressor.
pub struct ResonanceSuppressorProcessor {
    settings: ResonanceSuppressorSettings,
    global_bypass: bool,
    sample_rate_hz: f32,
    channels: usize,

    active_quality_idx: usize,
    active_hop: usize,
    hop_counter: usize,
    ring_pos: usize,

    plans: Vec<StftPlanSet>,
    input_rings: Vec<f32>,
    output_accum: Vec<f32>,
    dry_delay_rings: Vec<f32>,
    gain_states: Vec<f32>,

    // Preallocated hop analysis/synthesis scratch buffers (zero RT allocations).
    time_buf: Vec<f32>,
    fft_buf: Vec<Complex<f32>>,
    link_fft_bufs: Vec<Complex<f32>>,
    mag_db_buf: Vec<f32>,
    link_mag_db_buf: Vec<f32>,
    log_accum_sum: [f32; LOG_GRID_BINS],
    log_accum_wt: [f32; LOG_GRID_BINS],
    log_env: [f32; LOG_GRID_BINS],
    log_smooth_tmp: [f32; LOG_GRID_BINS],
    ms_pair_buf: Vec<f32>,
    stream_gain_scratch: Vec<f32>,

    stft_warmup_remaining: usize,
    prev_dry_latency: usize,
    latency_xfade_remaining: usize,
    latency_xfade_total: usize,

    bands: [SuppressorBand; MAX_SUPPRESSOR_BANDS],
    active_band_count: usize,
    weighting_dirty: [bool; 4],
    channel_weights: [f32; MAX_SPATIAL_PARTICIPATION_CHANNELS],

    cur_depth: f64,
    tgt_depth: f64,
    cur_trim_db: f64,
    tgt_trim_db: f64,
    cached_trim_db: f64,
    cached_trim_lin: f32,
    cur_mix: f64,
    tgt_mix: f64,
    cur_wet: f64,
    tgt_wet: f64,
    param_alpha: f64,
    bypass_alpha: f64,

    silent_frames: usize,
    meter_countdown: usize,
    meter_in_peak: f32,
    meter_out_peak: f32,
    last_peak_red_db: f32,

    meter: Option<Arc<DynamicsMeterAtomics>>,
    spectrum: Option<Arc<SuppressorSpectrumAtomics>>,
    telemetry_in_bins: [f32; SUPPRESSOR_SPECTRUM_BINS],
    telemetry_red_bins: [f32; SUPPRESSOR_SPECTRUM_BINS],
}

impl ResonanceSuppressorProcessor {
    pub fn new(
        mut settings: ResonanceSuppressorSettings,
        bypass: bool,
        meter: Option<Arc<DynamicsMeterAtomics>>,
        spectrum: Option<Arc<SuppressorSpectrumAtomics>>,
    ) -> Self {
        settings.normalize();
        let mut bands: [SuppressorBand; MAX_SUPPRESSOR_BANDS] = std::array::from_fn(|i| {
            SuppressorBand::new(i as u64 + 1, EqFilterType::Bell, 2_500.0, 0.0, 1.0)
        });
        let active_band_count = settings.bands.len().min(MAX_SUPPRESSOR_BANDS);
        for (idx, band) in settings.bands.iter().take(active_band_count).enumerate() {
            bands[idx] = band.clone();
        }
        let tgt_depth = f64::from(settings.depth);
        let tgt_trim_db = f64::from(settings.trim_db);
        let cached_trim_lin = db_to_linear_f64(tgt_trim_db) as f32;
        let tgt_mix = f64::from(settings.mix);
        let tgt_wet = if bypass { 0.0 } else { 1.0 };
        let initial_latency = settings.quality.fft_size().saturating_sub(1);
        let mut channel_weights = [1.0_f32; MAX_SPATIAL_PARTICIPATION_CHANNELS];
        for (ch, slot) in channel_weights.iter_mut().enumerate() {
            *slot = settings.channel_weight(ch);
        }

        Self {
            active_quality_idx: settings.quality.to_index(),
            settings,
            global_bypass: bypass,
            sample_rate_hz: 48_000.0,
            channels: 0,
            active_hop: 512,
            hop_counter: 0,
            ring_pos: 0,
            plans: Vec::new(),
            input_rings: Vec::new(),
            output_accum: Vec::new(),
            dry_delay_rings: Vec::new(),
            gain_states: Vec::new(),
            time_buf: vec![0.0; MAX_FFT_SIZE],
            fft_buf: vec![Complex::new(0.0, 0.0); MAX_FFT_SIZE],
            link_fft_bufs: Vec::new(),
            mag_db_buf: vec![-90.0; MAX_HALF_BINS],
            link_mag_db_buf: vec![-90.0; MAX_HALF_BINS],
            log_accum_sum: [0.0; LOG_GRID_BINS],
            log_accum_wt: [0.0; LOG_GRID_BINS],
            log_env: [-90.0; LOG_GRID_BINS],
            log_smooth_tmp: [-90.0; LOG_GRID_BINS],
            ms_pair_buf: vec![0.0; MAX_FFT_SIZE * 2],
            stream_gain_scratch: vec![1.0; MAX_HALF_BINS],
            stft_warmup_remaining: 0,
            prev_dry_latency: initial_latency,
            latency_xfade_remaining: 0,
            latency_xfade_total: 1,
            bands,
            active_band_count,
            weighting_dirty: [true; 4],
            channel_weights,
            cur_depth: tgt_depth,
            tgt_depth,
            cur_trim_db: tgt_trim_db,
            tgt_trim_db,
            cached_trim_db: tgt_trim_db,
            cached_trim_lin,
            cur_mix: tgt_mix,
            tgt_mix,
            cur_wet: tgt_wet,
            tgt_wet,
            param_alpha: 0.005,
            bypass_alpha: 0.01,
            silent_frames: MAX_FFT_SIZE * 2,
            meter_countdown: 0,
            meter_in_peak: 0.0,
            meter_out_peak: 0.0,
            last_peak_red_db: 0.0,
            meter,
            spectrum,
            telemetry_in_bins: [-90.0; SUPPRESSOR_SPECTRUM_BINS],
            telemetry_red_bins: [0.0; SUPPRESSOR_SPECTRUM_BINS],
        }
    }

    pub fn quality_latency_frames(&self) -> usize {
        self.active_fft_size().saturating_sub(1)
    }

    #[inline]
    fn active_fft_size(&self) -> usize {
        SuppressorQuality::from_index(self.active_quality_idx).fft_size()
    }

    #[inline]
    fn compute_hop_size(&self) -> usize {
        let fft = self.active_fft_size();
        let overlap_divisor = match self.settings.oversampling {
            LimOversampling::Off => 2, // 50% overlap
            LimOversampling::X2 => 4,  // 75% overlap
            LimOversampling::X4 => 8,  // 87.5% overlap
        };
        (fft / overlap_divisor).max(1)
    }

    #[inline]
    fn cola_synth_scale(&self) -> f32 {
        let fft = self.active_fft_size() as f32;
        let overlap_divisor = match self.settings.oversampling {
            LimOversampling::Off => 2.0_f32,
            LimOversampling::X2 => 4.0_f32,
            LimOversampling::X4 => 8.0_f32,
        };
        1.0 / (fft * 0.5 * overlap_divisor)
    }

    #[inline]
    fn rt_channel_weight(&self, ch: usize) -> f32 {
        self.channel_weights.get(ch).copied().unwrap_or(1.0)
    }

    fn reset_stft_buffers(&mut self) {
        self.input_rings.fill(0.0);
        self.output_accum.fill(0.0);
        self.dry_delay_rings.fill(0.0);
        self.gain_states.fill(1.0);
        self.hop_counter = 0;
        self.ring_pos = 0;
        self.active_hop = self.compute_hop_size();
        self.stft_warmup_remaining = 0;
        self.prev_dry_latency = self.quality_latency_frames();
        self.latency_xfade_remaining = 0;
        self.latency_xfade_total = 1;
        self.silent_frames = MAX_FFT_SIZE * 2;
        self.last_peak_red_db = 0.0;
    }

    /// Reconfigures STFT hop/window size live while preserving `input_rings`
    /// and `dry_delay_rings` so quality/oversampling changes avoid silence gaps.
    fn reconfigure_stft_preserving_history(&mut self, old_latency: usize) {
        self.output_accum.fill(0.0);
        self.gain_states.fill(1.0);
        self.hop_counter = 0;
        self.active_hop = self.compute_hop_size();
        self.cur_wet = 0.0;
        self.stft_warmup_remaining = self.active_fft_size();
        self.last_peak_red_db = 0.0;
        let new_latency = self.quality_latency_frames();
        if old_latency != new_latency {
            self.prev_dry_latency = old_latency;
            let xfade = (0.015 * f64::from(self.sample_rate_hz.max(1.0)))
                .round()
                .clamp(1.0, 2048.0) as usize;
            self.latency_xfade_total = xfade;
            self.latency_xfade_remaining = xfade;
        }
    }

    #[inline]
    fn ensure_weighting_fresh(&mut self) {
        let plan_idx = self.active_quality_idx;
        if plan_idx >= self.plans.len() || !self.weighting_dirty[plan_idx] {
            return;
        }
        let sr = self.sample_rate_hz;
        let count = self.active_band_count;
        self.plans[plan_idx].rebuild_weighting(&self.bands, count, sr);
        self.weighting_dirty[plan_idx] = false;
    }

    /// Computes forward STFT magnitudes (`dBFS`) for one windowed block of length `fft_size`.
    fn analyze_mag_db(&mut self, plan_idx: usize, fft_size: usize) {
        let half = fft_size / 2 + 1;
        {
            let plan = &mut self.plans[plan_idx];
            for i in 0..fft_size {
                self.fft_buf[i] = Complex::new(self.time_buf[i] * plan.root_hann[i], 0.0);
            }
            plan.forward
                .process_with_scratch(&mut self.fft_buf[..fft_size], &mut plan.fft_scratch);
            let norm = (0.5 * fft_size as f32).max(1.0);
            self.mag_db_buf[0] = -90.0;
            for k in 1..half {
                let mag = self.fft_buf[k].norm() / norm;
                self.mag_db_buf[k] = (20.0 * mag.max(1e-5).log10()).clamp(-90.0, 12.0);
            }
        }
    }

    /// Estimates target linear suppression gains `[0..half]` for `mag_db[..half]`, writing into
    /// `self.stream_gain_scratch[..half]` and smoothing `self.gain_states[gain_offset..gain_offset+half]`.
    fn solve_channel_suppression(
        &mut self,
        plan_idx: usize,
        fft_size: usize,
        gain_offset: usize,
        stream_weight: f32,
        mag_from_link: bool,
    ) {
        let half = fft_size / 2 + 1;
        self.log_accum_sum.fill(0.0);
        self.log_accum_wt.fill(0.0);
        {
            let plan = &self.plans[plan_idx];
            let mags = if mag_from_link {
                &self.link_mag_db_buf[..half]
            } else {
                &self.mag_db_buf[..half]
            };
            for k in 1..half {
                let pos = plan.bin_to_log_idx[k];
                let idx0 = (pos.floor() as usize).min(LOG_GRID_BINS - 1);
                let idx1 = (idx0 + 1).min(LOG_GRID_BINS - 1);
                let frac = pos - idx0 as f32;
                let w0 = 1.0 - frac;
                let w1 = frac;
                self.log_accum_sum[idx0] += mags[k] * w0;
                self.log_accum_wt[idx0] += w0;
                self.log_accum_sum[idx1] += mags[k] * w1;
                self.log_accum_wt[idx1] += w1;
            }
        }

        // Fill unpopulated low-frequency grid gaps cleanly via linear interpolation.
        let mut last_val = -90.0_f32;
        for g in 0..LOG_GRID_BINS {
            if self.log_accum_wt[g] > 1e-6 {
                last_val = self.log_accum_sum[g] / self.log_accum_wt[g];
                self.log_env[g] = last_val;
            } else {
                self.log_env[g] = last_val;
            }
        }
        // Backward pass fills the very lowest sub-bin bins before the first FFT bin.
        for g in (0..LOG_GRID_BINS).rev() {
            if self.log_accum_wt[g] > 1e-6 {
                last_val = self.log_env[g];
            } else {
                self.log_env[g] = 0.5 * (self.log_env[g] + last_val);
            }
        }

        // Zero-phase bidirectional log-frequency smoother: Sharpness 10 => narrow surgical window,
        // Sharpness 0 => broad tonal smoothing.
        let sharp_norm = (self.settings.sharpness / 10.0).clamp(0.0, 1.0);
        let sigma_bins = 16.0 * (1.0 - sharp_norm) + 2.2 * sharp_norm;
        let alpha = (-1.0_f32 / sigma_bins.max(0.5)).exp();
        let one_minus_alpha = 1.0 - alpha;

        for _pass in 0..2 {
            let mut acc = self.log_env[0];
            for g in 0..LOG_GRID_BINS {
                acc = alpha * acc + one_minus_alpha * self.log_env[g];
                self.log_smooth_tmp[g] = acc;
            }
            let mut acc_rev = self.log_smooth_tmp[LOG_GRID_BINS - 1];
            for g in (0..LOG_GRID_BINS).rev() {
                acc_rev = alpha * acc_rev + one_minus_alpha * self.log_smooth_tmp[g];
                self.log_env[g] = acc_rev;
            }
        }

        let depth = (self.cur_depth as f32).clamp(0.0, 10.0) * stream_weight.clamp(0.0, 1.0);
        let selectivity_norm = (self.settings.selectivity / 10.0).clamp(0.0, 1.0);
        // Selectivity 0 => 0.5 dB prominence floor; Selectivity 10 => 13.5 dB prominence floor.
        let prominence_thresh_db = 0.5 + 13.0 * selectivity_norm;
        let is_hard = matches!(self.settings.mode, SuppressorMode::Hard);
        let depth_drive = if is_hard { depth * 0.42 } else { depth * 0.28 };

        let hop_secs = (self.active_hop.max(1) as f64) / (self.sample_rate_hz.max(1.0) as f64);
        let att_secs = (f64::from(self.settings.attack_ms) * 0.001).max(0.0001);
        let rel_secs = (f64::from(self.settings.release_ms) * 0.001).max(0.001);
        let att_coeff = (1.0 - (-hop_secs / att_secs).exp()) as f32;
        let rel_coeff = (1.0 - (-hop_secs / rel_secs).exp()) as f32;

        let plan = &self.plans[plan_idx];
        let mags = if mag_from_link {
            &self.link_mag_db_buf[..half]
        } else {
            &self.mag_db_buf[..half]
        };
        let min_gain_floor = db_to_linear_f64(-f64::from(MAX_CUT_DB)) as f32;

        self.gain_states[gain_offset] = 1.0;
        self.stream_gain_scratch[0] = 1.0;
        for k in 1..half {
            let pos = plan.bin_to_log_idx[k];
            let idx0 = (pos.floor() as usize).min(LOG_GRID_BINS - 1);
            let idx1 = (idx0 + 1).min(LOG_GRID_BINS - 1);
            let frac = pos - idx0 as f32;
            let baseline_db = self.log_env[idx0] * (1.0 - frac) + self.log_env[idx1] * frac;

            let excess = (mags[k] - baseline_db - prominence_thresh_db).max(0.0);
            let eq_weight = plan.bin_weighting[k];
            let target_gain = if depth <= 1e-4 || eq_weight <= 1e-5 || excess <= 0.0 {
                1.0
            } else {
                let weighted_excess = excess * depth_drive * eq_weight;
                let cut_db = if is_hard {
                    // Steeper knee targeting sharp peaks harder
                    let shaped = weighted_excess + 0.08 * weighted_excess * weighted_excess;
                    shaped.min(MAX_CUT_DB)
                } else {
                    // Soft proportional reduction
                    (weighted_excess / (1.0 + 0.03 * weighted_excess)).min(MAX_CUT_DB)
                };
                db_to_linear_f64(-f64::from(cut_db)).max(f64::from(min_gain_floor)) as f32
            };

            let prev = self.gain_states[gain_offset + k];
            let coeff = if target_gain < prev {
                att_coeff
            } else {
                rel_coeff
            };
            let smoothed = (prev + (target_gain - prev) * coeff).clamp(min_gain_floor, 1.0);
            self.gain_states[gain_offset + k] = smoothed;
            self.stream_gain_scratch[k] = smoothed;
        }
    }

    fn apply_gain_and_synthesize(&mut self, plan_idx: usize, fft_size: usize, gain_offset: usize) {
        let synth_scale = self.cola_synth_scale();
        let plan = &mut self.plans[plan_idx];

        self.fft_buf[0] *= self.gain_states[gain_offset];
        for k in 1..(fft_size / 2) {
            let g = self.gain_states[gain_offset + k];
            self.fft_buf[k] *= g;
            self.fft_buf[fft_size - k] *= g;
        }
        let nyq_g = self.gain_states[gain_offset + fft_size / 2];
        self.fft_buf[fft_size / 2] *= nyq_g;

        plan.inverse
            .process_with_scratch(&mut self.fft_buf[..fft_size], &mut plan.ifft_scratch);

        for i in 0..fft_size {
            let sample = self.fft_buf[i].re * synth_scale * plan.root_hann[i];
            self.time_buf[i] = if sample.is_finite() { sample } else { 0.0 };
        }
    }

    fn process_stft_hop(&mut self) {
        self.ensure_weighting_fresh();
        self.telemetry_red_bins.fill(0.0);
        let plan_idx = self.active_quality_idx;
        let fft_size = self.active_fft_size();
        let half = fft_size / 2 + 1;
        let channels = self.channels;
        if channels == 0 || self.plans.len() <= plan_idx {
            self.last_peak_red_db = 0.0;
            return;
        }

        let start_pos = (self.ring_pos + MAX_FFT_SIZE + 1 - fft_size) % MAX_FFT_SIZE;

        match self.settings.link_mode {
            SuppressorLinkMode::Linked => {
                // Step 1: run one forward FFT per participating channel, cache its spectrum
                // in `link_fft_bufs`, and accumulate the max linked magnitude.
                self.link_mag_db_buf[..half].fill(-90.0);
                let mut any_active = false;
                for ch in 0..channels {
                    let ch_wt = self.rt_channel_weight(ch);
                    if ch_wt <= 1e-4 {
                        continue;
                    }
                    any_active = true;
                    let ch_off = ch * MAX_FFT_SIZE;
                    for i in 0..fft_size {
                        self.time_buf[i] =
                            self.input_rings[ch_off + ((start_pos + i) % MAX_FFT_SIZE)];
                    }
                    self.analyze_mag_db(plan_idx, fft_size);
                    self.link_fft_bufs[ch_off..ch_off + fft_size]
                        .copy_from_slice(&self.fft_buf[..fft_size]);
                    for k in 1..half {
                        if self.mag_db_buf[k] > self.link_mag_db_buf[k] {
                            self.link_mag_db_buf[k] = self.mag_db_buf[k];
                        }
                    }
                }
                if any_active {
                    self.solve_channel_suppression(plan_idx, fft_size, 0, 1.0, true);
                    // Copy telemetry using linked mag & gain[0]
                    for b in 0..SUPPRESSOR_SPECTRUM_BINS {
                        let (k_lo, k_hi) = self.plans[plan_idx].display_bin_ranges[b];
                        let mut max_in = -90.0_f32;
                        let mut min_g = 1.0_f32;
                        for k in k_lo..=k_hi {
                            if self.link_mag_db_buf[k] > max_in {
                                max_in = self.link_mag_db_buf[k];
                            }
                            let g = self.gain_states[k];
                            if g < min_g {
                                min_g = g;
                            }
                        }
                        self.telemetry_in_bins[b] = max_in.clamp(-90.0, 6.0);
                        let cut_db = (-20.0 * min_g.max(1e-4).log10()).clamp(0.0, MAX_CUT_DB);
                        self.telemetry_red_bins[b] = self.telemetry_red_bins[b].max(cut_db);
                    }
                }

                for ch in 0..channels {
                    let ch_wt = self.rt_channel_weight(ch);
                    if ch_wt <= 1e-4 {
                        // Excluded channels bypass straight to time-aligned `dry_aligned` in `process()`.
                        continue;
                    }
                    let ch_off = ch * MAX_FFT_SIZE;
                    self.fft_buf[..fft_size]
                        .copy_from_slice(&self.link_fft_bufs[ch_off..ch_off + fft_size]);
                    // Blend shared linked suppression according to channel participation weight
                    if (ch_wt - 1.0).abs() > 1e-4 {
                        let synth_scale = self.cola_synth_scale();
                        let plan = &mut self.plans[plan_idx];
                        let dc_g = 1.0 - (1.0 - self.gain_states[0]) * ch_wt;
                        self.fft_buf[0] *= dc_g;
                        for k in 1..(fft_size / 2) {
                            let g = 1.0 - (1.0 - self.gain_states[k]) * ch_wt;
                            self.fft_buf[k] *= g;
                            self.fft_buf[fft_size - k] *= g;
                        }
                        let nyq_g = 1.0 - (1.0 - self.gain_states[fft_size / 2]) * ch_wt;
                        self.fft_buf[fft_size / 2] *= nyq_g;
                        plan.inverse.process_with_scratch(
                            &mut self.fft_buf[..fft_size],
                            &mut plan.ifft_scratch,
                        );
                        for i in 0..fft_size {
                            let sample = self.fft_buf[i].re * synth_scale * plan.root_hann[i];
                            self.time_buf[i] = if sample.is_finite() { sample } else { 0.0 };
                        }
                    } else {
                        self.apply_gain_and_synthesize(plan_idx, fft_size, 0);
                    }
                    for i in 0..fft_size {
                        let out_idx = ch_off + ((self.ring_pos + i) % MAX_FFT_SIZE);
                        self.output_accum[out_idx] += self.time_buf[i];
                    }
                }
            }
            SuppressorLinkMode::MidSide => {
                let mid_weight = (1.0 - self.settings.ms_balance).clamp(0.0, 1.0);
                let side_weight = (1.0 + self.settings.ms_balance).clamp(0.0, 1.0);
                let mut ch = 0usize;
                while ch < channels {
                    if ch + 1 < channels {
                        let ch_l = ch;
                        let ch_r = ch + 1;
                        let wt_l = self.rt_channel_weight(ch_l);
                        let wt_r = self.rt_channel_weight(ch_r);
                        let pair_wt = wt_l.max(wt_r);
                        let off_l = ch_l * MAX_FFT_SIZE;
                        let off_r = ch_r * MAX_FFT_SIZE;

                        for i in 0..fft_size {
                            let ring_i = (start_pos + i) % MAX_FFT_SIZE;
                            let l = self.input_rings[off_l + ring_i];
                            let r = self.input_rings[off_r + ring_i];
                            self.ms_pair_buf[i] = (l + r) * FRAC_1_SQRT_2;
                            self.ms_pair_buf[MAX_FFT_SIZE + i] = (l - r) * FRAC_1_SQRT_2;
                        }

                        // Mid stream uses channel ch_l's gain state slot
                        self.time_buf[..fft_size].copy_from_slice(&self.ms_pair_buf[..fft_size]);
                        self.analyze_mag_db(plan_idx, fft_size);
                        self.solve_channel_suppression(
                            plan_idx,
                            fft_size,
                            ch_l * MAX_HALF_BINS,
                            mid_weight * pair_wt,
                            false,
                        );
                        if ch == 0 {
                            let plan = &self.plans[plan_idx];
                            for b in 0..SUPPRESSOR_SPECTRUM_BINS {
                                let (k_lo, k_hi) = plan.display_bin_ranges[b];
                                let mut max_in = -90.0_f32;
                                let mut min_g = 1.0_f32;
                                for k in k_lo..=k_hi {
                                    if self.mag_db_buf[k] > max_in {
                                        max_in = self.mag_db_buf[k];
                                    }
                                    min_g = min_g.min(self.gain_states[ch_l * MAX_HALF_BINS + k]);
                                }
                                self.telemetry_in_bins[b] = max_in.clamp(-90.0, 6.0);
                                let cut_db =
                                    (-20.0 * min_g.max(1e-4).log10()).clamp(0.0, MAX_CUT_DB);
                                self.telemetry_red_bins[b] = self.telemetry_red_bins[b].max(cut_db);
                            }
                        }
                        self.apply_gain_and_synthesize(plan_idx, fft_size, ch_l * MAX_HALF_BINS);
                        self.ms_pair_buf[..fft_size].copy_from_slice(&self.time_buf[..fft_size]);

                        // Side stream uses channel ch_r's gain state slot
                        self.time_buf[..fft_size].copy_from_slice(
                            &self.ms_pair_buf[MAX_FFT_SIZE..MAX_FFT_SIZE + fft_size],
                        );
                        self.analyze_mag_db(plan_idx, fft_size);
                        self.solve_channel_suppression(
                            plan_idx,
                            fft_size,
                            ch_r * MAX_HALF_BINS,
                            side_weight * pair_wt,
                            false,
                        );
                        if ch == 0 {
                            let plan = &self.plans[plan_idx];
                            for b in 0..SUPPRESSOR_SPECTRUM_BINS {
                                let (k_lo, k_hi) = plan.display_bin_ranges[b];
                                let mut max_in = self.telemetry_in_bins[b];
                                let mut min_g = 1.0_f32;
                                for k in k_lo..=k_hi {
                                    if self.mag_db_buf[k] > max_in {
                                        max_in = self.mag_db_buf[k];
                                    }
                                    min_g = min_g.min(self.gain_states[ch_r * MAX_HALF_BINS + k]);
                                }
                                self.telemetry_in_bins[b] = max_in.clamp(-90.0, 6.0);
                                let cut_db =
                                    (-20.0 * min_g.max(1e-4).log10()).clamp(0.0, MAX_CUT_DB);
                                self.telemetry_red_bins[b] = self.telemetry_red_bins[b].max(cut_db);
                            }
                        }
                        self.apply_gain_and_synthesize(plan_idx, fft_size, ch_r * MAX_HALF_BINS);
                        for i in 0..fft_size {
                            let m = self.ms_pair_buf[i];
                            let s = self.time_buf[i];
                            let out_l = (m + s) * FRAC_1_SQRT_2;
                            let out_r = (m - s) * FRAC_1_SQRT_2;
                            let out_ring_i = (self.ring_pos + i) % MAX_FFT_SIZE;
                            self.output_accum[off_l + out_ring_i] += out_l;
                            self.output_accum[off_r + out_ring_i] += out_r;
                        }
                        ch += 2;
                    } else {
                        // Odd trailing mono channel uses Mid weight
                        let ch_off = ch * MAX_FFT_SIZE;
                        let wt = self.rt_channel_weight(ch);
                        for i in 0..fft_size {
                            self.time_buf[i] =
                                self.input_rings[ch_off + ((start_pos + i) % MAX_FFT_SIZE)];
                        }
                        self.analyze_mag_db(plan_idx, fft_size);
                        self.solve_channel_suppression(
                            plan_idx,
                            fft_size,
                            ch * MAX_HALF_BINS,
                            mid_weight * wt,
                            false,
                        );
                        self.apply_gain_and_synthesize(plan_idx, fft_size, ch * MAX_HALF_BINS);
                        for i in 0..fft_size {
                            let out_idx = ch_off + ((self.ring_pos + i) % MAX_FFT_SIZE);
                            self.output_accum[out_idx] += self.time_buf[i];
                        }
                        ch += 1;
                    }
                }
            }
            SuppressorLinkMode::PerChannel => {
                for ch in 0..channels {
                    let ch_wt = self.rt_channel_weight(ch);
                    let ch_off = ch * MAX_FFT_SIZE;
                    for i in 0..fft_size {
                        self.time_buf[i] =
                            self.input_rings[ch_off + ((start_pos + i) % MAX_FFT_SIZE)];
                    }
                    self.analyze_mag_db(plan_idx, fft_size);
                    self.solve_channel_suppression(
                        plan_idx,
                        fft_size,
                        ch * MAX_HALF_BINS,
                        ch_wt,
                        false,
                    );
                    if ch == 0 {
                        let plan = &self.plans[plan_idx];
                        for b in 0..SUPPRESSOR_SPECTRUM_BINS {
                            let (k_lo, k_hi) = plan.display_bin_ranges[b];
                            let mut max_in = -90.0_f32;
                            let mut min_g = 1.0_f32;
                            for k in k_lo..=k_hi {
                                if self.mag_db_buf[k] > max_in {
                                    max_in = self.mag_db_buf[k];
                                }
                                min_g = min_g.min(self.gain_states[ch * MAX_HALF_BINS + k]);
                            }
                            self.telemetry_in_bins[b] = max_in.clamp(-90.0, 6.0);
                            let cut_db = (-20.0 * min_g.max(1e-4).log10()).clamp(0.0, MAX_CUT_DB);
                            self.telemetry_red_bins[b] = self.telemetry_red_bins[b].max(cut_db);
                        }
                    } else if ch_wt > 1e-4 {
                        let plan = &self.plans[plan_idx];
                        for b in 0..SUPPRESSOR_SPECTRUM_BINS {
                            let (k_lo, k_hi) = plan.display_bin_ranges[b];
                            for k in k_lo..=k_hi {
                                if self.mag_db_buf[k] > self.telemetry_in_bins[b] {
                                    self.telemetry_in_bins[b] =
                                        self.mag_db_buf[k].clamp(-90.0, 6.0);
                                }
                                let g = self.gain_states[ch * MAX_HALF_BINS + k];
                                let cut_db = (-20.0 * g.max(1e-4).log10()).clamp(0.0, MAX_CUT_DB);
                                self.telemetry_red_bins[b] = self.telemetry_red_bins[b].max(cut_db);
                            }
                        }
                    }
                    self.apply_gain_and_synthesize(plan_idx, fft_size, ch * MAX_HALF_BINS);
                    for i in 0..fft_size {
                        let out_idx = ch_off + ((self.ring_pos + i) % MAX_FFT_SIZE);
                        self.output_accum[out_idx] += self.time_buf[i];
                    }
                }
            }
        }

        self.last_peak_red_db = self
            .telemetry_red_bins
            .iter()
            .copied()
            .fold(0.0_f32, f32::max);
        if let Some(spec) = &self.spectrum {
            spec.record_bins(&self.telemetry_in_bins, &self.telemetry_red_bins);
        }
    }
}

impl DspProcessor for ResonanceSuppressorProcessor {
    fn latency_frames(&self) -> usize {
        self.quality_latency_frames()
    }

    fn is_quiescent(&self) -> bool {
        self.silent_frames >= MAX_FFT_SIZE * 2
            && self.stft_warmup_remaining == 0
            && self.latency_xfade_remaining == 0
    }

    fn reset_state(&mut self) {
        self.reset_stft_buffers();
    }

    fn prepare(&mut self, spec: DspProcessSpec) -> Result<(), DspPrepareError> {
        let channels = spec.format().channels() as usize;
        if channels == 0 {
            return Err(DspPrepareError::UnsupportedFormat);
        }
        let sr = spec.format().sample_rate_hz() as f32;
        self.channels = channels;
        self.sample_rate_hz = sr.max(1.0);

        self.plans = SuppressorQuality::ALL
            .iter()
            .map(|&q| StftPlanSet::new(q, self.sample_rate_hz))
            .collect();
        self.weighting_dirty = [true; 4];
        self.ensure_weighting_fresh();

        self.input_rings.resize(channels * MAX_FFT_SIZE, 0.0);
        self.output_accum.resize(channels * MAX_FFT_SIZE, 0.0);
        self.dry_delay_rings.resize(channels * MAX_FFT_SIZE, 0.0);
        self.link_fft_bufs
            .resize(channels * MAX_FFT_SIZE, Complex::new(0.0, 0.0));
        self.gain_states.resize(channels * MAX_HALF_BINS, 1.0);
        self.reset_stft_buffers();

        let sr_f64 = f64::from(self.sample_rate_hz);
        self.param_alpha = 1.0 - (-1.0 / (PARAM_SMOOTH_SECS * sr_f64).max(1.0)).exp();
        self.bypass_alpha = 1.0 - (-1.0 / (BYPASS_SMOOTH_SECS * sr_f64).max(1.0)).exp();
        Ok(())
    }

    fn process(&mut self, block: &mut DspAudioBlock<'_>) {
        let frames = block.frames();
        let channels = block.channels();
        if frames == 0 || channels == 0 || channels != self.channels || self.plans.is_empty() {
            return;
        }
        let samples = block.samples_mut();
        if self.is_quiescent()
            && samples
                .iter()
                .all(|&s| !s.is_finite() || s.abs() < DENORMAL_FLUSH)
        {
            samples.fill(0.0);
            self.hop_counter = (self.hop_counter + frames) % self.active_hop.max(1);
            self.ring_pos = (self.ring_pos + frames) % MAX_FFT_SIZE;
            if self.meter_countdown <= frames {
                self.meter_countdown = 63;
                if let Some(meter) = &self.meter {
                    meter.record_block(0.0, self.meter_in_peak, self.meter_out_peak);
                }
                self.meter_in_peak = 0.0;
                self.meter_out_peak = 0.0;
            } else {
                self.meter_countdown -= frames;
            }
            return;
        }

        let latency = self.quality_latency_frames();

        for frame_idx in 0..frames {
            if (self.tgt_depth - self.cur_depth).abs() > 1e-6 {
                self.cur_depth += (self.tgt_depth - self.cur_depth) * self.param_alpha;
            } else {
                self.cur_depth = self.tgt_depth;
            }
            if (self.tgt_trim_db - self.cur_trim_db).abs() > 1e-6 {
                self.cur_trim_db += (self.tgt_trim_db - self.cur_trim_db) * self.param_alpha;
            } else {
                self.cur_trim_db = self.tgt_trim_db;
            }
            if (self.cur_trim_db - self.cached_trim_db).abs() > 1e-6 {
                self.cached_trim_db = self.cur_trim_db;
                self.cached_trim_lin = db_to_linear_f64(self.cur_trim_db) as f32;
            }
            if (self.tgt_mix - self.cur_mix).abs() > 1e-6 {
                self.cur_mix += (self.tgt_mix - self.cur_mix) * self.param_alpha;
            } else {
                self.cur_mix = self.tgt_mix;
            }
            if self.stft_warmup_remaining > 0 {
                self.stft_warmup_remaining -= 1;
                self.cur_wet = 0.0;
            } else if (self.tgt_wet - self.cur_wet).abs() > 1e-6 {
                self.cur_wet += (self.tgt_wet - self.cur_wet) * self.bypass_alpha;
            } else {
                self.cur_wet = self.tgt_wet;
            }

            let trim_lin = self.cached_trim_lin;
            let mix = self.cur_mix.clamp(0.0, 1.0) as f32;
            let bypass_wet = self.cur_wet.clamp(0.0, 1.0) as f32;
            let base = frame_idx * channels;

            let mut frame_silent = true;
            for ch in 0..channels {
                let raw = samples[base + ch];
                let x = if raw.is_finite() { raw } else { 0.0 };
                let x_abs = x.abs();
                if x_abs > self.meter_in_peak {
                    self.meter_in_peak = x_abs;
                }
                let idx = ch * MAX_FFT_SIZE + self.ring_pos;
                if x_abs < DENORMAL_FLUSH {
                    self.input_rings[idx] = 0.0;
                } else {
                    self.input_rings[idx] = x;
                    frame_silent = false;
                }
                self.dry_delay_rings[idx] = self.input_rings[idx];
            }
            if frame_silent {
                self.silent_frames = self.silent_frames.saturating_add(1);
                if self.silent_frames == MAX_FFT_SIZE * 2 {
                    self.output_accum.fill(0.0);
                    self.gain_states.fill(1.0);
                    self.last_peak_red_db = 0.0;
                }
            } else {
                self.silent_frames = 0;
            }

            self.hop_counter += 1;
            if self.hop_counter >= self.active_hop {
                self.hop_counter = 0;
                self.process_stft_hop();
            }

            let delayed_pos = (self.ring_pos + MAX_FFT_SIZE - latency) % MAX_FFT_SIZE;
            let latency_xfade = if self.latency_xfade_remaining > 0 {
                let alpha =
                    self.latency_xfade_remaining as f32 / self.latency_xfade_total.max(1) as f32;
                self.latency_xfade_remaining -= 1;
                Some((
                    alpha,
                    (self.ring_pos + MAX_FFT_SIZE - self.prev_dry_latency) % MAX_FFT_SIZE,
                ))
            } else {
                None
            };
            for ch in 0..channels {
                let ch_off = ch * MAX_FFT_SIZE;
                let out_slot = ch_off + self.ring_pos;
                let wet_suppressed = self.output_accum[out_slot];
                self.output_accum[out_slot] = 0.0;

                let mut dry_aligned = self.dry_delay_rings[ch_off + delayed_pos];
                if let Some((alpha, prev_pos)) = latency_xfade {
                    let old_dry = self.dry_delay_rings[ch_off + prev_pos];
                    dry_aligned = old_dry * alpha + dry_aligned * (1.0 - alpha);
                }
                let ch_wt = self.rt_channel_weight(ch);

                let processed = if ch_wt <= 1e-4 {
                    dry_aligned
                } else if self.settings.delta {
                    // Isolated removed resonance signal, time-aligned for null accuracy
                    (dry_aligned - wet_suppressed) * trim_lin
                } else {
                    let blended = dry_aligned * (1.0 - mix) + wet_suppressed * mix;
                    blended * trim_lin
                };

                let out = dry_aligned * (1.0 - bypass_wet) + processed * bypass_wet;
                let clean_out = if out.is_finite() {
                    if out.abs() < DENORMAL_FLUSH {
                        0.0
                    } else {
                        out
                    }
                } else {
                    0.0
                };
                samples[base + ch] = clean_out;
                let out_abs = clean_out.abs();
                if out_abs > self.meter_out_peak {
                    self.meter_out_peak = out_abs;
                }
            }

            self.ring_pos = (self.ring_pos + 1) % MAX_FFT_SIZE;
        }

        if frames > 1 || self.meter_countdown == 0 {
            self.meter_countdown = 63;
            if let Some(meter) = &self.meter {
                let effective_gr = if self.cur_wet < 0.05 {
                    0.0
                } else {
                    -self.last_peak_red_db
                };
                meter.record_block(effective_gr, self.meter_in_peak, self.meter_out_peak);
            }
            self.meter_in_peak = 0.0;
            self.meter_out_peak = 0.0;
        } else {
            self.meter_countdown -= 1;
        }
    }

    fn set_parameter(&mut self, parameter_id: u32, value: f32) -> Result<(), DspParameterError> {
        if !value.is_finite() {
            return Err(DspParameterError::InvalidValue);
        }
        match parameter_id {
            SUP_PARAM_BYPASS => {
                self.global_bypass = value >= 0.5;
                self.tgt_wet = if self.global_bypass { 0.0 } else { 1.0 };
                Ok(())
            }
            SUP_PARAM_MODE => {
                self.settings.mode = SuppressorMode::from_index(value.round().max(0.0) as usize);
                Ok(())
            }
            SUP_PARAM_QUALITY => {
                let next_idx =
                    SuppressorQuality::from_index(value.round().max(0.0) as usize).to_index();
                if next_idx != self.active_quality_idx {
                    let old_latency = self.quality_latency_frames();
                    self.active_quality_idx = next_idx;
                    self.settings.quality = SuppressorQuality::from_index(next_idx);
                    self.reconfigure_stft_preserving_history(old_latency);
                }
                Ok(())
            }
            SUP_PARAM_OVERSAMPLING => {
                let next_os = LimOversampling::from_index(value.round().max(0.0) as usize);
                if next_os != self.settings.oversampling {
                    let old_latency = self.quality_latency_frames();
                    self.settings.oversampling = next_os;
                    self.reconfigure_stft_preserving_history(old_latency);
                }
                Ok(())
            }
            SUP_PARAM_DEPTH => {
                let v = value.clamp(0.0, 10.0);
                self.settings.depth = v;
                self.tgt_depth = f64::from(v);
                Ok(())
            }
            SUP_PARAM_SHARPNESS => {
                self.settings.sharpness = value.clamp(0.0, 10.0);
                Ok(())
            }
            SUP_PARAM_SELECTIVITY => {
                self.settings.selectivity = value.clamp(0.0, 10.0);
                Ok(())
            }
            SUP_PARAM_ATTACK_MS => {
                self.settings.attack_ms = value.clamp(0.1, 200.0);
                Ok(())
            }
            SUP_PARAM_RELEASE_MS => {
                self.settings.release_ms = value.clamp(5.0, 1_000.0);
                Ok(())
            }
            SUP_PARAM_LINK => {
                self.settings.link_mode =
                    SuppressorLinkMode::from_index(value.round().max(0.0) as usize);
                Ok(())
            }
            SUP_PARAM_MS_BALANCE => {
                self.settings.ms_balance = value.clamp(-1.0, 1.0);
                Ok(())
            }
            SUP_PARAM_DELTA => {
                self.settings.delta = value >= 0.5;
                Ok(())
            }
            SUP_PARAM_TRIM_DB => {
                let v = value.clamp(-24.0, 24.0);
                self.settings.trim_db = v;
                self.tgt_trim_db = f64::from(v);
                Ok(())
            }
            SUP_PARAM_MIX => {
                let v = value.clamp(0.0, 1.0);
                self.settings.mix = v;
                self.tgt_mix = f64::from(v);
                Ok(())
            }
            SUP_PARAM_BAND_COUNT => {
                self.active_band_count =
                    (value.round().max(0.0) as usize).min(MAX_SUPPRESSOR_BANDS);
                self.weighting_dirty = [true; 4];
                Ok(())
            }
            id if (SUP_PARAM_PARTICIPATION_BASE
                ..SUP_PARAM_PARTICIPATION_BASE + MAX_SPATIAL_PARTICIPATION_CHANNELS as u32)
                .contains(&id) =>
            {
                let ch = (id - SUP_PARAM_PARTICIPATION_BASE) as usize;
                let w = value.clamp(0.0, 1.0);
                if ch < MAX_SPATIAL_PARTICIPATION_CHANNELS {
                    self.channel_weights[ch] = w;
                }
                Ok(())
            }
            id if (SUP_PARAM_BAND_BASE
                ..SUP_PARAM_BAND_BASE + (MAX_SUPPRESSOR_BANDS as u32) * SUP_BAND_STRIDE)
                .contains(&id) =>
            {
                let rel = id - SUP_PARAM_BAND_BASE;
                let idx = (rel / SUP_BAND_STRIDE) as usize;
                let field = rel % SUP_BAND_STRIDE;
                if idx >= MAX_SUPPRESSOR_BANDS {
                    return Err(DspParameterError::Unsupported);
                }
                match field {
                    SUP_BAND_FIELD_ENABLED => self.bands[idx].enabled = value >= 0.5,
                    SUP_BAND_FIELD_TYPE => {
                        self.bands[idx].filter_type =
                            EqFilterType::from_index(value.round().max(0.0) as usize)
                    }
                    SUP_BAND_FIELD_FREQ => {
                        self.bands[idx].freq_hz = value.clamp(MIN_FREQ_HZ, MAX_FREQ_HZ)
                    }
                    SUP_BAND_FIELD_SENSITIVITY => {
                        self.bands[idx].sensitivity_db = value
                            .clamp(MIN_SUPPRESSOR_SENSITIVITY_DB, MAX_SUPPRESSOR_SENSITIVITY_DB)
                    }
                    SUP_BAND_FIELD_Q => {
                        self.bands[idx].q =
                            value.clamp(MIN_SUPPRESSOR_BAND_Q, MAX_SUPPRESSOR_BAND_Q)
                    }
                    _ => return Err(DspParameterError::Unsupported),
                }
                self.weighting_dirty = [true; 4];
                Ok(())
            }
            _ => Err(DspParameterError::Unsupported),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::dsp::DspFormat;

    fn make_spec(channels: u16, max_frames: usize) -> DspProcessSpec {
        DspProcessSpec::new(
            DspFormat::new(48_000, channels).expect("valid format"),
            max_frames,
        )
        .expect("valid spec")
    }

    #[test]
    fn stft_cola_passthrough_is_bit_accurate_across_quality_and_oversampling() {
        for quality in SuppressorQuality::ALL {
            for os in LimOversampling::ALL {
                let mut settings = ResonanceSuppressorSettings {
                    quality,
                    oversampling: os,
                    depth: 0.0,
                    ..Default::default()
                };
                settings.normalize();
                let mut proc = ResonanceSuppressorProcessor::new(settings, false, None, None);
                let spec = make_spec(2, 512);
                proc.prepare(spec).expect("prepare");
                let latency = proc.quality_latency_frames();

                let total_frames = 12_288;
                let mut input = vec![0.0_f32; total_frames * 2];
                for i in 0..total_frames {
                    let t = i as f32 / 48_000.0;
                    input[i * 2] = 0.4 * (2.0 * PI * 440.0 * t).sin();
                    input[i * 2 + 1] = 0.35 * (2.0 * PI * 1_320.0 * t).cos();
                }
                let mut output = input.clone();
                for chunk in output.chunks_mut(512 * 2) {
                    let mut block = DspAudioBlock::new(chunk, spec.format()).expect("block");
                    proc.process(&mut block);
                }

                // Compare steady-state signal after initial STFT warmup (fft + latency)
                let start_check = quality.fft_size() + latency + 64;
                let mut max_err = 0.0_f32;
                for i in start_check..total_frames {
                    let ref_l = input[(i - latency) * 2];
                    let ref_r = input[(i - latency) * 2 + 1];
                    max_err = max_err
                        .max((output[i * 2] - ref_l).abs())
                        .max((output[i * 2 + 1] - ref_r).abs());
                }
                assert!(
                    max_err < 2e-5,
                    "COLA reconstruction error too large for {quality:?}/{os:?}: {max_err}"
                );
            }
        }
    }

    #[test]
    fn narrow_resonance_spike_over_broadband_bed_is_suppressed() {
        let mut settings = ResonanceSuppressorSettings {
            quality: SuppressorQuality::Normal,
            oversampling: LimOversampling::X2,
            mode: SuppressorMode::Hard,
            depth: 8.5,
            sharpness: 6.5,
            selectivity: 3.0,
            attack_ms: 1.0,
            release_ms: 40.0,
            ..Default::default()
        };
        settings.normalize();
        let meter = Arc::new(DynamicsMeterAtomics::new());
        let spectrum = Arc::new(SuppressorSpectrumAtomics::new());
        let mut proc = ResonanceSuppressorProcessor::new(
            settings,
            false,
            Some(meter.clone()),
            Some(spectrum.clone()),
        );
        let spec = make_spec(2, 512);
        proc.prepare(spec).expect("prepare");

        // Multi-harmonic broad bed + harsh piercing 3500 Hz spike
        let frames = 16_384;
        let mut buf = vec![0.0_f32; frames * 2];
        for i in 0..frames {
            let t = i as f32 / 48_000.0;
            let bed = 0.08 * (2.0 * PI * 300.0 * t).sin()
                + 0.06 * (2.0 * PI * 800.0 * t).sin()
                + 0.05 * (2.0 * PI * 1_900.0 * t).sin();
            let resonance = 0.55 * (2.0 * PI * 3_500.0 * t).sin();
            buf[i * 2] = bed + resonance;
            buf[i * 2 + 1] = bed + resonance;
        }
        let orig = buf.clone();
        for chunk in buf.chunks_mut(512 * 2) {
            let mut block = DspAudioBlock::new(chunk, spec.format()).expect("block");
            proc.process(&mut block);
        }

        // Measure 3500 Hz energy via single-bin DFT at tail of buffer
        let tail = 4096;
        let offset = frames - tail;
        let mut re_in = 0.0_f64;
        let mut im_in = 0.0_f64;
        let mut re_out = 0.0_f64;
        let mut im_out = 0.0_f64;
        for i in 0..tail {
            let angle = 2.0 * std::f64::consts::PI * 3_500.0 * ((offset + i) as f64) / 48_000.0;
            let x_in = f64::from(orig[(offset + i) * 2]);
            let x_out = f64::from(buf[(offset + i) * 2]);
            re_in += x_in * angle.cos();
            im_in += x_in * angle.sin();
            re_out += x_out * angle.cos();
            im_out += x_out * angle.sin();
        }
        let mag_in = (re_in * re_in + im_in * im_in).sqrt();
        let mag_out = (re_out * re_out + im_out * im_out).sqrt();
        let reduction_db = 20.0 * (mag_out / mag_in.max(1e-9)).log10();
        assert!(
            reduction_db < -6.0,
            "Expected strong suppression on harsh 3.5 kHz resonance, got {reduction_db:.2} dB"
        );
        assert!(spectrum.take_reading().is_some());
        let reading = meter.take_reading();
        assert!(
            reading.gr_db < -3.0,
            "Expected GR meter activity, got {:?}",
            reading.gr_db
        );
    }

    #[test]
    fn delta_mode_nulls_at_zero_depth_and_isolates_removed_resonance() {
        let settings = ResonanceSuppressorSettings {
            delta: true,
            depth: 0.0,
            ..Default::default()
        };
        let mut proc = ResonanceSuppressorProcessor::new(settings, false, None, None);
        let spec = make_spec(2, 256);
        proc.prepare(spec).expect("prepare");

        let frames = 8192;
        let mut buf = vec![0.0_f32; frames * 2];
        for i in 0..frames {
            let s = 0.5 * (2.0 * PI * 2_400.0 * (i as f32 / 48_000.0)).sin();
            buf[i * 2] = s;
            buf[i * 2 + 1] = s;
        }
        for chunk in buf.chunks_mut(256 * 2) {
            let mut block = DspAudioBlock::new(chunk, spec.format()).expect("block");
            proc.process(&mut block);
        }
        let tail_peak = buf[(frames - 2048) * 2..]
            .iter()
            .fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(
            tail_peak < 1e-4,
            "Delta with depth=0 should cancel to silence, got peak={tail_peak}"
        );

        // Increase depth live -> delta outputs isolated suppressed signal
        proc.set_parameter(SUP_PARAM_DEPTH, 8.0).expect("depth");
        let mut next = vec![0.0_f32; 4096 * 2];
        for i in 0..4096 {
            let s = 0.5 * (2.0 * PI * 2_400.0 * (i as f32 / 48_000.0)).sin();
            next[i * 2] = s;
            next[i * 2 + 1] = s;
        }
        for chunk in next.chunks_mut(256 * 2) {
            let mut block = DspAudioBlock::new(chunk, spec.format()).expect("block");
            proc.process(&mut block);
        }
        let active_peak = next[2048 * 2..]
            .iter()
            .fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(
            active_peak > 0.05,
            "Delta with depth=8 should output isolated removed energy, got peak={active_peak}"
        );
    }

    #[test]
    fn mid_side_and_per_channel_handle_six_channel_audio_without_crosstalk() {
        for link in [
            SuppressorLinkMode::Linked,
            SuppressorLinkMode::MidSide,
            SuppressorLinkMode::PerChannel,
        ] {
            let settings = ResonanceSuppressorSettings {
                link_mode: link,
                ms_balance: 0.75,
                depth: 6.0,
                ..Default::default()
            };
            let mut proc = ResonanceSuppressorProcessor::new(settings, false, None, None);
            let spec = make_spec(6, 256);
            proc.prepare(spec).expect("prepare 6ch");
            let mut buf = vec![0.0_f32; 2048 * 6];
            for i in 0..2048 {
                let s = 0.3 * (2.0 * PI * 3_000.0 * (i as f32 / 48_000.0)).sin();
                buf[i * 6] = s; // Ch 1 active only in odd/even tests
            }
            for chunk in buf.chunks_mut(256 * 6) {
                let mut block = DspAudioBlock::new(chunk, spec.format()).expect("block");
                proc.process(&mut block);
            }
            assert!(buf.iter().all(|s| s.is_finite()));
            // Unexcited channels 2..5 stay zero in Linked & PerChannel (in MidSide ch 1 pairs with ch 0)
            if link != SuppressorLinkMode::MidSide {
                for ch in 1..6 {
                    let ch_max = (0..2048)
                        .map(|i| buf[i * 6 + ch].abs())
                        .fold(0.0_f32, f32::max);
                    assert!(
                        ch_max < 1e-6,
                        "{link:?} leaked signal into ch {ch}: {ch_max}"
                    );
                }
            }
        }
    }

    #[test]
    fn low_cut_band_protects_resonance_below_cutoff_and_live_edits_work() {
        let mut settings = ResonanceSuppressorSettings {
            mode: SuppressorMode::Hard,
            depth: 9.0,
            selectivity: 2.0,
            bands: vec![SuppressorBand::new(1, EqFilterType::Hpf, 1_500.0, 0.0, 2.0)],
            ..Default::default()
        };
        settings.normalize();
        let mut proc = ResonanceSuppressorProcessor::new(settings, false, None, None);
        let spec = make_spec(2, 256);
        proc.prepare(spec).expect("prepare");

        // Low 400 Hz tone well below 1500 Hz Low Cut should pass virtually untouched
        let frames = 8192;
        let mut buf = vec![0.0_f32; frames * 2];
        for i in 0..frames {
            let s = 0.5 * (2.0 * PI * 400.0 * (i as f32 / 48_000.0)).sin();
            buf[i * 2] = s;
            buf[i * 2 + 1] = s;
        }
        let orig = buf.clone();
        for chunk in buf.chunks_mut(256 * 2) {
            let mut block = DspAudioBlock::new(chunk, spec.format()).expect("block");
            proc.process(&mut block);
        }
        let latency = proc.quality_latency_frames();
        let mut max_err = 0.0_f32;
        for i in 2048..frames {
            max_err = max_err.max((buf[i * 2] - orig[(i - latency) * 2]).abs());
        }
        assert!(
            max_err < 0.01,
            "Signal below Low Cut should be preserved untouched, max_err={max_err}"
        );

        // Live parameter updates (quality switch, weighting band edit) remain finite
        proc.set_parameter(SUP_PARAM_QUALITY, SuppressorQuality::High.to_index() as f32)
            .expect("quality");
        proc.set_parameter(SUP_PARAM_BAND_COUNT, 0.0)
            .expect("clear bands");
        let mut block = DspAudioBlock::new(&mut buf[..256 * 2], spec.format()).expect("block");
        proc.process(&mut block);
        assert!(buf[..256 * 2].iter().all(|s| s.is_finite()));
    }

    #[test]
    fn live_quality_and_oversampling_switch_preserves_continuous_audio() {
        for depth in [0.0_f32, 5.0_f32] {
            let mut settings = ResonanceSuppressorSettings {
                quality: SuppressorQuality::LowLatency,
                oversampling: LimOversampling::Off,
                depth,
                ..Default::default()
            };
            settings.normalize();
            let mut proc = ResonanceSuppressorProcessor::new(settings, false, None, None);
            let spec = make_spec(2, 256);
            proc.prepare(spec).expect("prepare");

            // Warm up >4096 frames with broadband energy + 3 kHz resonance so `dry_delay_rings`
            // and `input_rings` hold full Ultra history while non-resonant bed stays audible.
            let mut frame_cursor = 0usize;
            let mut lcg: u64 = 0x1234_5678_9abc_def0;
            let mut next_block = |p: &mut ResonanceSuppressorProcessor| -> Vec<f32> {
                let mut block_buf = vec![0.0_f32; 256 * 2];
                for i in 0..256 {
                    let t = (frame_cursor + i) as f32 / 48_000.0;
                    lcg = lcg.wrapping_mul(6364136223846793005).wrapping_add(1);
                    let noise = (((lcg >> 33) as f32) / (u32::MAX as f32) - 0.5) * 0.35;
                    let s = if depth == 0.0 {
                        0.4 * (2.0 * PI * 440.0 * t).sin()
                    } else {
                        noise + 0.25 * (2.0 * PI * 3_000.0 * t).sin()
                    };
                    block_buf[i * 2] = s;
                    block_buf[i * 2 + 1] = s;
                }
                frame_cursor += 256;
                let mut block = DspAudioBlock::new(&mut block_buf, spec.format()).expect("block");
                p.process(&mut block);
                block_buf
            };

            for _ in 0..24 {
                let _ = next_block(&mut proc);
            }

            // Switch live from LowLatency/1x directly to Ultra/4x: there must be no silence hole.
            proc.set_parameter(
                SUP_PARAM_QUALITY,
                SuppressorQuality::Ultra.to_index() as f32,
            )
            .expect("quality ultra");
            proc.set_parameter(
                SUP_PARAM_OVERSAMPLING,
                LimOversampling::X4.to_index() as f32,
            )
            .expect("oversampling x4");

            let min_expected_peak = if depth == 0.0 { 0.35 } else { 0.14 };
            for block_idx in 0..24 {
                let out = next_block(&mut proc);
                let peak = out.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
                assert!(
                    peak > min_expected_peak,
                    "live LowLatency->Ultra switch dropped audio (depth={depth}) in block {block_idx}: peak={peak}"
                );
            }
        }
    }

    #[test]
    fn shared_fft_plans_are_reused_across_prepare_calls() {
        let settings = ResonanceSuppressorSettings::default();
        let spec = make_spec(2, 256);
        let mut a = ResonanceSuppressorProcessor::new(settings.clone(), false, None, None);
        let mut b = ResonanceSuppressorProcessor::new(settings, false, None, None);
        a.prepare(spec).expect("prepare a");
        b.prepare(spec).expect("prepare b");

        for (pa, pb) in a.plans.iter().zip(b.plans.iter()) {
            assert!(Arc::ptr_eq(&pa.forward, &pb.forward));
            assert!(Arc::ptr_eq(&pa.inverse, &pb.inverse));
        }
    }

    #[test]
    fn quiescent_silence_fast_path_wakes_immediately_on_audio() {
        let mut settings = ResonanceSuppressorSettings {
            quality: SuppressorQuality::LowLatency,
            oversampling: LimOversampling::X4,
            depth: 0.0,
            ..Default::default()
        };
        settings.normalize();
        let mut proc = ResonanceSuppressorProcessor::new(settings, false, None, None);
        let spec = make_spec(2, 64);
        proc.prepare(spec).expect("prepare");
        assert!(proc.is_quiescent());

        // Idle silence blocks keep quiescent=true without distorting future audio.
        let mut silence = vec![0.0_f32; 256 * 2];
        let mut s_block = DspAudioBlock::new(&mut silence, spec.format()).expect("block");
        proc.process(&mut s_block);
        assert!(proc.is_quiescent());
        assert!(silence.iter().all(|&s| s == 0.0));

        // Feed audio -> wakes immediately, leaves quiescent, and reconstructs cleanly.
        let total_frames = 4096;
        let mut buf = vec![0.0_f32; total_frames * 2];
        for i in 0..total_frames {
            buf[i * 2] = 0.4 * (2.0 * PI * 440.0 * (i as f32 / 48_000.0)).sin();
            buf[i * 2 + 1] = buf[i * 2];
        }
        let orig = buf.clone();
        for chunk in buf.chunks_mut(64 * 2) {
            let mut block = DspAudioBlock::new(chunk, spec.format()).expect("block");
            proc.process(&mut block);
        }
        assert!(!proc.is_quiescent());
        let latency = proc.quality_latency_frames();
        let mut max_err = 0.0_f32;
        for i in (latency + 1024)..total_frames {
            max_err = max_err.max((buf[i * 2] - orig[(i - latency) * 2]).abs());
        }
        assert!(
            max_err < 2e-5,
            "waking from quiescent silence introduced reconstruction error: {max_err}"
        );
    }
}
