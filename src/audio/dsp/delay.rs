//! Real-time safe, N-channel Delay processor (FabFilter Timeless 3-inspired)
//! with fractional Catmull-Rom delay taps, Parallel & circular Ping-Pong routing,
//! feedback HPF/LPF filters, tape saturation, LFO modulation, and per-channel participation.

use super::dynamics::DynamicsMeterAtomics;
use super::{DspAudioBlock, DspParameterError, DspPrepareError, DspProcessSpec, DspProcessor};
use crate::cue::{
    biquad_coefficients_f64, DelayNoteDivision, DelayRoutingMode, DelaySettings, DelayTimeMode,
    EqFilterType, MAX_DELAY_MS, MAX_SPATIAL_PARTICIPATION_CHANNELS, MIN_DELAY_MS,
};
use std::f64::consts::{FRAC_1_SQRT_2, TAU};
use std::sync::Arc;

pub const DELAY_PARAM_BYPASS: u32 = 1;
pub const DELAY_PARAM_TIME_MODE: u32 = 2;
pub const DELAY_PARAM_DELAY_MS: u32 = 3;
pub const DELAY_PARAM_BPM: u32 = 4;
pub const DELAY_PARAM_DIVISION: u32 = 5;
pub const DELAY_PARAM_LINK_CHANNELS: u32 = 6;
pub const DELAY_PARAM_SECONDARY_DELAY_MS: u32 = 7;
pub const DELAY_PARAM_SECONDARY_DIVISION: u32 = 8;
pub const DELAY_PARAM_SPREAD_MS: u32 = 9;
pub const DELAY_PARAM_ROUTING_MODE: u32 = 10;
pub const DELAY_PARAM_FEEDBACK: u32 = 11;
pub const DELAY_PARAM_CROSS_FEED: u32 = 12;
pub const DELAY_PARAM_HPF_HZ: u32 = 13;
pub const DELAY_PARAM_LPF_HZ: u32 = 14;
pub const DELAY_PARAM_DRIVE: u32 = 15;
pub const DELAY_PARAM_MOD_RATE_HZ: u32 = 16;
pub const DELAY_PARAM_MOD_DEPTH_MS: u32 = 17;
pub const DELAY_PARAM_DRY_DB: u32 = 18;
pub const DELAY_PARAM_WET_DB: u32 = 19;
pub const DELAY_PARAM_MIX: u32 = 20;
pub const DELAY_PARAM_PARTICIPATION_BASE: u32 = 100;

const SILENCE_FLOOR: f64 = 1e-6;
const DENORMAL_FLUSH: f64 = 1e-18;
const PARAM_SMOOTH_SECS: f64 = 0.025;
const DELAY_TIME_SMOOTH_SECS: f64 = 0.035;
const BYPASS_SMOOTH_SECS: f64 = 0.010;
const FILTER_COEFF_UPDATE_STRIDE: usize = 16;

#[derive(Debug, Clone, Copy, Default)]
struct FeedbackBiquadState {
    z1: f64,
    z2: f64,
}

impl FeedbackBiquadState {
    #[inline]
    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    fn process(&mut self, input: f64, coeffs: &[f64; 5]) -> f64 {
        let out = coeffs[0] * input + self.z1;
        let z1_next = coeffs[1] * input - coeffs[3] * out + self.z2;
        let z2_next = coeffs[2] * input - coeffs[4] * out;
        self.z1 = if z1_next.abs() < DENORMAL_FLUSH {
            0.0
        } else {
            z1_next
        };
        self.z2 = if z2_next.abs() < DENORMAL_FLUSH {
            0.0
        } else {
            z2_next
        };
        out
    }
}

#[inline]
fn db_to_delay_gain(db: f32) -> f64 {
    if !db.is_finite() || db <= -59.5 {
        0.0
    } else {
        10.0_f64.powf(f64::from(db) / 20.0)
    }
}

#[inline]
fn catmull_rom_4pt(ym1: f64, y0: f64, y1: f64, y2: f64, frac: f64) -> f64 {
    let c0 = y0;
    let c1 = 0.5 * (y1 - ym1);
    let c2 = ym1 - 2.5 * y0 + 2.0 * y1 - 0.5 * y2;
    let c3 = 0.5 * (y2 - ym1) + 1.5 * (y0 - y1);
    c0 + frac * (c1 + frac * (c2 + frac * c3))
}

