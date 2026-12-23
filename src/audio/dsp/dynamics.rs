//! Real-time safe, N-channel Dynamics processors inspired by FabFilter Pro-C 2 and Pro-L 2
//! with 8 compression/limiting styles, lookahead, hold, auto-release, sidechain HPF/LPF & audition,
//! 4x Catmull-Rom True Peak (ISP) detection, optional 2x/4x oversampling, and Momentary LUFS telemetry.

use super::{DspAudioBlock, DspParameterError, DspPrepareError, DspProcessSpec, DspProcessor};
use crate::cue::{
    biquad_coefficients_f64, CompStyle, CompressorSettings, DynamicsDetectorMode, DynamicsLinkMode,
    EqFilterType, LimOversampling, LimStyle, LimiterSettings,
};
use serde::{Deserialize, Serialize};
use std::f64::consts::{FRAC_1_SQRT_2, PI};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use uuid::Uuid;

pub const COMP_PARAM_BYPASS: u32 = 1;
pub const COMP_PARAM_THRESHOLD_DB: u32 = 2;
pub const COMP_PARAM_RATIO: u32 = 3;
pub const COMP_PARAM_KNEE_DB: u32 = 4;
pub const COMP_PARAM_ATTACK_MS: u32 = 5;
pub const COMP_PARAM_RELEASE_MS: u32 = 6;
pub const COMP_PARAM_MAKEUP_DB: u32 = 7;
pub const COMP_PARAM_AUTO_MAKEUP: u32 = 8;
pub const COMP_PARAM_MIX: u32 = 9;
pub const COMP_PARAM_DETECTOR: u32 = 10;
pub const COMP_PARAM_LINK: u32 = 11;
pub const COMP_PARAM_STYLE: u32 = 12;
pub const COMP_PARAM_RANGE_DB: u32 = 13;
pub const COMP_PARAM_HOLD_MS: u32 = 14;
pub const COMP_PARAM_AUTO_RELEASE: u32 = 15;
pub const COMP_PARAM_LOOKAHEAD_MS: u32 = 16;
pub const COMP_PARAM_SC_HPF_ENABLED: u32 = 17;
pub const COMP_PARAM_SC_HPF_HZ: u32 = 18;
pub const COMP_PARAM_SC_LPF_ENABLED: u32 = 19;
pub const COMP_PARAM_SC_LPF_HZ: u32 = 20;
pub const COMP_PARAM_SC_AUDITION: u32 = 21;

pub const LIM_PARAM_BYPASS: u32 = 1;
pub const LIM_PARAM_CEILING_DB: u32 = 2;
pub const LIM_PARAM_INPUT_GAIN_DB: u32 = 3;
pub const LIM_PARAM_RELEASE_MS: u32 = 4;
pub const LIM_PARAM_SOFT_CLIP: u32 = 5;
pub const LIM_PARAM_LINK: u32 = 6;
pub const LIM_PARAM_STYLE: u32 = 7;
pub const LIM_PARAM_ATTACK_MS: u32 = 8;
pub const LIM_PARAM_LOOKAHEAD_MS: u32 = 9;
pub const LIM_PARAM_TRUE_PEAK: u32 = 10;
pub const LIM_PARAM_OVERSAMPLING: u32 = 11;
pub const LIM_PARAM_AUDITION_DELTA: u32 = 12;