/// Real-time N-channel Delay processor supporting Cue Insert and FX Return topologies.
pub struct DelayProcessor {
    settings: DelaySettings,
    sample_rate_hz: f64,
    channels: usize,
    buf_frames: usize,
    max_delay_frames: f64,
    write_pos: usize,

    delay_buf: Box<[f64]>,
    hpf_states: Box<[FeedbackBiquadState]>,
    lpf_states: Box<[FeedbackBiquadState]>,
    lfo_phases: Box<[f64]>,

    current_delay_frames: Box<[f64]>,
    target_delay_frames: Box<[f64]>,
    current_participation: Box<[f64]>,
    target_participation: Box<[f64]>,

    raw_scratch: Box<[f64]>,
    tap_scratch: Box<[f64]>,
    fb_in_scratch: Box<[f64]>,
    active_channels_scratch: Box<[usize]>,

    current_feedback: f64,
    target_feedback: f64,
    current_cross_feed: f64,
    target_cross_feed: f64,
    current_drive: f64,
    target_drive: f64,
    current_mod_depth_frames: f64,
    target_mod_depth_frames: f64,
    current_dry_gain: f64,
    target_dry_gain: f64,
    current_wet_gain: f64,
    target_wet_gain: f64,
    current_mix: f64,
    target_mix: f64,

    current_hpf_hz: f64,
    target_hpf_hz: f64,
    current_lpf_hz: f64,
    target_lpf_hz: f64,
    hpf_coeffs: [f64; 5],
    lpf_coeffs: [f64; 5],
    filter_coeff_countdown: usize,

    global_bypass: bool,
    wet_mix: f64,
    target_wet_mix: f64,
    bypass_step_per_frame: f64,
    param_smooth_coeff: f64,
    delay_smooth_coeff: f64,

    remaining_active_frames: usize,
    meter: Option<Arc<DynamicsMeterAtomics>>,
}

impl DelayProcessor {
    pub fn new(
        mut settings: DelaySettings,
        initial_global_bypass: bool,
        meter: Option<Arc<DynamicsMeterAtomics>>,
    ) -> Self {
        settings.normalize();
        let target_wet_mix = if initial_global_bypass { 0.0 } else { 1.0 };
        Self {
            current_feedback: f64::from(settings.feedback),
            target_feedback: f64::from(settings.feedback),
            current_cross_feed: f64::from(settings.cross_feed),
            target_cross_feed: f64::from(settings.cross_feed),
            current_drive: f64::from(settings.drive),
            target_drive: f64::from(settings.drive),
            current_mod_depth_frames: 0.0,
            target_mod_depth_frames: 0.0,
            current_dry_gain: db_to_delay_gain(settings.dry_db),
            target_dry_gain: db_to_delay_gain(settings.dry_db),
            current_wet_gain: db_to_delay_gain(settings.wet_db),
            target_wet_gain: db_to_delay_gain(settings.wet_db),
            current_mix: f64::from(settings.mix),
            target_mix: f64::from(settings.mix),
            current_hpf_hz: f64::from(settings.hpf_hz),
            target_hpf_hz: f64::from(settings.hpf_hz),
            current_lpf_hz: f64::from(settings.lpf_hz),
            target_lpf_hz: f64::from(settings.lpf_hz),
            hpf_coeffs: [1.0, 0.0, 0.0, 0.0, 0.0],
            lpf_coeffs: [1.0, 0.0, 0.0, 0.0, 0.0],
            filter_coeff_countdown: 0,
            settings,
            sample_rate_hz: 48_000.0,
            channels: 0,
            buf_frames: 0,
            max_delay_frames: 0.0,
            write_pos: 0,
            delay_buf: Box::new([]),
            hpf_states: Box::new([]),
            lpf_states: Box::new([]),
            lfo_phases: Box::new([]),
            current_delay_frames: Box::new([]),
            target_delay_frames: Box::new([]),
            current_participation: Box::new([]),
            target_participation: Box::new([]),
            raw_scratch: Box::new([]),
            tap_scratch: Box::new([]),
            fb_in_scratch: Box::new([]),
            active_channels_scratch: Box::new([]),
            global_bypass: initial_global_bypass,
            wet_mix: target_wet_mix,
            target_wet_mix,
            bypass_step_per_frame: 1.0,
            param_smooth_coeff: 1.0,
            delay_smooth_coeff: 1.0,
            remaining_active_frames: 0,
            meter,
        }
    }

    fn recompute_targets(&mut self) {
        self.settings.normalize();
        let ms_to_frames = 0.001 * self.sample_rate_hz.max(1.0);
        self.target_feedback = f64::from(self.settings.feedback);
        self.target_cross_feed = f64::from(self.settings.cross_feed);
        self.target_drive = f64::from(self.settings.drive);
        self.target_mod_depth_frames = f64::from(self.settings.mod_depth_ms) * ms_to_frames;
        self.target_dry_gain = db_to_delay_gain(self.settings.dry_db);
        self.target_wet_gain = db_to_delay_gain(self.settings.wet_db);
        self.target_mix = f64::from(self.settings.mix);
        self.target_hpf_hz = f64::from(self.settings.hpf_hz);
        self.target_lpf_hz = f64::from(self.settings.lpf_hz);

        let mut active_total = 0usize;
        for ch in 0..self.channels {
            let weight = f64::from(self.settings.channel_weight(ch));
            self.target_participation[ch] = weight;
            if weight > 1e-4 {
                active_total += 1;
            }
        }

        let default_delay_frames = (f64::from(self.settings.effective_primary_ms()) * ms_to_frames)
            .clamp(1.0, self.max_delay_frames.max(1.0));
        let mut active_rank = 0usize;
        for ch in 0..self.channels {
            if self.target_participation[ch] > 1e-4 {
                let ms = self
                    .settings
                    .channel_delay_ms(active_rank, active_total.max(1));
                self.target_delay_frames[ch] =
                    (f64::from(ms) * ms_to_frames).clamp(1.0, self.max_delay_frames.max(1.0));
                active_rank += 1;
            } else {
                self.target_delay_frames[ch] = default_delay_frames;
            }
        }
    }

    fn snap_smoothers(&mut self) {
        self.current_feedback = self.target_feedback;
        self.current_cross_feed = self.target_cross_feed;
        self.current_drive = self.target_drive;
        self.current_mod_depth_frames = self.target_mod_depth_frames;
        self.current_dry_gain = self.target_dry_gain;
        self.current_wet_gain = self.target_wet_gain;
        self.current_mix = self.target_mix;
        self.current_hpf_hz = self.target_hpf_hz;
        self.current_lpf_hz = self.target_lpf_hz;
        self.current_delay_frames
            .copy_from_slice(&self.target_delay_frames);
        self.current_participation
            .copy_from_slice(&self.target_participation);
        self.update_filter_coeffs();
    }

    fn update_filter_coeffs(&mut self) {
        let nyquist_guard = 0.48 * self.sample_rate_hz.max(1.0);
        let hpf_hz = self.current_hpf_hz.clamp(20.0, nyquist_guard.min(2_000.0));
        let lpf_hz = self.current_lpf_hz.clamp(200.0, nyquist_guard);
        self.hpf_coeffs = biquad_coefficients_f64(
            EqFilterType::Hpf,
            self.sample_rate_hz,
            hpf_hz,
            0.0,
            FRAC_1_SQRT_2,
        );
        self.lpf_coeffs = biquad_coefficients_f64(
            EqFilterType::Lpf,
            self.sample_rate_hz,
            lpf_hz,
            0.0,
            FRAC_1_SQRT_2,
        );
        self.filter_coeff_countdown = FILTER_COEFF_UPDATE_STRIDE;
    }

    #[inline]
    fn read_delay_sample(&self, ch: usize, delay_frames: f64) -> f64 {
        let buf_len = self.buf_frames;
        if buf_len < 4 {
            return 0.0;
        }
        let max_d = (buf_len - 2) as f64;
        let clamped_d = delay_frames.clamp(1.0, max_d);
        let mut r = (self.write_pos as f64) - clamped_d;
        let len_f = buf_len as f64;
        if r < 0.0 {
            r += len_f;
        }
        if r >= len_f {
            r -= len_f;
        }
        let floor_r = r.floor();
        let i0 = (floor_r as usize) % buf_len;
        let frac = r - floor_r;
        let im1 = if i0 == 0 { buf_len - 1 } else { i0 - 1 };
        let i1 = (i0 + 1) % buf_len;
        let i2 = if i1 + 1 == buf_len { 0 } else { i1 + 1 };
        let base = ch * buf_len;
        catmull_rom_4pt(
            self.delay_buf[base + im1],
            self.delay_buf[base + i0],
            self.delay_buf[base + i1],
            self.delay_buf[base + i2],
            frac,
        )
    }