const SILENCE_FLOOR_LIN: f64 = 1e-12;
const DENORMAL_FLUSH: f64 = 1e-18;
const PARAM_SMOOTH_SECS: f64 = 0.025;
const BYPASS_SMOOTH_SECS: f64 = 0.010;
const RMS_WINDOW_SECS: f64 = 0.010;
const LUFS_SLOTS: usize = 40; // 40 x 10ms blocks = 400ms Momentary LUFS window

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DynamicsTelemetryTarget {
    Cue { cue_id: Uuid, slot_id: u64 },
    FxReturn { bus_id: Uuid, slot_id: u64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuppressorSpectrumData {
    pub input_bins_db: Vec<f32>,
    pub reduction_db: Vec<f32>,
}

impl SuppressorSpectrumData {
    pub fn merge_max(a: Option<Self>, b: Option<Self>) -> Option<Self> {
        match (a, b) {
            (None, None) => None,
            (Some(x), None) | (None, Some(x)) => Some(x),
            (Some(mut lhs), Some(rhs)) => {
                for (l, r) in lhs.input_bins_db.iter_mut().zip(&rhs.input_bins_db) {
                    *l = l.max(*r);
                }
                for (l, r) in lhs.reduction_db.iter_mut().zip(&rhs.reduction_db) {
                    *l = l.max(*r);
                }
                Some(lhs)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DynamicsMeterSnapshot {
    pub target: DynamicsTelemetryTarget,
    pub gr_db: f32,
    pub input_peak_db: f32,
    pub output_peak_db: f32,
    #[serde(default)]
    pub out_tp_db: f32,
    #[serde(default)]
    pub out_lufs_db: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suppressor_spectrum: Option<SuppressorSpectrumData>,
}

#[derive(Debug, Clone)]
pub struct DynamicsMeterReading {
    pub gr_db: f32,
    pub input_peak_db: f32,
    pub output_peak_db: f32,
    pub out_tp_db: f32,
    pub out_lufs_db: f32,
    pub suppressor_spectrum: Option<SuppressorSpectrumData>,
}

impl Default for DynamicsMeterReading {
    fn default() -> Self {
        Self {
            gr_db: 0.0,
            input_peak_db: -60.0,
            output_peak_db: -60.0,
            out_tp_db: -60.0,
            out_lufs_db: -70.0,
            suppressor_spectrum: None,
        }
    }
}

/// Lock-free telemetry cell shared between one RT dynamics processor and the control thread.
pub struct DynamicsMeterAtomics {
    gr_mag_db_bits: AtomicU32,
    in_peak_bits: AtomicU32,
    out_peak_bits: AtomicU32,
    out_tp_bits: AtomicU32,
    out_lufs_db_bits: AtomicU32,
}

impl DynamicsMeterAtomics {
    pub fn new() -> Self {
        Self {
            gr_mag_db_bits: AtomicU32::new(0.0_f32.to_bits()),
            in_peak_bits: AtomicU32::new(0.0_f32.to_bits()),
            out_peak_bits: AtomicU32::new(0.0_f32.to_bits()),
            out_tp_bits: AtomicU32::new(0.0_f32.to_bits()),
            out_lufs_db_bits: AtomicU32::new((-70.0_f32).to_bits()),
        }
    }

    #[inline]
    pub fn record_block(&self, gr_db: f32, in_peak: f32, out_peak: f32) {
        self.record_block_full(gr_db, in_peak, out_peak, out_peak, -70.0);
    }

    #[inline]
    pub fn record_block_full(
        &self,
        gr_db: f32,
        in_peak: f32,
        out_peak: f32,
        out_tp_lin: f32,
        out_lufs_db: f32,
    ) {
        let gr_mag = if gr_db.is_finite() {
            (-gr_db).clamp(0.0, 60.0)
        } else {
            0.0
        };
        let prev_gr = f32::from_bits(self.gr_mag_db_bits.load(Ordering::Relaxed));
        if !prev_gr.is_finite() || gr_mag > prev_gr {
            self.gr_mag_db_bits
                .store(gr_mag.to_bits(), Ordering::Relaxed);
        }

        let in_p = if in_peak.is_finite() {
            in_peak.max(0.0)
        } else {
            0.0
        };
        let prev_in = f32::from_bits(self.in_peak_bits.load(Ordering::Relaxed));
        if !prev_in.is_finite() || in_p > prev_in {
            self.in_peak_bits.store(in_p.to_bits(), Ordering::Relaxed);
        }

        let out_p = if out_peak.is_finite() {
            out_peak.max(0.0)
        } else {
            0.0
        };
        let prev_out = f32::from_bits(self.out_peak_bits.load(Ordering::Relaxed));
        if !prev_out.is_finite() || out_p > prev_out {
            self.out_peak_bits.store(out_p.to_bits(), Ordering::Relaxed);
        }

        let tp_p = if out_tp_lin.is_finite() {
            out_tp_lin.max(0.0)
        } else {
            0.0
        };
        let prev_tp = f32::from_bits(self.out_tp_bits.load(Ordering::Relaxed));
        if !prev_tp.is_finite() || tp_p > prev_tp {
            self.out_tp_bits.store(tp_p.to_bits(), Ordering::Relaxed);
        }

        let lufs = if out_lufs_db.is_finite() {
            out_lufs_db.clamp(-70.0, 0.0)
        } else {
            -70.0
        };
        self.out_lufs_db_bits
            .store(lufs.to_bits(), Ordering::Relaxed);
    }

    pub fn take_reading(&self) -> DynamicsMeterReading {
        let gr_mag = f32::from_bits(
            self.gr_mag_db_bits
                .swap(0.0_f32.to_bits(), Ordering::Relaxed),
        );
        let in_peak = f32::from_bits(self.in_peak_bits.swap(0.0_f32.to_bits(), Ordering::Relaxed));
        let out_peak = f32::from_bits(
            self.out_peak_bits
                .swap(0.0_f32.to_bits(), Ordering::Relaxed),
        );
        let out_tp = f32::from_bits(self.out_tp_bits.swap(0.0_f32.to_bits(), Ordering::Relaxed));
        let out_lufs = f32::from_bits(self.out_lufs_db_bits.load(Ordering::Relaxed));
        DynamicsMeterReading {
            gr_db: if gr_mag.is_finite() {
                -gr_mag.clamp(0.0, 60.0)
            } else {
                0.0
            },
            input_peak_db: linear_to_db_clamped(in_peak),
            output_peak_db: linear_to_db_clamped(out_peak),
            out_tp_db: linear_to_db_clamped(out_tp),
            out_lufs_db: if out_lufs.is_finite() {
                out_lufs.clamp(-70.0, 0.0)
            } else {
                -70.0
            },
            suppressor_spectrum: None,
        }
    }

    pub fn reset(&self) {
        self.gr_mag_db_bits
            .store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.in_peak_bits
            .store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.out_peak_bits
            .store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.out_tp_bits.store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.out_lufs_db_bits
            .store((-70.0_f32).to_bits(), Ordering::Relaxed);
    }
}

impl Default for DynamicsMeterAtomics {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn linear_to_db_clamped(lin: f32) -> f32 {
    if !lin.is_finite() || lin <= 1e-3 {
        -60.0
    } else {
        (20.0 * lin.log10()).clamp(-60.0, 12.0)
    }
}

#[inline]
pub(crate) fn db_to_linear_f64(db: f64) -> f64 {
    10.0_f64.powf(db / 20.0)
}

#[inline]
fn one_pole_alpha(tau_secs: f64, sample_rate_hz: f64) -> f64 {
    if tau_secs <= 0.0 || sample_rate_hz <= 0.0 {
        1.0
    } else {
        1.0 - (-1.0 / (tau_secs * sample_rate_hz)).exp()
    }
}

#[inline]
fn sanitize_sample(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct DynBiquadState {
    z1: f64,
    z2: f64,
}

impl DynBiquadState {
    #[inline]
    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    fn process(&mut self, x: f64, c: &[f64; 5]) -> f64 {
        let out = c[0] * x + self.z1;
        let z1_n = c[1] * x - c[3] * out + self.z2;
        let z2_n = c[2] * x - c[4] * out;
        self.z1 = if z1_n.abs() < DENORMAL_FLUSH {
            0.0
        } else {
            z1_n
        };
        self.z2 = if z2_n.abs() < DENORMAL_FLUSH {
            0.0
        } else {
            z2_n
        };
        out
    }
}

/// ITU-R BS.1770-4 Stage 1 high-shelf (+4 dB @ 1682 Hz) coefficients `[b0, b1, b2, a1, a2]`.
fn k_weight_stage1_coeffs(sr: f64) -> [f64; 5] {
    let f0 = 1_681.974_450_955_533;
    let g_db = 3.999_843_853_973_347;
    let q = 0.707_175_236_955_419_6;
    let vh = 10.0_f64.powf(g_db / 20.0);
    let vb = vh.powf(0.499_666_774_154_541_6);
    let k = (PI * f0 / sr.max(1000.0)).tan();
    let a0 = 1.0 + k / q + k * k;
    let b0 = (vh + vb * k / q + k * k) / a0;
    let b1 = 2.0 * (k * k - vh) / a0;
    let b2 = (vh - vb * k / q + k * k) / a0;
    let a1 = 2.0 * (k * k - 1.0) / a0;
    let a2 = (1.0 - k / q + k * k) / a0;
    [b0, b1, b2, a1, a2]
}

/// ITU-R BS.1770-4 Stage 2 RLB highpass (~38 Hz) coefficients `[b0, b1, b2, a1, a2]`.
fn k_weight_stage2_coeffs(sr: f64) -> [f64; 5] {
    let f0 = 38.135_470_876_024_44;
    let q = 0.500_327_037_323_877_3;
    let k = (PI * f0 / sr.max(1000.0)).tan();
    let a0 = 1.0 + k / q + k * k;
    let b0 = 1.0 / a0;
    let b1 = -2.0 / a0;
    let b2 = 1.0 / a0;
    let a1 = 2.0 * (k * k - 1.0) / a0;
    let a2 = (1.0 - k / q + k * k) / a0;
    [b0, b1, b2, a1, a2]
}

#[inline]
fn catmull_rom_true_peak(h: &[f32; 4]) -> f32 {
    let y0 = f64::from(h[0]);
    let y1 = f64::from(h[1]);
    let y2 = f64::from(h[2]);
    let y3 = f64::from(h[3]);
    let mut peak = y1.abs().max(y2.abs());
    let c0 = y1;
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    for &t in &[0.25_f64, 0.50, 0.75] {
        let v = (c0 + t * (c1 + t * (c2 + t * c3))).abs();
        if v > peak {
            peak = v;
        }
    }
    peak as f32
}

/// Real-time safe N-channel FabFilter Pro-C 2 style Compressor processor.
pub struct CompressorProcessor {
    settings: CompressorSettings,
    sample_rate_hz: f64,
    channels: usize,

    cur_threshold_db: f64,
    tgt_threshold_db: f64,
    cur_ratio: f64,
    tgt_ratio: f64,
    cur_knee_db: f64,
    tgt_knee_db: f64,
    cur_range_db: f64,
    tgt_range_db: f64,
    cur_makeup_db: f64,
    tgt_makeup_db: f64,
    cur_mix: f64,
    tgt_mix: f64,
    cur_wet: f64,
    tgt_wet: f64,

    param_alpha: f64,
    bypass_alpha: f64,
    rms_alpha: f64,
    attack_alpha: f64,
    release_alpha: f64,
    slow_release_alpha: f64,
    hold_frames: usize,

    delay_cap_frames: usize,
    active_lookahead_frames: usize,
    delay_buf: Vec<f32>,
    write_pos: usize,

    sc_hpf_coeffs: [f64; 5],
    sc_lpf_coeffs: [f64; 5],
    sc_hpf_states: Vec<DynBiquadState>,
    sc_lpf_states: Vec<DynBiquadState>,

    rms_sq: Vec<f64>,
    gr_db_ch: Vec<f64>,
    slow_gr_db_ch: Vec<f64>,
    hold_counters: Vec<usize>,
    link_gr_db: f64,
    link_slow_gr_db: f64,
    link_hold_counter: usize,
    meter: Arc<DynamicsMeterAtomics>,
}

impl CompressorProcessor {
    pub fn new(
        mut settings: CompressorSettings,
        bypassed: bool,
        meter: Arc<DynamicsMeterAtomics>,
    ) -> Self {
        settings.normalize();
        let makeup = f64::from(settings.effective_makeup_db());
        let wet = if bypassed { 0.0 } else { 1.0 };
        Self {
            cur_threshold_db: f64::from(settings.threshold_db),
            tgt_threshold_db: f64::from(settings.threshold_db),
            cur_ratio: f64::from(settings.ratio),
            tgt_ratio: f64::from(settings.ratio),
            cur_knee_db: f64::from(settings.knee_db),
            tgt_knee_db: f64::from(settings.knee_db),
            cur_range_db: f64::from(settings.range_db),
            tgt_range_db: f64::from(settings.range_db),
            cur_makeup_db: makeup,
            tgt_makeup_db: makeup,
            cur_mix: f64::from(settings.mix),
            tgt_mix: f64::from(settings.mix),
            cur_wet: wet,
            tgt_wet: wet,
            settings,
            sample_rate_hz: 48_000.0,
            channels: 0,
            param_alpha: 1.0,
            bypass_alpha: 1.0,
            rms_alpha: 1.0,
            attack_alpha: 1.0,
            release_alpha: 1.0,
            slow_release_alpha: 1.0,
            hold_frames: 0,
            delay_cap_frames: 0,
            active_lookahead_frames: 0,
            delay_buf: Vec::new(),
            write_pos: 0,
            sc_hpf_coeffs: [1.0, 0.0, 0.0, 0.0, 0.0],
            sc_lpf_coeffs: [1.0, 0.0, 0.0, 0.0, 0.0],
            sc_hpf_states: Vec::new(),
            sc_lpf_states: Vec::new(),
            rms_sq: Vec::new(),
            gr_db_ch: Vec::new(),
            slow_gr_db_ch: Vec::new(),
            hold_counters: Vec::new(),
            link_gr_db: 0.0,
            link_slow_gr_db: 0.0,
            link_hold_counter: 0,
            meter,
        }
    }

    fn style_multipliers(&self) -> (f64, f64, f64, f64) {
        // Returns (attack_scale, release_scale, knee_offset_db, feedback_blend)
        let knee_bonus = f64::from(self.settings.style.knee_bonus_db());
        match self.settings.style {
            CompStyle::Clean => (1.0, 1.0, knee_bonus, 0.0),
            CompStyle::Classic => (0.85, 0.90, knee_bonus, 0.25),
            CompStyle::Opto => (1.60, 2.20, knee_bonus, 0.10),
            CompStyle::Vocal => (0.75, 0.85, knee_bonus, 0.15),
            CompStyle::Mastering => (1.35, 1.45, knee_bonus, 0.05),
            CompStyle::Bus => (0.90, 0.75, knee_bonus, 0.20),
            CompStyle::Punch => (2.10, 0.70, knee_bonus, 0.10),
            CompStyle::Pumping => (0.55, 0.45, knee_bonus, 0.15),
        }
    }

    fn update_ballistics(&mut self) {
        let sr = self.sample_rate_hz.max(1.0);
        self.param_alpha = one_pole_alpha(PARAM_SMOOTH_SECS, sr);
        self.bypass_alpha = one_pole_alpha(BYPASS_SMOOTH_SECS, sr);
        self.rms_alpha = one_pole_alpha(RMS_WINDOW_SECS, sr);
        let (atk_mul, rel_mul, _, _) = self.style_multipliers();
        let atk_secs = f64::from(self.settings.attack_ms) * 0.001 * atk_mul;
        let rel_secs = f64::from(self.settings.release_ms) * 0.001 * rel_mul;
        self.attack_alpha = one_pole_alpha(atk_secs, sr);
        let fast_rel = if self.settings.auto_release {
            rel_secs * 0.45
        } else {
            rel_secs
        };
        self.release_alpha = one_pole_alpha(fast_rel, sr);
        self.slow_release_alpha = one_pole_alpha(rel_secs * 2.4, sr);
        self.hold_frames = (f64::from(self.settings.hold_ms) * 0.001 * sr).round() as usize;
        if self.delay_cap_frames > 1 {
            self.active_lookahead_frames = ((f64::from(self.settings.lookahead_ms) * 0.001 * sr)
                .round() as usize)
                .min(self.delay_cap_frames - 1);
        } else {
            self.active_lookahead_frames = 0;
        }
        self.sc_hpf_coeffs = biquad_coefficients_f64(
            EqFilterType::Hpf,
            sr,
            f64::from(self.settings.sc_hpf_hz),
            0.0,
            FRAC_1_SQRT_2,
        );
        self.sc_lpf_coeffs = biquad_coefficients_f64(
            EqFilterType::Lpf,
            sr,
            f64::from(self.settings.sc_lpf_hz),
            0.0,
            FRAC_1_SQRT_2,
        );
    }

    fn sync_targets_from_settings(&mut self) {
        self.settings.normalize();
        self.tgt_threshold_db = f64::from(self.settings.threshold_db);
        self.tgt_ratio = f64::from(self.settings.ratio);
        self.tgt_knee_db = f64::from(self.settings.knee_db);
        self.tgt_range_db = f64::from(self.settings.range_db);
        self.tgt_makeup_db = f64::from(self.settings.effective_makeup_db());
        self.tgt_mix = f64::from(self.settings.mix);
        self.update_ballistics();
    }

    #[inline]
    fn step_parameter_smoothing(&mut self) {
        let a = self.param_alpha;
        self.cur_threshold_db += (self.tgt_threshold_db - self.cur_threshold_db) * a;
        self.cur_ratio += (self.tgt_ratio - self.cur_ratio) * a;
        self.cur_knee_db += (self.tgt_knee_db - self.cur_knee_db) * a;
        self.cur_range_db += (self.tgt_range_db - self.cur_range_db) * a;
        self.cur_makeup_db += (self.tgt_makeup_db - self.cur_makeup_db) * a;
        self.cur_mix += (self.tgt_mix - self.cur_mix) * a;
        self.cur_wet += (self.tgt_wet - self.cur_wet) * self.bypass_alpha;
    }

    #[inline]
    fn filter_sidechain(&mut self, ch: usize, x: f64) -> f64 {
        let mut sc = x;
        if self.settings.sc_hpf_enabled {
            sc = self.sc_hpf_states[ch].process(sc, &self.sc_hpf_coeffs);
        }
        if self.settings.sc_lpf_enabled {
            sc = self.sc_lpf_states[ch].process(sc, &self.sc_lpf_coeffs);
        }
        sc
    }

    #[inline]
    fn step_envelope(&self, current: &mut f64, slow: &mut f64, hold_left: &mut usize, target: f64) {
        if target < *current {
            *current += (target - *current) * self.attack_alpha;
            *slow += (target - *slow) * self.attack_alpha;
            *hold_left = self.hold_frames;
        } else if *hold_left > 0 {
            *hold_left -= 1;
        } else if self.settings.auto_release || self.settings.style == CompStyle::Opto {
            *slow += (target - *slow) * self.slow_release_alpha;
            *current += (target - *current) * self.release_alpha;
            let blended = 0.55 * *slow + 0.45 * *current;
            *current = blended.min(target);
        } else {
            *current += (target - *current) * self.release_alpha;
            *slow = *current;
        }
        if current.abs() < 1e-6 && target == 0.0 {
            *current = 0.0;
            *slow = 0.0;
        }
    }
}

impl DspProcessor for CompressorProcessor {
    fn prepare(&mut self, spec: DspProcessSpec) -> Result<(), DspPrepareError> {
        let sr = f64::from(spec.format().sample_rate_hz().max(1));
        self.sample_rate_hz = sr;
        self.channels = spec.format().channels() as usize;
        self.delay_cap_frames = ((0.021 * sr).ceil() as usize).max(2);
        self.delay_buf = vec![0.0_f32; self.delay_cap_frames * self.channels];
        self.write_pos = 0;
        self.sc_hpf_states = vec![DynBiquadState::default(); self.channels];
        self.sc_lpf_states = vec![DynBiquadState::default(); self.channels];
        self.rms_sq = vec![0.0; self.channels];
        self.gr_db_ch = vec![0.0; self.channels];
        self.slow_gr_db_ch = vec![0.0; self.channels];
        self.hold_counters = vec![0; self.channels];
        self.link_gr_db = 0.0;
        self.link_slow_gr_db = 0.0;
        self.link_hold_counter = 0;
        self.sync_targets_from_settings();
        self.cur_threshold_db = self.tgt_threshold_db;
        self.cur_ratio = self.tgt_ratio;
        self.cur_knee_db = self.tgt_knee_db;
        self.cur_range_db = self.tgt_range_db;
        self.cur_makeup_db = self.tgt_makeup_db;
        self.cur_mix = self.tgt_mix;
        self.cur_wet = self.tgt_wet;
        self.meter.reset();
        Ok(())
    }

    fn set_parameter(&mut self, id: u32, value: f32) -> Result<(), DspParameterError> {
        if !value.is_finite() {
            return Err(DspParameterError::NonFinite);
        }
        match id {
            COMP_PARAM_BYPASS => {
                self.tgt_wet = if value >= 0.5 { 0.0 } else { 1.0 };
                Ok(())
            }
            COMP_PARAM_THRESHOLD_DB => {
                self.settings.threshold_db = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_RATIO => {
                self.settings.ratio = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_KNEE_DB => {
                self.settings.knee_db = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_ATTACK_MS => {
                self.settings.attack_ms = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_RELEASE_MS => {
                self.settings.release_ms = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_MAKEUP_DB => {
                self.settings.makeup_db = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_AUTO_MAKEUP => {
                self.settings.auto_makeup = value >= 0.5;
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_MIX => {
                self.settings.mix = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_DETECTOR => {
                self.settings.detector = if value >= 0.5 {
                    DynamicsDetectorMode::Peak
                } else {
                    DynamicsDetectorMode::Rms
                };
                Ok(())
            }
            COMP_PARAM_LINK => {
                self.settings.link = if value >= 0.5 {
                    DynamicsLinkMode::PerChannel
                } else {
                    DynamicsLinkMode::Linked
                };
                Ok(())
            }
            COMP_PARAM_STYLE => {
                self.settings.style = CompStyle::from_index(value.round().max(0.0) as usize);
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_RANGE_DB => {
                self.settings.range_db = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_HOLD_MS => {
                self.settings.hold_ms = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_AUTO_RELEASE => {
                self.settings.auto_release = value >= 0.5;
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_LOOKAHEAD_MS => {
                self.settings.lookahead_ms = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_SC_HPF_ENABLED => {
                self.settings.sc_hpf_enabled = value >= 0.5;
                if !self.settings.sc_hpf_enabled {
                    for s in &mut self.sc_hpf_states {
                        s.reset();
                    }
                }
                Ok(())
            }
            COMP_PARAM_SC_HPF_HZ => {
                self.settings.sc_hpf_hz = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_SC_LPF_ENABLED => {
                self.settings.sc_lpf_enabled = value >= 0.5;
                if !self.settings.sc_lpf_enabled {
                    for s in &mut self.sc_lpf_states {
                        s.reset();
                    }
                }
                Ok(())
            }
            COMP_PARAM_SC_LPF_HZ => {
                self.settings.sc_lpf_hz = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            COMP_PARAM_SC_AUDITION => {
                self.settings.sc_audition = value >= 0.5;
                Ok(())
            }
            _ => Err(DspParameterError::Unsupported),
        }
    }

    fn process(&mut self, block: &mut DspAudioBlock<'_>) {
        let total_channels = block.channels();
        let active_channels = total_channels.min(self.channels);
        if active_channels == 0 || block.frames() == 0 {
            return;
        }
        let frames = block.frames();
        let samples = block.samples_mut();
        let lookahead = self.active_lookahead_frames;
        let cap = self.delay_cap_frames.max(1);
        let read_pos = (self.write_pos + cap - lookahead) % cap;
        let (_, _, knee_bonus, fb_blend) = self.style_multipliers();

        let mut block_in_peak = 0.0_f32;
        let mut block_out_peak = 0.0_f32;
        let mut block_min_gr_db = 0.0_f64;

        let mut cur_read = read_pos;
        for frame_idx in 0..frames {
            self.step_parameter_smoothing();
            let base = frame_idx * total_channels;

            let threshold = self.cur_threshold_db as f32;
            let ratio = self.cur_ratio as f32;
            let knee = (self.cur_knee_db + knee_bonus).clamp(0.0, 30.0) as f32;
            let range = self.cur_range_db as f32;
            let makeup_db = self.cur_makeup_db;
            let mix = self.cur_mix;
            let wet = self.cur_wet;
            let det_mode = self.settings.detector;

            match self.settings.link {
                DynamicsLinkMode::Linked => {
                    let fb_lin = if fb_blend > 0.0 {
                        (1.0 - fb_blend) + fb_blend * db_to_linear_f64(self.link_gr_db)
                    } else {
                        1.0
                    };
                    let mut linked_det = 0.0_f64;
                    for ch in 0..active_channels {
                        let s = sanitize_sample(samples[base + ch]);
                        let s_abs = s.abs();
                        if s_abs > block_in_peak {
                            block_in_peak = s_abs;
                        }
                        if lookahead > 0 {
                            self.delay_buf[self.write_pos * self.channels + ch] = s;
                        }
                        let sc = self.filter_sidechain(ch, f64::from(s));
                        if self.settings.sc_audition && wet > 0.5 {
                            samples[base + ch] = sc as f32;
                        }
                        let sc_fb = sc * fb_lin;
                        let det = match det_mode {
                            DynamicsDetectorMode::Rms => {
                                let sq = &mut self.rms_sq[ch];
                                *sq += (sc_fb * sc_fb - *sq) * self.rms_alpha;
                                if *sq < SILENCE_FLOOR_LIN * SILENCE_FLOOR_LIN {
                                    *sq = 0.0;
                                }
                                sq.sqrt()
                            }
                            DynamicsDetectorMode::Peak => sc_fb.abs(),
                        };
                        if det > linked_det {
                            linked_det = det;
                        }
                    }

                    let det_db = 20.0 * linked_det.max(SILENCE_FLOOR_LIN).log10() as f32;
                    let target_gr =
                        f64::from(CompressorSettings::static_gain_reduction_with_range_db(
                            det_db, threshold, ratio, knee, range,
                        ));
                    let mut link_gr = self.link_gr_db;
                    let mut link_slow = self.link_slow_gr_db;
                    let mut link_hold = self.link_hold_counter;
                    self.step_envelope(&mut link_gr, &mut link_slow, &mut link_hold, target_gr);
                    self.link_gr_db = link_gr;
                    self.link_slow_gr_db = link_slow;
                    self.link_hold_counter = link_hold;
                    self.gr_db_ch.fill(link_gr);
                    if link_gr < block_min_gr_db {
                        block_min_gr_db = link_gr;
                    }

                    if self.settings.sc_audition && wet > 0.5 {
                        for ch in 0..active_channels {
                            let o_abs = samples[base + ch].abs();
                            if o_abs > block_out_peak {
                                block_out_peak = o_abs;
                            }
                        }
                    } else {
                        let comp_gain = db_to_linear_f64(link_gr + makeup_db);
                        let effective_gain = (1.0 - wet) + wet * ((1.0 - mix) + mix * comp_gain);
                        for ch in 0..active_channels {
                            let delayed = if lookahead > 0 {
                                self.delay_buf[cur_read * self.channels + ch]
                            } else {
                                sanitize_sample(samples[base + ch])
                            };
                            let out = (f64::from(delayed) * effective_gain) as f32;
                            samples[base + ch] = out;
                            let o_abs = out.abs();
                            if o_abs > block_out_peak {
                                block_out_peak = o_abs;
                            }
                        }
                    }
                }
                DynamicsLinkMode::PerChannel => {
                    for ch in 0..active_channels {
                        let dry_f32 = sanitize_sample(samples[base + ch]);
                        let s_abs = dry_f32.abs();
                        if s_abs > block_in_peak {
                            block_in_peak = s_abs;
                        }
                        if lookahead > 0 {
                            self.delay_buf[self.write_pos * self.channels + ch] = dry_f32;
                        }
                        let sc = self.filter_sidechain(ch, f64::from(dry_f32));
                        let fb_lin = if fb_blend > 0.0 {
                            (1.0 - fb_blend) + fb_blend * db_to_linear_f64(self.gr_db_ch[ch])
                        } else {
                            1.0
                        };
                        let sc_fb = sc * fb_lin;
                        let det = match det_mode {
                            DynamicsDetectorMode::Rms => {
                                let sq = &mut self.rms_sq[ch];
                                *sq += (sc_fb * sc_fb - *sq) * self.rms_alpha;
                                if *sq < SILENCE_FLOOR_LIN * SILENCE_FLOOR_LIN {
                                    *sq = 0.0;
                                }
                                sq.sqrt()
                            }
                            DynamicsDetectorMode::Peak => sc_fb.abs(),
                        };
                        let det_db = 20.0 * det.max(SILENCE_FLOOR_LIN).log10() as f32;
                        let target_gr =
                            f64::from(CompressorSettings::static_gain_reduction_with_range_db(
                                det_db, threshold, ratio, knee, range,
                            ));
                        let mut gr = self.gr_db_ch[ch];
                        let mut slow_gr = self.slow_gr_db_ch[ch];
                        let mut hold_left = self.hold_counters[ch];
                        self.step_envelope(&mut gr, &mut slow_gr, &mut hold_left, target_gr);
                        self.gr_db_ch[ch] = gr;
                        self.slow_gr_db_ch[ch] = slow_gr;
                        self.hold_counters[ch] = hold_left;
                        if gr < block_min_gr_db {
                            block_min_gr_db = gr;
                        }

                        if self.settings.sc_audition && wet > 0.5 {
                            let out = sc as f32;
                            samples[base + ch] = out;
                            let o_abs = out.abs();
                            if o_abs > block_out_peak {
                                block_out_peak = o_abs;
                            }
                        } else {
                            let delayed = if lookahead > 0 {
                                self.delay_buf[cur_read * self.channels + ch]
                            } else {
                                dry_f32
                            };
                            let comp_gain = db_to_linear_f64(gr + makeup_db);
                            let effective_gain =
                                (1.0 - wet) + wet * ((1.0 - mix) + mix * comp_gain);
                            let out = (f64::from(delayed) * effective_gain) as f32;
                            samples[base + ch] = out;
                            let o_abs = out.abs();
                            if o_abs > block_out_peak {
                                block_out_peak = o_abs;
                            }
                        }
                    }
                    self.link_gr_db = block_min_gr_db;
                }
            }

            self.write_pos += 1;
            if self.write_pos >= cap {
                self.write_pos = 0;
            }
            cur_read += 1;
            if cur_read >= cap {
                cur_read = 0;
            }
        }

        self.meter.record_block(
            (block_min_gr_db * self.cur_wet) as f32,
            block_in_peak,
            block_out_peak,
        );
    }

    fn reset_state(&mut self) {
        self.rms_sq.fill(0.0);
        self.gr_db_ch.fill(0.0);
        self.slow_gr_db_ch.fill(0.0);
        self.hold_counters.fill(0);
        self.link_gr_db = 0.0;
        self.link_slow_gr_db = 0.0;
        self.link_hold_counter = 0;
        self.delay_buf.fill(0.0);
        self.write_pos = 0;
        for s in &mut self.sc_hpf_states {
            s.reset();
        }
        for s in &mut self.sc_lpf_states {
            s.reset();
        }
        self.cur_threshold_db = self.tgt_threshold_db;
        self.cur_ratio = self.tgt_ratio;
        self.cur_knee_db = self.tgt_knee_db;
        self.cur_range_db = self.tgt_range_db;
        self.cur_makeup_db = self.tgt_makeup_db;
        self.cur_mix = self.tgt_mix;
        self.cur_wet = self.tgt_wet;
        self.meter.reset();
    }

    fn is_quiescent(&self) -> bool {
        self.link_gr_db.abs() < 1e-4
            && self.gr_db_ch.iter().all(|g| g.abs() < 1e-4)
            && self.rms_sq.iter().all(|s| *s < 1e-12)
            && self.delay_buf.iter().all(|s| s.abs() < 1e-7)
    }
}

/// Fixed-capacity ring monotonic deque for O(1) sliding lookahead peak detection without heap ops.
struct FixedMaxDeque {
    buf: Box<[(u64, f32)]>,
    head: usize,
    len: usize,
}

impl FixedMaxDeque {
    fn new(window_len: usize) -> Self {
        let cap = window_len.saturating_add(1).max(2);
        Self {
            buf: vec![(0, 0.0); cap].into_boxed_slice(),
            head: 0,
            len: 0,
        }
    }

    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    #[inline]
    fn push_and_max(&mut self, index: u64, value: f32, window_len: u64) -> f32 {
        let cap = self.buf.len();
        let min_valid = index.saturating_sub(window_len);
        while self.len > 0 && self.buf[self.head].0 < min_valid {
            self.head = (self.head + 1) % cap;
            self.len -= 1;
        }
        while self.len > 0 {
            let back_idx = (self.head + self.len - 1) % cap;
            if self.buf[back_idx].1 <= value {
                self.len -= 1;
            } else {
                break;
            }
        }
        if self.len < cap {
            let insert_idx = (self.head + self.len) % cap;
            self.buf[insert_idx] = (index, value);
            self.len += 1;
        }
        self.buf[self.head].1
    }
}

/// Real-time safe N-channel FabFilter Pro-L 2 style Mastering Lookahead True Peak Limiter.
pub struct LimiterProcessor {
    settings: LimiterSettings,
    sample_rate_hz: f64,
    channels: usize,

    delay_cap_frames: usize,
    lookahead_frames: usize,
    delay_lines: Vec<f32>,
    write_pos: usize,
    frame_counter: u64,
    deques: Vec<FixedMaxDeque>,

    tp_in_hist: Vec<[f32; 4]>,
    tp_out_hist: Vec<[f32; 4]>,
    prev_attenuated: Vec<f32>,

    cur_ceiling_db: f64,
    tgt_ceiling_db: f64,
    cur_input_gain_db: f64,
    tgt_input_gain_db: f64,
    cur_wet: f64,
    tgt_wet: f64,

    param_alpha: f64,
    bypass_alpha: f64,
    attack_alpha: f64,
    release_alpha: f64,
    slow_release_alpha: f64,

    gr_db_ch: Vec<f64>,
    slow_gr_db_ch: Vec<f64>,
    link_gr_db: f64,
    link_slow_gr_db: f64,

    // ITU-R BS.1770 K-Weighted Momentary LUFS state
    kw_s1_coeffs: [f64; 5],
    kw_s2_coeffs: [f64; 5],
    kw_s1_states: Vec<DynBiquadState>,
    kw_s2_states: Vec<DynBiquadState>,
    lufs_block_frames: usize,
    lufs_frame_acc_count: usize,
    lufs_frame_acc_sum: f64,
    lufs_ring: [f64; LUFS_SLOTS],
    lufs_ring_pos: usize,
    cur_lufs_db: f32,

    meter: Arc<DynamicsMeterAtomics>,
}

impl LimiterProcessor {
    pub fn new(
        mut settings: LimiterSettings,
        bypassed: bool,
        meter: Arc<DynamicsMeterAtomics>,
    ) -> Self {
        settings.normalize();
        let wet = if bypassed { 0.0 } else { 1.0 };
        Self {
            cur_ceiling_db: f64::from(settings.ceiling_db),
            tgt_ceiling_db: f64::from(settings.ceiling_db),
            cur_input_gain_db: f64::from(settings.input_gain_db),
            tgt_input_gain_db: f64::from(settings.input_gain_db),
            cur_wet: wet,
            tgt_wet: wet,
            settings,
            sample_rate_hz: 48_000.0,
            channels: 0,
            delay_cap_frames: 0,
            lookahead_frames: 0,
            delay_lines: Vec::new(),
            write_pos: 0,
            frame_counter: 0,
            deques: Vec::new(),
            tp_in_hist: Vec::new(),
            tp_out_hist: Vec::new(),
            prev_attenuated: Vec::new(),
            param_alpha: 1.0,
            bypass_alpha: 1.0,
            attack_alpha: 1.0,
            release_alpha: 1.0,
            slow_release_alpha: 1.0,
            gr_db_ch: Vec::new(),
            slow_gr_db_ch: Vec::new(),
            link_gr_db: 0.0,
            link_slow_gr_db: 0.0,
            kw_s1_coeffs: [1.0, 0.0, 0.0, 0.0, 0.0],
            kw_s2_coeffs: [1.0, 0.0, 0.0, 0.0, 0.0],
            kw_s1_states: Vec::new(),
            kw_s2_states: Vec::new(),
            lufs_block_frames: 480,
            lufs_frame_acc_count: 0,
            lufs_frame_acc_sum: 0.0,
            lufs_ring: [0.0; LUFS_SLOTS],
            lufs_ring_pos: 0,
            cur_lufs_db: -70.0,
            meter,
        }
    }

    fn style_profile(&self) -> (f64, f64, f64) {
        // (attack_scale, release_scale, slow_blend)
        match self.settings.style {
            LimStyle::Transparent => (0.85, 1.35, 0.55),
            LimStyle::Punchy => (1.50, 0.75, 0.25),
            LimStyle::Dynamic => (1.25, 1.15, 0.40),
            LimStyle::Allround => (1.0, 1.0, 0.45),
            LimStyle::Aggressive => (0.55, 0.50, 0.15),
            LimStyle::Modern => (0.75, 0.85, 0.50),
            LimStyle::Bus => (1.10, 1.10, 0.35),
            LimStyle::Safe => (0.35, 1.50, 0.65),
        }
    }

    fn update_ballistics(&mut self) {
        let sr = self.sample_rate_hz.max(1.0);
        self.param_alpha = one_pole_alpha(PARAM_SMOOTH_SECS, sr);
        self.bypass_alpha = one_pole_alpha(BYPASS_SMOOTH_SECS, sr);
        if self.delay_cap_frames > 1 {
            self.lookahead_frames = ((f64::from(self.settings.lookahead_ms) * 0.001 * sr).round()
                as usize)
                .min(self.delay_cap_frames - 1);
        } else {
            self.lookahead_frames = 0;
        }
        let (atk_scale, rel_scale, _) = self.style_profile();
        let user_atk = f64::from(self.settings.attack_ms) * 0.001 * atk_scale;
        let la_atk = if self.lookahead_frames > 0 {
            f64::from(self.settings.lookahead_ms) * 0.001 * 0.35
        } else {
            0.00004
        };
        let eff_atk = user_atk.min(la_atk.max(0.00005)).max(0.00004);
        self.attack_alpha = one_pole_alpha(eff_atk, sr);
        let eff_rel = f64::from(self.settings.release_ms) * 0.001 * rel_scale;
        self.release_alpha = one_pole_alpha(eff_rel, sr);
        self.slow_release_alpha = one_pole_alpha(eff_rel * 2.8, sr);
    }

    fn sync_targets_from_settings(&mut self) {
        self.settings.normalize();
        self.tgt_ceiling_db = f64::from(self.settings.ceiling_db);
        self.tgt_input_gain_db = f64::from(self.settings.input_gain_db);
        self.update_ballistics();
    }

    #[inline]
    fn apply_ceiling_safety(sample: f32, ceiling_lin: f32, soft_clip: bool) -> f32 {
        let abs = sample.abs();
        if abs <= ceiling_lin {
            return sample;
        }
        if soft_clip {
            let knee_start = ceiling_lin * 0.85;
            if abs <= knee_start {
                sample
            } else {
                let headroom = (ceiling_lin - knee_start).max(1e-7);
                let shaped = knee_start + headroom * ((abs - knee_start) / headroom).tanh();
                sample.signum() * shaped.min(ceiling_lin)
            }
        } else {
            sample.clamp(-ceiling_lin, ceiling_lin)
        }
    }

    #[inline]
    fn step_limiter_gr(&self, cur: &mut f64, slow: &mut f64, target: f64, slow_blend: f64) {
        if target < *cur {
            *cur += (target - *cur) * self.attack_alpha;
            *slow += (target - *slow) * self.attack_alpha;
        } else {
            *slow += (target - *slow) * self.slow_release_alpha;
            *cur += (target - *cur) * self.release_alpha;
            *cur = (*cur * (1.0 - slow_blend) + *slow * slow_blend).min(target);
        }
        if cur.abs() < 1e-6 && target == 0.0 {
            *cur = 0.0;
            *slow = 0.0;
        }
    }

    #[inline]
    fn push_lufs_frame(&mut self, frame_sq_sum: f64) {
        self.lufs_frame_acc_sum += frame_sq_sum;
        self.lufs_frame_acc_count += 1;
        if self.lufs_frame_acc_count >= self.lufs_block_frames.max(1) {
            let mean_sq = self.lufs_frame_acc_sum / (self.lufs_frame_acc_count as f64);
            self.lufs_ring[self.lufs_ring_pos] = mean_sq;
            self.lufs_ring_pos = (self.lufs_ring_pos + 1) % LUFS_SLOTS;
            self.lufs_frame_acc_sum = 0.0;
            self.lufs_frame_acc_count = 0;
            let avg_power = self.lufs_ring.iter().sum::<f64>() / (LUFS_SLOTS as f64);
            self.cur_lufs_db = if avg_power <= 1e-10 {
                -70.0
            } else {
                (-0.691 + 10.0 * avg_power.log10()).clamp(-70.0, 0.0) as f32
            };
        }
    }
}

impl DspProcessor for LimiterProcessor {
    fn prepare(&mut self, spec: DspProcessSpec) -> Result<(), DspPrepareError> {
        self.settings.normalize();
        let sr = f64::from(spec.format().sample_rate_hz().max(1));
        self.sample_rate_hz = sr;
        self.channels = spec.format().channels() as usize;
        self.delay_cap_frames = ((0.011 * sr).ceil() as usize).max(2);
        self.delay_lines = vec![0.0; self.delay_cap_frames * self.channels];
        self.write_pos = 0;
        self.frame_counter = 0;
        self.deques = (0..self.channels)
            .map(|_| FixedMaxDeque::new(self.delay_cap_frames))
            .collect();
        self.tp_in_hist = vec![[0.0; 4]; self.channels];
        self.tp_out_hist = vec![[0.0; 4]; self.channels];
        self.prev_attenuated = vec![0.0; self.channels];
        self.gr_db_ch = vec![0.0; self.channels];
        self.slow_gr_db_ch = vec![0.0; self.channels];
        self.link_gr_db = 0.0;
        self.link_slow_gr_db = 0.0;
        self.kw_s1_coeffs = k_weight_stage1_coeffs(sr);
        self.kw_s2_coeffs = k_weight_stage2_coeffs(sr);
        self.kw_s1_states = vec![DynBiquadState::default(); self.channels];
        self.kw_s2_states = vec![DynBiquadState::default(); self.channels];
        self.lufs_block_frames = (sr * 0.010).round().max(1.0) as usize;
        self.lufs_frame_acc_count = 0;
        self.lufs_frame_acc_sum = 0.0;
        self.lufs_ring = [0.0; LUFS_SLOTS];
        self.lufs_ring_pos = 0;
        self.cur_lufs_db = -70.0;
        self.sync_targets_from_settings();
        self.cur_ceiling_db = self.tgt_ceiling_db;
        self.cur_input_gain_db = self.tgt_input_gain_db;
        self.cur_wet = self.tgt_wet;
        self.meter.reset();
        Ok(())
    }

    fn set_parameter(&mut self, id: u32, value: f32) -> Result<(), DspParameterError> {
        if !value.is_finite() {
            return Err(DspParameterError::NonFinite);
        }
        match id {
            LIM_PARAM_BYPASS => {
                self.tgt_wet = if value >= 0.5 { 0.0 } else { 1.0 };
                Ok(())
            }
            LIM_PARAM_CEILING_DB => {
                self.settings.ceiling_db = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            LIM_PARAM_INPUT_GAIN_DB => {
                self.settings.input_gain_db = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            LIM_PARAM_RELEASE_MS => {
                self.settings.release_ms = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            LIM_PARAM_SOFT_CLIP => {
                self.settings.soft_clip = value >= 0.5;
                Ok(())
            }
            LIM_PARAM_LINK => {
                self.settings.link = if value >= 0.5 {
                    DynamicsLinkMode::PerChannel
                } else {
                    DynamicsLinkMode::Linked
                };
                Ok(())
            }
            LIM_PARAM_STYLE => {
                self.settings.style = LimStyle::from_index(value.round().max(0.0) as usize);
                self.sync_targets_from_settings();
                Ok(())
            }
            LIM_PARAM_ATTACK_MS => {
                self.settings.attack_ms = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            LIM_PARAM_LOOKAHEAD_MS => {
                self.settings.lookahead_ms = value;
                self.sync_targets_from_settings();
                Ok(())
            }
            LIM_PARAM_TRUE_PEAK => {
                self.settings.true_peak = value >= 0.5;
                Ok(())
            }
            LIM_PARAM_OVERSAMPLING => {
                self.settings.oversampling =
                    LimOversampling::from_index(value.round().max(0.0) as usize);
                Ok(())
            }
            LIM_PARAM_AUDITION_DELTA => {
                self.settings.audition_delta = value >= 0.5;
                Ok(())
            }
            _ => Err(DspParameterError::Unsupported),
        }
    }

    fn process(&mut self, block: &mut DspAudioBlock<'_>) {
        let total_channels = block.channels();
        let active_channels = total_channels.min(self.channels);
        if active_channels == 0 || block.frames() == 0 {
            return;
        }
        let frames = block.frames();
        let samples = block.samples_mut();
        let lookahead = self.lookahead_frames;
        let window_u64 = lookahead as u64;
        let cap = self.delay_cap_frames.max(1);
        let (_, _, slow_blend) = self.style_profile();
        let os_factor = self.settings.oversampling.factor();
        let true_peak = self.settings.true_peak;
        let mut read_pos = (self.write_pos + cap - lookahead) % cap;

        let mut block_in_peak = 0.0_f32;
        let mut block_out_peak = 0.0_f32;
        let mut block_out_tp = 0.0_f32;
        let mut block_min_gr_db = 0.0_f64;

        for frame_idx in 0..frames {
            self.cur_ceiling_db += (self.tgt_ceiling_db - self.cur_ceiling_db) * self.param_alpha;
            self.cur_input_gain_db +=
                (self.tgt_input_gain_db - self.cur_input_gain_db) * self.param_alpha;
            self.cur_wet += (self.tgt_wet - self.cur_wet) * self.bypass_alpha;

            let in_gain = db_to_linear_f64(self.cur_input_gain_db);
            let ceiling_db = self.cur_ceiling_db;
            let ceiling_lin = db_to_linear_f64(ceiling_db) as f32;
            let wet = self.cur_wet;
            let base = frame_idx * total_channels;
            let f_id = self.frame_counter;
            self.frame_counter = self.frame_counter.wrapping_add(1);

            match self.settings.link {
                DynamicsLinkMode::Linked => {
                    let mut frame_driven_peak = 0.0_f32;
                    for ch in 0..active_channels {
                        let raw = sanitize_sample(samples[base + ch]);
                        let driven = (f64::from(raw) * in_gain) as f32;
                        let h = &mut self.tp_in_hist[ch];
                        h[0] = h[1];
                        h[1] = h[2];
                        h[2] = h[3];
                        h[3] = driven;
                        let d_abs = if true_peak {
                            catmull_rom_true_peak(h).max(driven.abs())
                        } else {
                            driven.abs()
                        };
                        if d_abs > frame_driven_peak {
                            frame_driven_peak = d_abs;
                        }
                        if driven.abs() > block_in_peak {
                            block_in_peak = driven.abs();
                        }
                    }

                    let peak_ahead = if lookahead > 0 {
                        self.deques[0].push_and_max(f_id, frame_driven_peak, window_u64)
                    } else {
                        frame_driven_peak
                    };
                    let peak_db = 20.0 * f64::from(peak_ahead).max(SILENCE_FLOOR_LIN).log10();
                    let target_gr = (ceiling_db - peak_db).min(0.0);
                    let mut link_gr = self.link_gr_db;
                    let mut link_slow = self.link_slow_gr_db;
                    self.step_limiter_gr(&mut link_gr, &mut link_slow, target_gr, slow_blend);
                    self.link_gr_db = link_gr;
                    self.link_slow_gr_db = link_slow;
                    self.gr_db_ch.fill(link_gr);
                    if link_gr < block_min_gr_db {
                        block_min_gr_db = link_gr;
                    }

                    let gr_lin = db_to_linear_f64(link_gr);
                    let mut lufs_sq_sum = 0.0_f64;
                    for ch in 0..active_channels {
                        let raw = sanitize_sample(samples[base + ch]);
                        let driven = (f64::from(raw) * in_gain) as f32;
                        let delayed_driven = if lookahead > 0 {
                            self.delay_lines[self.write_pos * self.channels + ch] = driven;
                            self.delay_lines[read_pos * self.channels + ch]
                        } else {
                            driven
                        };
                        let attenuated = (f64::from(delayed_driven) * gr_lin) as f32;
                        let limited = if os_factor > 1 {
                            let prev_a = self.prev_attenuated[ch];
                            let mut acc = 0.0_f32;
                            for sub in 1..=os_factor {
                                let t = sub as f32 / os_factor as f32;
                                let interp = prev_a + (attenuated - prev_a) * t;
                                acc += Self::apply_ceiling_safety(
                                    interp,
                                    ceiling_lin,
                                    self.settings.soft_clip,
                                );
                            }
                            self.prev_attenuated[ch] = attenuated;
                            (acc / os_factor as f32).clamp(-ceiling_lin, ceiling_lin)
                        } else {
                            self.prev_attenuated[ch] = attenuated;
                            Self::apply_ceiling_safety(
                                attenuated,
                                ceiling_lin,
                                self.settings.soft_clip,
                            )
                        };

                        let oh = &mut self.tp_out_hist[ch];
                        oh[0] = oh[1];
                        oh[1] = oh[2];
                        oh[2] = oh[3];
                        oh[3] = limited;
                        let tp = catmull_rom_true_peak(oh);
                        if tp > block_out_tp {
                            block_out_tp = tp;
                        }

                        let dry_aligned = if lookahead > 0 {
                            (f64::from(delayed_driven) / in_gain.max(1e-9)) as f32
                        } else {
                            raw
                        };
                        let wet_sig = if self.settings.audition_delta {
                            delayed_driven - limited
                        } else {
                            limited
                        };
                        let out = (f64::from(dry_aligned) * (1.0 - wet) + f64::from(wet_sig) * wet)
                            as f32;
                        samples[base + ch] = out;
                        let o_abs = out.abs();
                        if o_abs > block_out_peak {
                            block_out_peak = o_abs;
                        }

                        let k1 =
                            self.kw_s1_states[ch].process(f64::from(limited), &self.kw_s1_coeffs);
                        let k2 = self.kw_s2_states[ch].process(k1, &self.kw_s2_coeffs);
                        lufs_sq_sum += k2 * k2;
                    }
                    self.push_lufs_frame(lufs_sq_sum);
                }
                DynamicsLinkMode::PerChannel => {
                    let mut lufs_sq_sum = 0.0_f64;
                    for ch in 0..active_channels {
                        let raw = sanitize_sample(samples[base + ch]);
                        let driven = (f64::from(raw) * in_gain) as f32;
                        let h = &mut self.tp_in_hist[ch];
                        h[0] = h[1];
                        h[1] = h[2];
                        h[2] = h[3];
                        h[3] = driven;
                        let d_abs = if true_peak {
                            catmull_rom_true_peak(h).max(driven.abs())
                        } else {
                            driven.abs()
                        };
                        if driven.abs() > block_in_peak {
                            block_in_peak = driven.abs();
                        }

                        let peak_ahead = if lookahead > 0 {
                            self.deques[ch].push_and_max(f_id, d_abs, window_u64)
                        } else {
                            d_abs
                        };
                        let peak_db = 20.0 * f64::from(peak_ahead).max(SILENCE_FLOOR_LIN).log10();
                        let target_gr = (ceiling_db - peak_db).min(0.0);
                        let mut gr = self.gr_db_ch[ch];
                        let mut slow_gr = self.slow_gr_db_ch[ch];
                        self.step_limiter_gr(&mut gr, &mut slow_gr, target_gr, slow_blend);
                        self.gr_db_ch[ch] = gr;
                        self.slow_gr_db_ch[ch] = slow_gr;
                        if gr < block_min_gr_db {
                            block_min_gr_db = gr;
                        }

                        let delayed_driven = if lookahead > 0 {
                            self.delay_lines[self.write_pos * self.channels + ch] = driven;
                            self.delay_lines[read_pos * self.channels + ch]
                        } else {
                            driven
                        };
                        let attenuated = (f64::from(delayed_driven) * db_to_linear_f64(gr)) as f32;
                        let limited = if os_factor > 1 {
                            let prev_a = self.prev_attenuated[ch];
                            let mut acc = 0.0_f32;
                            for sub in 1..=os_factor {
                                let t = sub as f32 / os_factor as f32;
                                let interp = prev_a + (attenuated - prev_a) * t;
                                acc += Self::apply_ceiling_safety(
                                    interp,
                                    ceiling_lin,
                                    self.settings.soft_clip,
                                );
                            }
                            self.prev_attenuated[ch] = attenuated;
                            (acc / os_factor as f32).clamp(-ceiling_lin, ceiling_lin)
                        } else {
                            self.prev_attenuated[ch] = attenuated;
                            Self::apply_ceiling_safety(
                                attenuated,
                                ceiling_lin,
                                self.settings.soft_clip,
                            )
                        };

                        let oh = &mut self.tp_out_hist[ch];
                        oh[0] = oh[1];
                        oh[1] = oh[2];
                        oh[2] = oh[3];
                        oh[3] = limited;
                        let tp = catmull_rom_true_peak(oh);
                        if tp > block_out_tp {
                            block_out_tp = tp;
                        }

                        let dry_aligned = if lookahead > 0 {
                            (f64::from(delayed_driven) / in_gain.max(1e-9)) as f32
                        } else {
                            raw
                        };
                        let wet_sig = if self.settings.audition_delta {
                            delayed_driven - limited
                        } else {
                            limited
                        };
                        let out = (f64::from(dry_aligned) * (1.0 - wet) + f64::from(wet_sig) * wet)
                            as f32;
                        samples[base + ch] = out;
                        let o_abs = out.abs();
                        if o_abs > block_out_peak {
                            block_out_peak = o_abs;
                        }

                        let k1 =
                            self.kw_s1_states[ch].process(f64::from(limited), &self.kw_s1_coeffs);
                        let k2 = self.kw_s2_states[ch].process(k1, &self.kw_s2_coeffs);
                        lufs_sq_sum += k2 * k2;
                    }
                    self.link_gr_db = block_min_gr_db;
                    self.push_lufs_frame(lufs_sq_sum);
                }
            }

            if self.delay_cap_frames > 0 {
                self.write_pos += 1;
                if self.write_pos >= cap {
                    self.write_pos = 0;
                }
                read_pos += 1;
                if read_pos >= cap {
                    read_pos = 0;
                }
            }
        }

        self.meter.record_block_full(
            (block_min_gr_db * self.cur_wet) as f32,
            block_in_peak,
            block_out_peak,
            block_out_tp,
            self.cur_lufs_db,
        );
    }

    fn reset_state(&mut self) {
        self.delay_lines.fill(0.0);
        self.write_pos = 0;
        self.frame_counter = 0;
        for d in &mut self.deques {
            d.clear();
        }
        self.tp_in_hist.fill([0.0; 4]);
        self.tp_out_hist.fill([0.0; 4]);
        self.prev_attenuated.fill(0.0);
        self.gr_db_ch.fill(0.0);
        self.slow_gr_db_ch.fill(0.0);
        self.link_gr_db = 0.0;
        self.link_slow_gr_db = 0.0;
        for s in &mut self.kw_s1_states {
            s.reset();
        }
        for s in &mut self.kw_s2_states {
            s.reset();
        }
        self.lufs_frame_acc_count = 0;
        self.lufs_frame_acc_sum = 0.0;
        self.lufs_ring = [0.0; LUFS_SLOTS];
        self.lufs_ring_pos = 0;
        self.cur_lufs_db = -70.0;
        self.cur_ceiling_db = self.tgt_ceiling_db;
        self.cur_input_gain_db = self.tgt_input_gain_db;
        self.cur_wet = self.tgt_wet;
        self.meter.reset();
    }

    fn is_quiescent(&self) -> bool {
        self.link_gr_db.abs() < 1e-4
            && self.gr_db_ch.iter().all(|g| g.abs() < 1e-4)
            && self.delay_lines.iter().all(|s| s.abs() < 1e-7)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::dsp::DspFormat;

    #[test]
    fn compressor_reduces_peaks_above_threshold_and_preserves_multichannel_order() {
        let format = DspFormat::new(48_000, 3).unwrap();
        let spec = DspProcessSpec::new(format, 64).unwrap();
        let meter = Arc::new(DynamicsMeterAtomics::new());
        let settings = CompressorSettings {
            threshold_db: -20.0,
            ratio: 4.0,
            knee_db: 0.0,
            attack_ms: 1.0,
            release_ms: 50.0,
            makeup_db: 0.0,
            auto_makeup: false,
            mix: 1.0,
            detector: DynamicsDetectorMode::Peak,
            link: DynamicsLinkMode::Linked,
            ..CompressorSettings::default()
        };
        let mut comp = CompressorProcessor::new(settings, false, meter.clone());
        comp.prepare(spec).unwrap();

        let mut buf = vec![0.0_f32; 64 * 3];
        for _ in 0..8 {
            for f in 0..64 {
                buf[f * 3] = 0.8;
                buf[f * 3 + 1] = -0.4;
                buf[f * 3 + 2] = 0.0;
            }
            let mut block = DspAudioBlock::new(&mut buf, format).unwrap();
            comp.process(&mut block);
        }

        // Ch0 and Ch1 compressed equally in Linked mode; silent Ch2 remains silent.
        let last_ch0 = buf[63 * 3];
        let last_ch1 = buf[63 * 3 + 1];
        let last_ch2 = buf[63 * 3 + 2];
        assert!(last_ch0 < 0.35 && last_ch0 > 0.05);
        assert!((last_ch1 / last_ch0 + 0.5).abs() < 1e-4);
        assert_eq!(last_ch2, 0.0);

        let reading = meter.take_reading();
        assert!(reading.gr_db < -6.0);
    }

    #[test]
    fn pro_c2_range_limit_and_sidechain_hpf_prevent_sub_bass_trigger() {
        let format = DspFormat::new(48_000, 1).unwrap();
        let spec = DspProcessSpec::new(format, 64).unwrap();
        let meter = Arc::new(DynamicsMeterAtomics::new());

        // 1. Range limits GR cleanly to -3 dB even when input is 30 dB over threshold.
        let range_settings = CompressorSettings {
            threshold_db: -40.0,
            ratio: 20.0,
            knee_db: 0.0,
            range_db: 3.0,
            attack_ms: 0.2,
            detector: DynamicsDetectorMode::Peak,
            ..CompressorSettings::default()
        };
        let mut comp_range = CompressorProcessor::new(range_settings, false, meter.clone());
        comp_range.prepare(spec).unwrap();
        let mut buf = vec![0.5_f32; 128];
        for _ in 0..4 {
            comp_range.process(&mut DspAudioBlock::new(&mut buf, format).unwrap());
        }
        let reading = meter.take_reading();
        assert!(
            reading.gr_db >= -3.1 && reading.gr_db < -2.0,
            "GR must be capped by Range 3 dB: got {}",
            reading.gr_db
        );

        // 2. Sidechain HPF @ 500 Hz filters out 40 Hz sub-bass so compressor leaves 40 Hz uncompressed.
        let sc_settings = CompressorSettings {
            threshold_db: -18.0,
            ratio: 8.0,
            attack_ms: 1.0,
            sc_hpf_enabled: true,
            sc_hpf_hz: 500.0,
            detector: DynamicsDetectorMode::Peak,
            ..CompressorSettings::default()
        };
        let mut comp_sc = CompressorProcessor::new(sc_settings, false, meter.clone());
        comp_sc.prepare(spec).unwrap();
        let mut low_sine = vec![0.0_f32; 64];
        for b in 0..20 {
            for (f, sample) in low_sine.iter_mut().enumerate() {
                let t = (b * 64 + f) as f32 / 48_000.0;
                *sample = (std::f32::consts::TAU * 40.0 * t).sin() * 0.8;
            }
            comp_sc.process(&mut DspAudioBlock::new(&mut low_sine, format).unwrap());
        }
        assert!(
            meter.take_reading().gr_db > -1.0,
            "SC HPF @ 500 Hz should prevent heavy compression on 40 Hz sub-bass"
        );
    }

    #[test]
    fn limiter_enforces_brickwall_ceiling_and_resets_cleanly() {
        let format = DspFormat::new(48_000, 2).unwrap();
        let spec = DspProcessSpec::new(format, 64).unwrap();
        let meter = Arc::new(DynamicsMeterAtomics::new());
        let settings = LimiterSettings {
            ceiling_db: -3.0,
            input_gain_db: 6.0,
            release_ms: 50.0,
            lookahead_ms: 1.5,
            soft_clip: true,
            link: DynamicsLinkMode::Linked,
            ..LimiterSettings::default()
        };
        let ceiling_lin = 10.0_f32.powf(-3.0 / 20.0);
        let mut lim = LimiterProcessor::new(settings, false, meter.clone());
        lim.prepare(spec).unwrap();

        let mut buf = vec![0.0_f32; 64 * 2];
        for b in 0..16 {
            for f in 0..64 {
                let s = (2.0 * std::f32::consts::PI * 1000.0 * ((b * 64 + f) as f32 / 48_000.0))
                    .sin()
                    * 0.9;
                buf[f * 2] = s;
                buf[f * 2 + 1] = -s;
            }
            let mut block = DspAudioBlock::new(&mut buf, format).unwrap();
            lim.process(&mut block);
            for &sample in &buf {
                assert!(
                    sample.abs() <= ceiling_lin + 1e-6,
                    "sample {sample} exceeded ceiling {ceiling_lin}"
                );
            }
        }
        let reading = meter.take_reading();
        assert!(reading.gr_db < -1.0);
        assert!(reading.out_lufs_db > -30.0 && reading.out_lufs_db <= 0.0);

        lim.reset_state();
        let mut silent = vec![0.0_f32; 64 * 2];
        let mut block = DspAudioBlock::new(&mut silent, format).unwrap();
        lim.process(&mut block);
        assert!(silent.iter().all(|&s| s == 0.0));
        assert!(lim.is_quiescent());
    }
}