    fn delay_tail_horizon_frames(&self) -> usize {
        let mut max_d = 0.0_f64;
        for ch in 0..self.channels {
            max_d = max_d
                .max(self.current_delay_frames[ch])
                .max(self.target_delay_frames[ch]);
        }
        (max_d + self.current_mod_depth_frames + 128.0).ceil() as usize
    }
}

impl DspProcessor for DelayProcessor {
    fn prepare(&mut self, spec: DspProcessSpec) -> Result<(), DspPrepareError> {
        let sr = f64::from(spec.format().sample_rate_hz().max(1));
        let channels = spec.format().channels() as usize;

        let max_delay_frames_usize = ((f64::from(MAX_DELAY_MS) * 0.001 + 0.025) * sr)
            .ceil()
            .max(16.0) as usize;
        let buf_frames = max_delay_frames_usize + 4;

        self.sample_rate_hz = sr;
        self.channels = channels;
        self.buf_frames = buf_frames;
        self.max_delay_frames = max_delay_frames_usize as f64;
        self.write_pos = 0;

        self.delay_buf = vec![0.0_f64; buf_frames * channels].into_boxed_slice();
        self.hpf_states = vec![FeedbackBiquadState::default(); channels].into_boxed_slice();
        self.lpf_states = vec![FeedbackBiquadState::default(); channels].into_boxed_slice();
        self.lfo_phases = (0..channels)
            .map(|ch| ch as f64 / channels.max(1) as f64)
            .collect::<Vec<_>>()
            .into_boxed_slice();

        self.current_delay_frames = vec![0.0_f64; channels].into_boxed_slice();
        self.target_delay_frames = vec![0.0_f64; channels].into_boxed_slice();
        self.current_participation = vec![1.0_f64; channels].into_boxed_slice();
        self.target_participation = vec![1.0_f64; channels].into_boxed_slice();

        self.raw_scratch = vec![0.0_f64; channels].into_boxed_slice();
        self.tap_scratch = vec![0.0_f64; channels].into_boxed_slice();
        self.fb_in_scratch = vec![0.0_f64; channels].into_boxed_slice();
        self.active_channels_scratch = vec![0usize; channels].into_boxed_slice();

        self.bypass_step_per_frame = 1.0 / (BYPASS_SMOOTH_SECS * sr).max(1.0);
        self.param_smooth_coeff = 1.0 - (-1.0 / (PARAM_SMOOTH_SECS * sr).max(1.0)).exp();
        self.delay_smooth_coeff = 1.0 - (-1.0 / (DELAY_TIME_SMOOTH_SECS * sr).max(1.0)).exp();
        self.remaining_active_frames = 0;

        self.recompute_targets();
        self.snap_smoothers();
        Ok(())
    }

    fn set_parameter(&mut self, id: u32, value: f32) -> Result<(), DspParameterError> {
        if !value.is_finite() {
            return Err(DspParameterError::NonFinite);
        }
        match id {
            DELAY_PARAM_BYPASS => {
                self.global_bypass = value >= 0.5;
                self.target_wet_mix = if self.global_bypass { 0.0 } else { 1.0 };
                Ok(())
            }
            DELAY_PARAM_TIME_MODE => {
                self.settings.time_mode = if value >= 0.5 {
                    DelayTimeMode::BpmSync
                } else {
                    DelayTimeMode::Ms
                };
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_DELAY_MS => {
                self.settings.delay_ms = value.clamp(MIN_DELAY_MS, MAX_DELAY_MS);
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_BPM => {
                self.settings.bpm = value.clamp(20.0, 300.0);
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_DIVISION => {
                let idx = (value.round().max(0.0) as usize).min(DelayNoteDivision::ALL.len() - 1);
                self.settings.division = DelayNoteDivision::from_index(idx);
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_LINK_CHANNELS => {
                self.settings.link_channels = value >= 0.5;
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_SECONDARY_DELAY_MS => {
                self.settings.secondary_delay_ms = value.clamp(MIN_DELAY_MS, MAX_DELAY_MS);
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_SECONDARY_DIVISION => {
                let idx = (value.round().max(0.0) as usize).min(DelayNoteDivision::ALL.len() - 1);
                self.settings.secondary_division = DelayNoteDivision::from_index(idx);
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_SPREAD_MS => {
                self.settings.spread_ms = value.clamp(0.0, 250.0);
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_ROUTING_MODE => {
                self.settings.routing_mode = if value >= 0.5 {
                    DelayRoutingMode::PingPong
                } else {
                    DelayRoutingMode::Parallel
                };
                Ok(())
            }
            DELAY_PARAM_FEEDBACK => {
                self.settings.feedback = value.clamp(0.0, 0.98);
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_CROSS_FEED => {
                self.settings.cross_feed = value.clamp(-1.0, 1.0);
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_HPF_HZ => {
                self.settings.hpf_hz = value.clamp(20.0, 2_000.0);
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_LPF_HZ => {
                self.settings.lpf_hz = value.clamp(200.0, 20_000.0);
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_DRIVE => {
                self.settings.drive = value.clamp(0.0, 1.0);
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_MOD_RATE_HZ => {
                self.settings.mod_rate_hz = value.clamp(0.05, 8.0);
                Ok(())
            }
            DELAY_PARAM_MOD_DEPTH_MS => {
                self.settings.mod_depth_ms = value.clamp(0.0, 15.0);
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_DRY_DB => {
                self.settings.dry_db = value.clamp(-60.0, 12.0);
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_WET_DB => {
                self.settings.wet_db = value.clamp(-60.0, 12.0);
                self.recompute_targets();
                Ok(())
            }
            DELAY_PARAM_MIX => {
                self.settings.mix = value.clamp(0.0, 1.0);
                self.recompute_targets();
                Ok(())
            }
            _ if id >= DELAY_PARAM_PARTICIPATION_BASE
                && ((id - DELAY_PARAM_PARTICIPATION_BASE) as usize)
                    < MAX_SPATIAL_PARTICIPATION_CHANNELS =>
            {
                let ch = (id - DELAY_PARAM_PARTICIPATION_BASE) as usize;
                let clamped = value.clamp(0.0, 1.0);
                if ch >= self.settings.channel_participation.len() {
                    self.settings.channel_participation.resize(ch + 1, 1.0);
                }
                self.settings.channel_participation[ch] = clamped;
                self.recompute_targets();
                Ok(())
            }
            _ => Err(DspParameterError::Unsupported),
        }
    }

    fn process(&mut self, block: &mut DspAudioBlock<'_>) {
        let channels = block.channels();
        let frames = block.frames();
        if frames == 0 || channels == 0 || channels != self.channels || self.buf_frames < 4 {
            return;
        }

        if self.wet_mix <= 0.0 && self.target_wet_mix <= 0.0 {
            if self.remaining_active_frames > 0 {
                self.reset_state();
            }
            if let Some(meter) = &self.meter {
                let mut peak = 0.0_f32;
                for &s in block.samples() {
                    peak = peak.max(s.abs());
                }
                meter.record_block(0.0, peak, peak);
            }
            return;
        }

        let sr = self.sample_rate_hz.max(1.0);
        let lfo_phase_inc = f64::from(self.settings.mod_rate_hz.clamp(0.05, 8.0)) / sr;
        let param_alpha = self.param_smooth_coeff;
        let delay_alpha = self.delay_smooth_coeff;
        let buf_len = self.buf_frames;
        let max_safe_delay = (buf_len - 2) as f64;
        let min_safe_delay = 1.0_f64;
        let routing_mode = self.settings.routing_mode;
        let horizon = self.delay_tail_horizon_frames();

        let mut in_peak = 0.0_f32;
        let mut out_peak = 0.0_f32;

        for frame_idx in 0..frames {
            // 1. Smooth scalar parameters.
            self.current_feedback += (self.target_feedback - self.current_feedback) * param_alpha;
            self.current_cross_feed +=
                (self.target_cross_feed - self.current_cross_feed) * param_alpha;
            self.current_drive += (self.target_drive - self.current_drive) * param_alpha;
            self.current_mod_depth_frames +=
                (self.target_mod_depth_frames - self.current_mod_depth_frames) * param_alpha;
            self.current_dry_gain += (self.target_dry_gain - self.current_dry_gain) * param_alpha;
            self.current_wet_gain += (self.target_wet_gain - self.current_wet_gain) * param_alpha;
            self.current_mix += (self.target_mix - self.current_mix) * param_alpha;

            let hpf_delta = self.target_hpf_hz - self.current_hpf_hz;
            let lpf_delta = self.target_lpf_hz - self.current_lpf_hz;
            self.current_hpf_hz += hpf_delta * param_alpha;
            self.current_lpf_hz += lpf_delta * param_alpha;

            if self.filter_coeff_countdown == 0 {
                if hpf_delta.abs() > 0.05 || lpf_delta.abs() > 0.5 {
                    self.update_filter_coeffs();
                } else {
                    self.filter_coeff_countdown = FILTER_COEFF_UPDATE_STRIDE;
                }
            } else {
                self.filter_coeff_countdown -= 1;
            }

            if self.wet_mix < self.target_wet_mix {
                self.wet_mix = (self.wet_mix + self.bypass_step_per_frame).min(self.target_wet_mix);
            } else if self.wet_mix > self.target_wet_mix {
                self.wet_mix = (self.wet_mix - self.bypass_step_per_frame).max(self.target_wet_mix);
            }

            // 2. Smooth per-channel delay & participation, collect active channels, read taps.
            let samples = block.samples();
            let base = frame_idx * channels;
            let mut active_count = 0usize;
            let mut frame_in_peak = 0.0_f64;
            let mut frame_tap_peak = 0.0_f64;

            for ch in 0..channels {
                self.current_delay_frames[ch] +=
                    (self.target_delay_frames[ch] - self.current_delay_frames[ch]) * delay_alpha;
                self.current_participation[ch] +=
                    (self.target_participation[ch] - self.current_participation[ch]) * param_alpha;

                let raw = f64::from(samples[base + ch]);
                let abs_raw = raw.abs();
                if abs_raw > frame_in_peak {
                    frame_in_peak = abs_raw;
                }
                if abs_raw as f32 > in_peak {
                    in_peak = abs_raw as f32;
                }
                self.raw_scratch[ch] = raw;

                let p = self.current_participation[ch];
                if p > 1e-4 {
                    self.active_channels_scratch[active_count] = ch;
                    active_count += 1;
                }

                // Advance LFO phase even when depth == 0 so phase continuity stays clean.
                let mut phase = self.lfo_phases[ch] + lfo_phase_inc;
                if phase >= 1.0 {
                    phase -= 1.0;
                }
                self.lfo_phases[ch] = phase;
                let mod_offset = if self.current_mod_depth_frames > 1e-4 {
                    (TAU * phase).sin() * self.current_mod_depth_frames
                } else {
                    0.0
                };
                let read_delay = (self.current_delay_frames[ch] + mod_offset)
                    .clamp(min_safe_delay, max_safe_delay);
                let tap = self.read_delay_sample(ch, read_delay);
                self.tap_scratch[ch] = tap;
                let abs_tap = tap.abs();
                if abs_tap > frame_tap_peak {
                    frame_tap_peak = abs_tap;
                }
                self.fb_in_scratch[ch] = 0.0;
            }

            // 3. Feedback routing across active channels only (native N-channel preservation).
            if active_count == 1 {
                let c0 = self.active_channels_scratch[0];
                self.fb_in_scratch[c0] = self.tap_scratch[c0];
            } else if active_count >= 2 {
                let cf = self.current_cross_feed;
                let cf_abs = cf.abs();
                match routing_mode {
                    DelayRoutingMode::Parallel => {
                        for k in 0..active_count {
                            let ch = self.active_channels_scratch[k];
                            let prev =
                                self.active_channels_scratch[(k + active_count - 1) % active_count];
                            let next = self.active_channels_scratch[(k + 1) % active_count];
                            let neighbor = 0.5 * (self.tap_scratch[prev] + self.tap_scratch[next]);
                            self.fb_in_scratch[ch] =
                                (1.0 - cf_abs) * self.tap_scratch[ch] + cf * neighbor;
                        }
                    }
                    DelayRoutingMode::PingPong => {
                        for k in 0..active_count {
                            let ch = self.active_channels_scratch[k];
                            let prev =
                                self.active_channels_scratch[(k + active_count - 1) % active_count];
                            self.fb_in_scratch[ch] =
                                (1.0 - cf_abs) * self.tap_scratch[prev] + cf * self.tap_scratch[ch];
                        }
                    }
                }
            }

            let ping_pong_inject = if routing_mode == DelayRoutingMode::PingPong && active_count > 0
            {
                let mut sum = 0.0_f64;
                for k in 0..active_count {
                    let ch = self.active_channels_scratch[k];
                    sum += self.raw_scratch[ch] * self.current_participation[ch];
                }
                sum / (active_count as f64)
            } else {
                0.0
            };

            // 4. Filter feedback, apply tape saturation, write delay buffer, render output.
            let dry_g = self.current_dry_gain;
            let wet_g = self.current_wet_gain * self.current_mix;
            let bypass_wet = self.wet_mix;
            let fb_amt = self.current_feedback;
            let drive_g = self.current_drive * 1.5;
            let mut frame_fb_peak = 0.0_f64;

            let ping_target_ch = if active_count > 0 {
                Some(self.active_channels_scratch[0])
            } else {
                None
            };

            let out_samples = block.samples_mut();
            for ch in 0..channels {
                let p = self.current_participation[ch];
                let raw = self.raw_scratch[ch];

                let write_val = if p <= 1e-4 {
                    self.hpf_states[ch].reset();
                    self.lpf_states[ch].reset();
                    0.0
                } else {
                    let excite = match routing_mode {
                        DelayRoutingMode::Parallel => raw * p,
                        DelayRoutingMode::PingPong => {
                            if Some(ch) == ping_target_ch {
                                ping_pong_inject
                            } else {
                                0.0
                            }
                        }
                    };
                    let mut fb = self.fb_in_scratch[ch] * fb_amt;
                    fb = self.hpf_states[ch].process(fb, &self.hpf_coeffs);
                    fb = self.lpf_states[ch].process(fb, &self.lpf_coeffs);
                    if drive_g > 1e-5 {
                        fb = fb / (1.0 + drive_g * fb.abs());
                    }
                    fb = fb.clamp(-8.0, 8.0);
                    if fb.abs() < DENORMAL_FLUSH {
                        fb = 0.0;
                    }
                    let abs_fb = fb.abs();
                    if abs_fb > frame_fb_peak {
                        frame_fb_peak = abs_fb;
                    }
                    let total_write = (excite + fb).clamp(-8.0, 8.0);
                    if total_write.abs() < DENORMAL_FLUSH {
                        0.0
                    } else {
                        total_write
                    }
                };

                self.delay_buf[ch * buf_len + self.write_pos] = write_val;

                let dry = raw * dry_g;
                let wet = self.tap_scratch[ch] * wet_g * p;
                let processed = dry + wet;
                let out_sample = (raw * (1.0 - bypass_wet) + processed * bypass_wet) as f32;
                out_samples[base + ch] = out_sample;
                let abs_out = out_sample.abs();
                if abs_out > out_peak {
                    out_peak = abs_out;
                }
            }

            if frame_in_peak > SILENCE_FLOOR
                || frame_tap_peak > SILENCE_FLOOR
                || frame_fb_peak > SILENCE_FLOOR
            {
                self.remaining_active_frames = horizon.max(1);
            } else {
                self.remaining_active_frames = self.remaining_active_frames.saturating_sub(1);
            }

            self.write_pos += 1;
            if self.write_pos >= buf_len {
                self.write_pos = 0;
            }
        }

        if let Some(meter) = &self.meter {
            meter.record_block(0.0, in_peak, out_peak);
        }
    }

    fn reset_state(&mut self) {
        self.delay_buf.fill(0.0);
        for state in &mut self.hpf_states {
            state.reset();
        }
        for state in &mut self.lpf_states {
            state.reset();
        }
        self.write_pos = 0;
        self.remaining_active_frames = 0;
        if let Some(meter) = &self.meter {
            meter.record_block(0.0, 0.0, 0.0);
        }
    }

    fn is_quiescent(&self) -> bool {
        self.remaining_active_frames == 0
    }

    fn has_tail(&self) -> bool {
        !self.global_bypass
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::dsp::DspFormat;
    use std::num::NonZeroUsize;

    #[test]
    fn delay_emits_exact_tap_and_decays_by_feedback() {
        let format = DspFormat::new(1000, 1).expect("valid format");
        let mut settings = DelaySettings {
            time_mode: DelayTimeMode::Ms,
            delay_ms: 10.0, // exact 10 frames at 1000 Hz
            feedback: 0.5,
            hpf_hz: 20.0,
            lpf_hz: 20_000.0,
            dry_db: -60.0,
            wet_db: 0.0,
            mix: 1.0,
            ..DelaySettings::default()
        };
        settings.normalize();

        let mut proc = DelayProcessor::new(settings, false, None);
        proc.prepare(DspProcessSpec {
            format,
            max_block_frames: NonZeroUsize::new(64).unwrap(),
        })
        .expect("prepare succeeds");

        let mut samples = vec![0.0_f32; 40];
        samples[0] = 1.0;
        let mut block = DspAudioBlock::new(&mut samples, format).expect("valid block");
        proc.process(&mut block);

        assert!(samples[0].abs() < 1e-6, "dry should be muted at -60 dB");
        assert!(samples[10] > 0.90, "first echo at 10ms: {}", samples[10]);
        assert!(
            samples[20] > 0.40 && samples[20] < 0.55,
            "second echo at 20ms should reflect ~0.5 feedback: {}",
            samples[20]
        );
    }

    #[test]
    fn ping_pong_alternates_across_active_stereo_and_preserves_excluded_channel() {
        let format = DspFormat::new(1000, 3).expect("valid 3-channel format");
        let mut settings = DelaySettings {
            time_mode: DelayTimeMode::Ms,
            delay_ms: 10.0,
            routing_mode: DelayRoutingMode::PingPong,
            feedback: 0.5,
            cross_feed: 0.0,
            hpf_hz: 20.0,
            lpf_hz: 20_000.0,
            channel_participation: vec![1.0, 1.0, 0.0], // ch2 excluded!
            dry_db: 0.0,
            wet_db: 0.0,
            mix: 1.0,
            ..DelaySettings::default()
        };
        settings.normalize();

        let mut proc = DelayProcessor::new(settings, false, None);
        proc.prepare(DspProcessSpec {
            format,
            max_block_frames: NonZeroUsize::new(64).unwrap(),
        })
        .expect("prepare succeeds");

        let mut samples = vec![0.0_f32; 40 * 3];
        // Frame 0 impulse on all 3 channels: ch2's 0.75 must NOT excite delay and must stay 0.75 dry.
        samples[0] = 1.0;
        samples[1] = 1.0;
        samples[2] = 0.75;
        let mut block = DspAudioBlock::new(&mut samples, format).expect("valid block");
        proc.process(&mut block);

        // Frame 0 outputs dry signal on all channels.
        assert!((samples[0] - 1.0).abs() < 1e-6);
        assert!((samples[1] - 1.0).abs() < 1e-6);
        assert!((samples[2] - 0.75).abs() < 1e-6);

        // At frame 10: Ping-Pong first tap appears ONLY on ch0 (ch1 and ch2 silent).
        assert!(
            samples[10 * 3] > 0.9,
            "first bounce on ch0: {}",
            samples[10 * 3]
        );
        assert!(samples[10 * 3 + 1].abs() < 1e-5, "ch1 silent at 10ms");
        assert!(
            samples[10 * 3 + 2].abs() < 1e-6,
            "excluded ch2 silent at 10ms"
        );

        // At frame 20: Ping-Pong second bounce moves to ch1 (ch0 and ch2 silent).
        assert!(
            samples[20 * 3].abs() < 0.05,
            "ch0 silent at 20ms: {}",
            samples[20 * 3]
        );
        assert!(
            samples[20 * 3 + 1] > 0.4,
            "second bounce on ch1: {}",
            samples[20 * 3 + 1]
        );
        assert!(
            samples[20 * 3 + 2].abs() < 1e-6,
            "excluded ch2 still silent"
        );
    }

    #[test]
    fn delay_stays_non_quiescent_across_silent_delay_horizon_and_clears_on_reset() {
        let format = DspFormat::new(1000, 2).expect("valid format");
        let mut settings = DelaySettings {
            time_mode: DelayTimeMode::Ms,
            delay_ms: 500.0,
            feedback: 0.4,
            dry_db: -60.0,
            wet_db: 0.0,
            mix: 1.0,
            ..DelaySettings::default()
        };
        settings.normalize();

        let mut proc = DelayProcessor::new(settings, false, None);
        proc.prepare(DspProcessSpec {
            format,
            max_block_frames: NonZeroUsize::new(256).unwrap(),
        })
        .expect("prepare succeeds");
        assert!(proc.is_quiescent());

        // Inject 1 impulse frame.
        let mut block1 = [1.0_f32, 1.0, 0.0, 0.0];
        proc.process(&mut DspAudioBlock::new(&mut block1, format).unwrap());
        assert!(!proc.is_quiescent());

        // Process 250ms of pure silence before the 500ms repeat arrives.
        let mut silence = vec![0.0_f32; 250 * 2];
        proc.process(&mut DspAudioBlock::new(&mut silence, format).unwrap());
        assert!(
            !proc.is_quiescent(),
            "delay must remain non-quiescent while waiting for 500ms echo"
        );

        // Process past 500ms and confirm echo fires.
        let mut tail = vec![0.0_f32; 300 * 2];
        proc.process(&mut DspAudioBlock::new(&mut tail, format).unwrap());
        let peak = tail.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
        assert!(peak > 0.5, "500ms echo should emerge in tail, peak={peak}");

        // Flush/reset immediately silences buffer and marks processor quiescent.
        proc.reset_state();
        assert!(proc.is_quiescent());
    }
}
