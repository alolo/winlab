//! Real-time safe, N-channel algorithmic Reverb processor
//! with per-channel decorrelated 8-tap Hadamard FDN tanks, 4-stage Schroeder allpass
//! input diffusion, coprime early reflection taps, 4-band Decay Rate EQ in the feedback loop,
//! dynamic Post-EQ, Ducking, Auto-Gate, Freeze, and per-channel participation.

use super::dynamics::DynamicsMeterAtomics;
use super::{DspAudioBlock, DspParameterError, DspPrepareError, DspProcessSpec, DspProcessor};
use crate::cue::{
    biquad_coefficients_f64, EqBand, EqFilterType, ReverbDecayNode, ReverbSettings,
    MAX_DECAY_NODE_Q, MAX_REVERB_DECAY_NODES, MAX_REVERB_DECAY_SECS, MAX_REVERB_POST_EQ_BANDS,
    MAX_REVERB_PRE_DELAY_MS, MAX_SPATIAL_PARTICIPATION_CHANNELS, MIN_DECAY_NODE_Q,
    MIN_REVERB_DECAY_SECS,
};
use std::f32::consts::TAU;
use std::sync::Arc;

pub const REVERB_PARAM_BYPASS: u32 = 1;
pub const REVERB_PARAM_SPACE: u32 = 2;
pub const REVERB_PARAM_DECAY_SECS: u32 = 3;
pub const REVERB_PARAM_BRIGHTNESS: u32 = 4;
pub const REVERB_PARAM_CHARACTER: u32 = 5;
pub const REVERB_PARAM_DISTANCE: u32 = 6;
pub const REVERB_PARAM_PRE_DELAY_MS: u32 = 7;
pub const REVERB_PARAM_STEREO_WIDTH: u32 = 8;
pub const REVERB_PARAM_DUCKING_AMOUNT: u32 = 9;
pub const REVERB_PARAM_DUCKING_ATTACK_MS: u32 = 10;
pub const REVERB_PARAM_DUCKING_RELEASE_MS: u32 = 11;
pub const REVERB_PARAM_AUTO_GATE_ENABLED: u32 = 12;
pub const REVERB_PARAM_AUTO_GATE_THRESHOLD_DB: u32 = 13;
pub const REVERB_PARAM_AUTO_GATE_RELEASE_MS: u32 = 14;
pub const REVERB_PARAM_FREEZE: u32 = 15;
pub const REVERB_PARAM_DRY_DB: u32 = 16;
pub const REVERB_PARAM_WET_DB: u32 = 17;
pub const REVERB_PARAM_MIX: u32 = 18;
pub const REVERB_PARAM_POST_EQ_COUNT: u32 = 19;
pub const REVERB_PARAM_DECAY_NODE_COUNT: u32 = 20;

pub const REVERB_PARAM_DECAY_NODE_BASE: u32 = 100;
pub const REVERB_DECAY_NODE_STRIDE: u32 = 5;
pub const REVERB_DECAY_NODE_FIELD_FREQ: u32 = 0;
pub const REVERB_DECAY_NODE_FIELD_RATE: u32 = 1;
pub const REVERB_DECAY_NODE_FIELD_ENABLED: u32 = 2;
pub const REVERB_DECAY_NODE_FIELD_TYPE: u32 = 3;
pub const REVERB_DECAY_NODE_FIELD_Q: u32 = 4;

pub const REVERB_PARAM_POST_EQ_BASE: u32 = 200;
pub const REVERB_POST_EQ_STRIDE: u32 = 5;
pub const REVERB_POST_EQ_FIELD_ENABLED: u32 = 0;
pub const REVERB_POST_EQ_FIELD_TYPE: u32 = 1;
pub const REVERB_POST_EQ_FIELD_FREQ: u32 = 2;
pub const REVERB_POST_EQ_FIELD_GAIN: u32 = 3;
pub const REVERB_POST_EQ_FIELD_Q: u32 = 4;

pub const REVERB_PARAM_PARTICIPATION_BASE: u32 = 1000;

const FDN_ORDER: usize = 8;
const DIFFUSER_STAGES: usize = 4;
const EARLY_TAP_COUNT: usize = 4;
const CTRL_STRIDE: usize = 32;
const SILENCE_FLOOR: f32 = 1e-6;
const DENORMAL_FLUSH: f32 = 1e-18;
const MAX_EARLY_MS: f32 = 85.0;
const PARAM_SMOOTH_SECS: f32 = 0.025;
const BYPASS_SMOOTH_SECS: f32 = 0.012;

const FDN_BASE_MS: [f32; FDN_ORDER] = [29.3, 34.7, 41.9, 47.3, 53.1, 61.7, 68.3, 76.9];
const DIFFUSER_BASE_MS: [f32; DIFFUSER_STAGES] = [3.1, 5.7, 9.3, 12.7];
const EARLY_BASE_MS: [f32; EARLY_TAP_COUNT] = [7.3, 11.9, 17.3, 23.9];
const EARLY_TAP_WEIGHTS: [f32; EARLY_TAP_COUNT] = [0.50, -0.38, 0.28, -0.20];
const DECAY_CROSSOVER_HZ: [f32; 3] = [250.0, 1_000.0, 4_000.0];
const DECAY_BAND_CENTERS_HZ: [f32; 4] = [125.0, 500.0, 2_000.0, 8_000.0];
const HADAMARD_NORM_8: f32 = 0.35355339_f32; // 1 / sqrt(8)

#[inline(always)]
fn flush_denormal(v: f32) -> f32 {
    if v.abs() < DENORMAL_FLUSH {
        0.0
    } else {
        v
    }
}

#[inline]
fn db_to_gain(db: f32) -> f32 {
    if !db.is_finite() || db <= -59.5 {
        0.0
    } else {
        10.0_f32.powf(db / 20.0)
    }
}

#[inline]
fn fwht8(x: &mut [f32; FDN_ORDER]) {
    let mut h = 1usize;
    while h < FDN_ORDER {
        for i in (0..FDN_ORDER).step_by(h * 2) {
            for j in 0..h {
                let a = x[i + j];
                let b = x[i + j + h];
                x[i + j] = a + b;
                x[i + j + h] = a - b;
            }
        }
        h *= 2;
    }
    for v in x.iter_mut() {
        *v = flush_denormal(*v * HADAMARD_NORM_8);
    }
}

#[derive(Clone, Copy, Default)]
struct BiquadState {
    z1: f32,
    z2: f32,
}

impl BiquadState {
    #[inline]
    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    fn process(&mut self, input: f32, coeffs: &[f32; 5]) -> f32 {
        let out = coeffs[0] * input + self.z1;
        let z1_next = coeffs[1] * input - coeffs[3] * out + self.z2;
        let z2_next = coeffs[2] * input - coeffs[4] * out;
        self.z1 = flush_denormal(z1_next);
        self.z2 = flush_denormal(z2_next);
        flush_denormal(out)
    }
}

struct AllpassStage {
    buf: Box<[f32]>,
    write_pos: usize,
    delay_frames: usize,
}

impl AllpassStage {
    fn new(delay_frames: usize) -> Self {
        let len = delay_frames.max(4) + 2;
        Self {
            buf: vec![0.0_f32; len].into_boxed_slice(),
            write_pos: 0,
            delay_frames: delay_frames.clamp(2, len - 1),
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.write_pos = 0;
    }

    #[inline]
    fn process(&mut self, input: f32, g: f32) -> f32 {
        let len = self.buf.len();
        let read_pos = if self.write_pos >= self.delay_frames {
            self.write_pos - self.delay_frames
        } else {
            self.write_pos + len - self.delay_frames
        };
        let d = self.buf[read_pos];
        let v = flush_denormal(input + g * d);
        self.buf[self.write_pos] = v;
        self.write_pos += 1;
        if self.write_pos >= len {
            self.write_pos = 0;
        }
        flush_denormal(d - g * v)
    }
}

struct ChannelReverbState {
    pd_buf: Box<[f32]>,
    pd_write: usize,
    diffusers: [AllpassStage; DIFFUSER_STAGES],
    fdn_buf: Box<[f32]>,
    fdn_stride: usize,
    fdn_write: usize,
    fdn_lp: [[f32; 3]; FDN_ORDER],
    fdn_lfo_phases: [f32; FDN_ORDER],
    fdn_delay_frames: [f32; FDN_ORDER],
    fdn_band_gains: [[f32; 4]; FDN_ORDER],
    early_offsets: [f32; EARLY_TAP_COUNT],
    post_eq_states: [BiquadState; MAX_REVERB_POST_EQ_BANDS],
    current_participation: f32,
    target_participation: f32,
    active_energy: bool,
}

impl ChannelReverbState {
    fn new(ch: usize, sr: f32) -> Self {
        let pd_len = (((MAX_REVERB_PRE_DELAY_MS + MAX_EARLY_MS + 12.0) * 0.001 * sr).ceil()
            as usize)
            .max(64);
        let pd_buf = vec![0.0_f32; pd_len].into_boxed_slice();

        let ch_diff_scatter = 1.0 + ((ch % 5) as f32) * 0.065;
        let diffusers = std::array::from_fn(|stage| {
            let ms = DIFFUSER_BASE_MS[stage] * ch_diff_scatter * (1.0 + (stage as f32) * 0.02);
            let frames = ((ms * 0.001 * sr).round() as usize).max(4);
            AllpassStage::new(frames)
        });

        let max_space_scale = 2.15_f32;
        let max_line_ms = FDN_BASE_MS[FDN_ORDER - 1] * max_space_scale * 1.15 + 8.0;
        let fdn_stride = ((max_line_ms * 0.001 * sr).ceil() as usize).max(64);
        let fdn_buf = vec![0.0_f32; fdn_stride * FDN_ORDER].into_boxed_slice();

        let fdn_lfo_phases =
            std::array::from_fn(|tap| ((ch * 3 + tap) as f32 / (FDN_ORDER * 2) as f32).fract());

        Self {
            pd_buf,
            pd_write: 0,
            diffusers,
            fdn_buf,
            fdn_stride,
            fdn_write: 0,
            fdn_lp: [[0.0_f32; 3]; FDN_ORDER],
            fdn_lfo_phases,
            fdn_delay_frames: [32.0_f32; FDN_ORDER],
            fdn_band_gains: [[0.5_f32; 4]; FDN_ORDER],
            early_offsets: [8.0_f32; EARLY_TAP_COUNT],
            post_eq_states: [BiquadState::default(); MAX_REVERB_POST_EQ_BANDS],
            current_participation: 1.0,
            target_participation: 1.0,
            active_energy: false,
        }
    }

    fn reset(&mut self) {
        self.pd_buf.fill(0.0);
        self.pd_write = 0;
        for d in &mut self.diffusers {
            d.reset();
        }
        self.fdn_buf.fill(0.0);
        self.fdn_write = 0;
        self.fdn_lp = [[0.0_f32; 3]; FDN_ORDER];
        for b in &mut self.post_eq_states {
            b.reset();
        }
        self.active_energy = false;
    }

    #[inline]
    fn read_pd(&self, delay_frames: f32) -> f32 {
        let len = self.pd_buf.len();
        let d = delay_frames.clamp(1.0, (len - 2) as f32);
        let mut r = self.pd_write as f32 - d;
        let len_f = len as f32;
        if r < 0.0 {
            r += len_f;
        }
        let i0 = (r as usize) % len;
        let i1 = if i0 + 1 >= len { 0 } else { i0 + 1 };
        let frac = r - r.floor();
        self.pd_buf[i0] * (1.0 - frac) + self.pd_buf[i1] * frac
    }

    #[inline]
    fn read_fdn(&self, tap: usize, delay_frames: f32) -> f32 {
        let len = self.fdn_stride;
        let d = delay_frames.clamp(1.0, (len - 2) as f32);
        let mut r = self.fdn_write as f32 - d;
        let len_f = len as f32;
        if r < 0.0 {
            r += len_f;
        }
        let i0 = (r as usize) % len;
        let i1 = if i0 + 1 >= len { 0 } else { i0 + 1 };
        let frac = r - r.floor();
        let base = tap * len;
        self.fdn_buf[base + i0] * (1.0 - frac) + self.fdn_buf[base + i1] * frac
    }
}

/// Real-time N-channel algorithmic Reverb processor for Cue Insert and FX Returns.
pub struct ReverbProcessor {
    settings: ReverbSettings,
    sample_rate_hz: f32,
    channels: usize,
    global_bypass: bool,
    wet_mix: f32,
    target_wet_mix: f32,
    bypass_step_per_frame: f32,
    param_smooth_coeff: f32,

    current_space: f32,
    current_decay_secs: f32,
    current_brightness: f32,
    current_character: f32,
    current_distance: f32,
    current_pre_delay_frames: f32,
    target_pre_delay_frames: f32,
    current_stereo_width: f32,
    current_dry_gain: f32,
    target_dry_gain: f32,
    current_wet_gain: f32,
    target_wet_gain: f32,
    current_mix: f32,
    target_mix: f32,
    current_freeze_fade: f32,

    crossover_alphas: [f32; 3],
    decay_nodes: [ReverbDecayNode; MAX_REVERB_DECAY_NODES],
    decay_node_count: usize,
    post_eq_bands: [EqBand; MAX_REVERB_POST_EQ_BANDS],
    post_eq_count: usize,
    post_eq_coeffs: [[f32; 5]; MAX_REVERB_POST_EQ_BANDS],
    post_eq_dirty: bool,
    control_dirty: bool,

    duck_env: f32,
    duck_gain: f32,
    duck_attack_coeff: f32,
    duck_release_coeff: f32,

    gate_env: f32,
    gate_gain: f32,
    gate_hold_frames: usize,
    gate_attack_coeff: f32,
    gate_release_coeff: f32,

    remaining_active_frames: usize,
    tank_active: bool,
    channel_states: Vec<ChannelReverbState>,
    wet_scratch: Vec<f32>,
    raw_scratch: Vec<f32>,
    active_channels_scratch: Vec<usize>,
    meter: Option<Arc<DynamicsMeterAtomics>>,
}

impl ReverbProcessor {
    pub fn new(
        mut settings: ReverbSettings,
        bypass: bool,
        meter: Option<Arc<DynamicsMeterAtomics>>,
    ) -> Self {
        settings.normalize();
        let initial_wet = if bypass { 0.0 } else { 1.0 };
        let dry_g = db_to_gain(settings.dry_db);
        let wet_g = db_to_gain(settings.wet_db);
        let mix = settings.mix;

        Self {
            current_space: settings.space,
            current_decay_secs: settings.decay_secs,
            current_brightness: settings.brightness,
            current_character: settings.character,
            current_distance: settings.distance,
            current_pre_delay_frames: 0.0,
            target_pre_delay_frames: 0.0,
            current_stereo_width: settings.stereo_width,
            current_dry_gain: dry_g,
            target_dry_gain: dry_g,
            current_wet_gain: wet_g,
            target_wet_gain: wet_g,
            current_mix: mix,
            target_mix: mix,
            current_freeze_fade: if settings.freeze { 1.0 } else { 0.0 },
            settings,
            sample_rate_hz: 48_000.0,
            channels: 0,
            global_bypass: bypass,
            wet_mix: initial_wet,
            target_wet_mix: initial_wet,
            bypass_step_per_frame: 1.0 / (BYPASS_SMOOTH_SECS * 48_000.0),
            param_smooth_coeff: 0.002,
            crossover_alphas: [0.03, 0.12, 0.40],
            decay_nodes: std::array::from_fn(|_| ReverbDecayNode::default()),
            decay_node_count: 0,
            post_eq_bands: std::array::from_fn(|_| {
                EqBand::new(0, EqFilterType::Bell, 1_000.0, 0.0, 1.0)
            }),
            post_eq_count: 0,
            post_eq_coeffs: [[1.0, 0.0, 0.0, 0.0, 0.0]; MAX_REVERB_POST_EQ_BANDS],
            post_eq_dirty: true,
            control_dirty: true,
            duck_env: 0.0,
            duck_gain: 1.0,
            duck_attack_coeff: 0.01,
            duck_release_coeff: 0.001,
            gate_env: 0.0,
            gate_gain: 1.0,
            gate_hold_frames: 0,
            gate_attack_coeff: 0.01,
            gate_release_coeff: 0.001,
            remaining_active_frames: 0,
            tank_active: false,
            channel_states: Vec::new(),
            wet_scratch: Vec::new(),
            raw_scratch: Vec::new(),
            active_channels_scratch: Vec::new(),
            meter,
        }
    }

    fn update_control_coeffs(&mut self, chunk_frames: usize) {
        let sr = self.sample_rate_hz.max(1.0);
        let dt_secs = chunk_frames as f32 / sr;
        let alpha = (1.0 - (-dt_secs / PARAM_SMOOTH_SECS).exp()).clamp(0.01, 1.0);

        self.current_space += (self.settings.space - self.current_space) * alpha;
        self.current_decay_secs += (self.settings.decay_secs - self.current_decay_secs) * alpha;
        self.current_brightness += (self.settings.brightness - self.current_brightness) * alpha;
        self.current_character += (self.settings.character - self.current_character) * alpha;
        self.current_distance += (self.settings.distance - self.current_distance) * alpha;
        self.current_stereo_width +=
            (self.settings.stereo_width - self.current_stereo_width) * alpha;
        let freeze_target = if self.settings.freeze { 1.0 } else { 0.0 };
        self.current_freeze_fade += (freeze_target - self.current_freeze_fade) * alpha;

        let space_scale = 0.25 + self.current_space * 1.85;
        let mod_depth_frames = if self.settings.freeze {
            0.0
        } else {
            (0.05 + self.current_character * 1.45) * 0.001 * sr
        };
        let lfo_rate_hz = 0.22 + self.current_character * 1.35;
        let lfo_inc = (lfo_rate_hz * dt_secs).clamp(0.0, 0.25);

        let mut band_rt60 = [1.0_f32; 4];
        let active_decay_nodes = &self.decay_nodes[..self.decay_node_count];
        for (b, &center_hz) in DECAY_BAND_CENTERS_HZ.iter().enumerate() {
            let mul = ReverbSettings::evaluate_decay_multiplier(
                active_decay_nodes,
                self.current_brightness,
                center_hz,
            );
            band_rt60[b] = (self.current_decay_secs * mul).clamp(0.02, 100.0);
        }

        for (ch, st) in self.channel_states.iter_mut().enumerate() {
            let ch_spread = 1.0 + ((ch % 7) as f32 - 3.0) * 0.017;
            for tap in 0..FDN_ORDER {
                let mut phase = st.fdn_lfo_phases[tap] + lfo_inc * (1.0 + (tap as f32) * 0.07);
                if phase >= 1.0 {
                    phase -= phase.floor();
                }
                st.fdn_lfo_phases[tap] = phase;
                let mod_off = if mod_depth_frames > 1e-3 {
                    (TAU * phase).sin() * mod_depth_frames
                } else {
                    0.0
                };
                let base_frames = FDN_BASE_MS[tap] * space_scale * ch_spread * 0.001 * sr;
                st.fdn_delay_frames[tap] =
                    (base_frames + mod_off).clamp(4.0, (st.fdn_stride - 3) as f32);

                let line_secs = st.fdn_delay_frames[tap] / sr;
                for (b, &rt60) in band_rt60.iter().enumerate() {
                    // g = 10^(-3 * delay_secs / rt60) => -60 dB at t = rt60
                    let g = 10.0_f32.powf((-3.0 * line_secs / rt60).max(-6.0));
                    st.fdn_band_gains[tap][b] = g.clamp(0.0, 0.9997);
                }
            }

            let early_scale = (0.35 + self.current_space * 1.35) * (1.0 + (ch % 4) as f32 * 0.06);
            for (k, &ms) in EARLY_BASE_MS.iter().enumerate() {
                st.early_offsets[k] =
                    (ms * early_scale * 0.001 * sr).clamp(1.0, MAX_EARLY_MS * 0.001 * sr);
            }
        }

        if self.post_eq_dirty {
            for idx in 0..MAX_REVERB_POST_EQ_BANDS {
                if idx < self.post_eq_count {
                    let band = &self.post_eq_bands[idx];
                    let active = band.enabled
                        && (!band.filter_type.uses_gain() || band.gain_db.abs() >= 1e-4);
                    let c = if active {
                        biquad_coefficients_f64(
                            band.filter_type,
                            f64::from(sr),
                            f64::from(band.freq_hz),
                            f64::from(band.gain_db),
                            f64::from(band.q),
                        )
                    } else {
                        [1.0, 0.0, 0.0, 0.0, 0.0]
                    };
                    self.post_eq_coeffs[idx] = [
                        c[0] as f32,
                        c[1] as f32,
                        c[2] as f32,
                        c[3] as f32,
                        c[4] as f32,
                    ];
                } else {
                    self.post_eq_coeffs[idx] = [1.0, 0.0, 0.0, 0.0, 0.0];
                }
            }
            self.post_eq_dirty = false;
        }

        self.duck_attack_coeff =
            1.0 - (-1.0 / (self.settings.ducking_attack_ms.max(1.0) * 0.001 * sr)).exp();
        self.duck_release_coeff =
            1.0 - (-1.0 / (self.settings.ducking_release_ms.max(5.0) * 0.001 * sr)).exp();
        self.gate_attack_coeff = 1.0 - (-1.0 / (0.005 * sr)).exp();
        self.gate_release_coeff =
            1.0 - (-1.0 / (self.settings.auto_gate_release_ms.max(10.0) * 0.001 * sr)).exp();
        self.control_dirty = false;
    }

    fn tail_horizon_frames(&self) -> usize {
        let sr = self.sample_rate_hz.max(1.0);
        let max_fdn_ms = FDN_BASE_MS[FDN_ORDER - 1] * (0.25 + self.current_space * 1.85) * 1.15;
        let max_ms = self.settings.pre_delay_ms + MAX_EARLY_MS + max_fdn_ms + 32.0;
        ((max_ms * 0.001 * sr).ceil() as usize).max(256)
    }

    fn sync_targets_from_settings(&mut self) {
        let sr = self.sample_rate_hz.max(1.0);
        self.target_pre_delay_frames = (self
            .settings
            .pre_delay_ms
            .clamp(0.0, MAX_REVERB_PRE_DELAY_MS)
            * 0.001
            * sr)
            .clamp(0.0, MAX_REVERB_PRE_DELAY_MS * 0.001 * sr);
        self.target_dry_gain = db_to_gain(self.settings.dry_db);
        self.target_wet_gain = db_to_gain(self.settings.wet_db);
        self.target_mix = self.settings.mix.clamp(0.0, 1.0);
        for (ch, st) in self.channel_states.iter_mut().enumerate() {
            st.target_participation = self.settings.channel_weight(ch);
        }
        self.decay_node_count = self.settings.decay_nodes.len().min(MAX_REVERB_DECAY_NODES);
        for (dst, src) in self
            .decay_nodes
            .iter_mut()
            .zip(self.settings.decay_nodes.iter())
        {
            *dst = src.clone();
        }
        self.post_eq_count = self
            .settings
            .post_eq
            .bands
            .len()
            .min(MAX_REVERB_POST_EQ_BANDS);
        for (dst, src) in self
            .post_eq_bands
            .iter_mut()
            .zip(self.settings.post_eq.bands.iter())
        {
            *dst = src.clone();
        }
        self.control_dirty = true;
        self.post_eq_dirty = true;
    }
}

impl DspProcessor for ReverbProcessor {
    fn prepare(&mut self, spec: DspProcessSpec) -> Result<(), DspPrepareError> {
        let sr = spec.format().sample_rate_hz().max(1) as f32;
        let channels = spec.format().channels() as usize;
        if channels == 0 {
            return Err(DspPrepareError::UnsupportedFormat);
        }

        self.sample_rate_hz = sr;
        self.channels = channels;
        self.bypass_step_per_frame = 1.0 / (BYPASS_SMOOTH_SECS * sr).max(1.0);
        self.param_smooth_coeff = 1.0 - (-1.0 / (PARAM_SMOOTH_SECS * sr)).exp();

        for (i, &hz) in DECAY_CROSSOVER_HZ.iter().enumerate() {
            let clamped = hz.min(sr * 0.42);
            self.crossover_alphas[i] = (1.0 - (-TAU * clamped / sr).exp()).clamp(0.0001, 0.99);
        }

        self.channel_states = (0..channels)
            .map(|ch| ChannelReverbState::new(ch, sr))
            .collect();
        self.wet_scratch = vec![0.0_f32; channels];
        self.raw_scratch = vec![0.0_f32; channels];
        self.active_channels_scratch = vec![0usize; channels];

        self.sync_targets_from_settings();
        self.current_pre_delay_frames = self.target_pre_delay_frames;
        self.current_dry_gain = self.target_dry_gain;
        self.current_wet_gain = self.target_wet_gain;
        self.current_mix = self.target_mix;
        for st in &mut self.channel_states {
            st.current_participation = st.target_participation;
        }
        self.update_control_coeffs(CTRL_STRIDE);
        self.remaining_active_frames = 0;
        self.tank_active = false;
        Ok(())
    }

    fn set_parameter(&mut self, id: u32, value: f32) -> Result<(), DspParameterError> {
        if !value.is_finite() {
            return Err(DspParameterError::NonFinite);
        }
        match id {
            REVERB_PARAM_BYPASS => {
                self.global_bypass = value >= 0.5;
                self.target_wet_mix = if self.global_bypass { 0.0 } else { 1.0 };
                Ok(())
            }
            REVERB_PARAM_SPACE => {
                self.settings.space = value.clamp(0.0, 1.0);
                self.control_dirty = true;
                Ok(())
            }
            REVERB_PARAM_DECAY_SECS => {
                self.settings.decay_secs =
                    value.clamp(MIN_REVERB_DECAY_SECS, MAX_REVERB_DECAY_SECS);
                self.control_dirty = true;
                Ok(())
            }
            REVERB_PARAM_BRIGHTNESS => {
                self.settings.brightness = value.clamp(-1.0, 1.0);
                self.control_dirty = true;
                Ok(())
            }
            REVERB_PARAM_CHARACTER => {
                self.settings.character = value.clamp(0.0, 1.0);
                self.control_dirty = true;
                Ok(())
            }
            REVERB_PARAM_DISTANCE => {
                self.settings.distance = value.clamp(0.0, 1.0);
                Ok(())
            }
            REVERB_PARAM_PRE_DELAY_MS => {
                self.settings.pre_delay_ms = value.clamp(0.0, MAX_REVERB_PRE_DELAY_MS);
                self.target_pre_delay_frames =
                    self.settings.pre_delay_ms * 0.001 * self.sample_rate_hz.max(1.0);
                Ok(())
            }
            REVERB_PARAM_STEREO_WIDTH => {
                self.settings.stereo_width = value.clamp(0.0, 1.5);
                Ok(())
            }
            REVERB_PARAM_DUCKING_AMOUNT => {
                self.settings.ducking_amount = value.clamp(0.0, 1.0);
                Ok(())
            }
            REVERB_PARAM_DUCKING_ATTACK_MS => {
                self.settings.ducking_attack_ms = value.clamp(1.0, 100.0);
                self.control_dirty = true;
                Ok(())
            }
            REVERB_PARAM_DUCKING_RELEASE_MS => {
                self.settings.ducking_release_ms = value.clamp(20.0, 1_500.0);
                self.control_dirty = true;
                Ok(())
            }
            REVERB_PARAM_AUTO_GATE_ENABLED => {
                self.settings.auto_gate_enabled = value >= 0.5;
                if !self.settings.auto_gate_enabled {
                    self.gate_gain = 1.0;
                }
                Ok(())
            }
            REVERB_PARAM_AUTO_GATE_THRESHOLD_DB => {
                self.settings.auto_gate_threshold_db = value.clamp(-80.0, -18.0);
                Ok(())
            }
            REVERB_PARAM_AUTO_GATE_RELEASE_MS => {
                self.settings.auto_gate_release_ms = value.clamp(30.0, 1_500.0);
                self.control_dirty = true;
                Ok(())
            }
            REVERB_PARAM_FREEZE => {
                self.settings.freeze = value >= 0.5;
                self.control_dirty = true;
                Ok(())
            }
            REVERB_PARAM_DRY_DB => {
                self.settings.dry_db = value.clamp(-60.0, 12.0);
                self.target_dry_gain = db_to_gain(self.settings.dry_db);
                Ok(())
            }
            REVERB_PARAM_WET_DB => {
                self.settings.wet_db = value.clamp(-60.0, 12.0);
                self.target_wet_gain = db_to_gain(self.settings.wet_db);
                Ok(())
            }
            REVERB_PARAM_MIX => {
                self.settings.mix = value.clamp(0.0, 1.0);
                self.target_mix = self.settings.mix;
                Ok(())
            }
            REVERB_PARAM_POST_EQ_COUNT => {
                let next_count = (value.round().max(0.0) as usize).min(MAX_REVERB_POST_EQ_BANDS);
                if next_count != self.post_eq_count {
                    let reset_from = next_count.min(self.post_eq_count);
                    for st in &mut self.channel_states {
                        for bq in &mut st.post_eq_states[reset_from..] {
                            bq.reset();
                        }
                    }
                    self.post_eq_count = next_count;
                    self.post_eq_dirty = true;
                }
                Ok(())
            }
            REVERB_PARAM_DECAY_NODE_COUNT => {
                let next_count = (value.round().max(0.0) as usize).min(MAX_REVERB_DECAY_NODES);
                if next_count != self.decay_node_count {
                    self.decay_node_count = next_count;
                    self.control_dirty = true;
                }
                Ok(())
            }
            id if (REVERB_PARAM_DECAY_NODE_BASE
                ..REVERB_PARAM_DECAY_NODE_BASE
                    + (MAX_REVERB_DECAY_NODES as u32) * REVERB_DECAY_NODE_STRIDE)
                .contains(&id) =>
            {
                let offset = id - REVERB_PARAM_DECAY_NODE_BASE;
                let idx = (offset / REVERB_DECAY_NODE_STRIDE) as usize;
                let field = offset % REVERB_DECAY_NODE_STRIDE;
                let Some(node) = self.decay_nodes.get_mut(idx) else {
                    return Err(DspParameterError::Unsupported);
                };
                match field {
                    REVERB_DECAY_NODE_FIELD_FREQ => node.freq_hz = value.clamp(20.0, 20_000.0),
                    REVERB_DECAY_NODE_FIELD_RATE => node.rate = value.clamp(0.25, 4.0),
                    REVERB_DECAY_NODE_FIELD_ENABLED => node.enabled = value >= 0.5,
                    REVERB_DECAY_NODE_FIELD_TYPE => {
                        node.filter_type =
                            EqFilterType::from_index(value.round().max(0.0) as usize);
                    }
                    REVERB_DECAY_NODE_FIELD_Q => {
                        node.q = value.clamp(MIN_DECAY_NODE_Q, MAX_DECAY_NODE_Q);
                    }
                    _ => return Err(DspParameterError::Unsupported),
                }
                self.control_dirty = true;
                Ok(())
            }
            id if (REVERB_PARAM_POST_EQ_BASE
                ..REVERB_PARAM_POST_EQ_BASE
                    + (MAX_REVERB_POST_EQ_BANDS as u32) * REVERB_POST_EQ_STRIDE)
                .contains(&id) =>
            {
                let offset = id - REVERB_PARAM_POST_EQ_BASE;
                let idx = (offset / REVERB_POST_EQ_STRIDE) as usize;
                let field = offset % REVERB_POST_EQ_STRIDE;
                let Some(band) = self.post_eq_bands.get_mut(idx) else {
                    return Err(DspParameterError::Unsupported);
                };
                match field {
                    REVERB_POST_EQ_FIELD_ENABLED => band.enabled = value >= 0.5,
                    REVERB_POST_EQ_FIELD_TYPE => {
                        let next_type = EqFilterType::from_index(value.round().max(0.0) as usize);
                        if band.filter_type != next_type {
                            band.filter_type = next_type;
                            for st in &mut self.channel_states {
                                st.post_eq_states[idx].reset();
                            }
                        }
                    }
                    REVERB_POST_EQ_FIELD_FREQ => band.freq_hz = value.clamp(20.0, 20_000.0),
                    REVERB_POST_EQ_FIELD_GAIN => band.gain_db = value.clamp(-24.0, 24.0),
                    REVERB_POST_EQ_FIELD_Q => band.q = value.clamp(0.1, 18.0),
                    _ => return Err(DspParameterError::Unsupported),
                }
                self.post_eq_dirty = true;
                Ok(())
            }
            id if (REVERB_PARAM_PARTICIPATION_BASE
                ..REVERB_PARAM_PARTICIPATION_BASE + MAX_SPATIAL_PARTICIPATION_CHANNELS as u32)
                .contains(&id) =>
            {
                let ch = (id - REVERB_PARAM_PARTICIPATION_BASE) as usize;
                let w = value.clamp(0.0, 1.0);
                if self.settings.channel_participation.len() <= ch {
                    self.settings.channel_participation.resize(ch + 1, 1.0);
                }
                self.settings.channel_participation[ch] = w;
                if let Some(st) = self.channel_states.get_mut(ch) {
                    st.target_participation = w;
                }
                Ok(())
            }
            _ => Err(DspParameterError::Unsupported),
        }
    }

    fn process(&mut self, block: &mut DspAudioBlock<'_>) {
        let channels = block.channels();
        let frames = block.frames();
        if frames == 0 || channels == 0 || channels != self.channels {
            return;
        }

        if self.wet_mix <= 0.0 && self.target_wet_mix <= 0.0 {
            if self.tank_active || self.remaining_active_frames > 0 {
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

        let horizon = self.tail_horizon_frames();
        let param_alpha = self.param_smooth_coeff;
        let sr = self.sample_rate_hz.max(1.0);
        let gate_thresh_lin = db_to_gain(self.settings.auto_gate_threshold_db);
        let gate_hold_max = (0.04 * sr).round() as usize;
        let mut in_peak = 0.0_f32;
        let mut out_peak = 0.0_f32;
        let mut min_duck_gr_db = 0.0_f32;

        for chunk_start in (0..frames).step_by(CTRL_STRIDE) {
            let chunk_len = CTRL_STRIDE.min(frames - chunk_start);
            self.update_control_coeffs(chunk_len);

            let diff_g = 0.32 + self.current_character * 0.42;
            let early_gain = (1.0 - self.current_distance).sqrt();
            let late_gain = self.current_distance.sqrt();
            let fdn_excite_scale = 0.20 + 0.80 * late_gain;
            let early_scale = 0.15 + 0.85 * early_gain;
            let freeze_mix = self.current_freeze_fade;
            let frozen_tank = self.settings.freeze && freeze_mix > 0.99;
            let width = self.current_stereo_width;
            let duck_amt = self.settings.ducking_amount;
            let auto_gate = self.settings.auto_gate_enabled;
            let alphas = self.crossover_alphas;

            for local_f in 0..chunk_len {
                let frame_idx = chunk_start + local_f;
                self.current_pre_delay_frames +=
                    (self.target_pre_delay_frames - self.current_pre_delay_frames) * param_alpha;
                self.current_dry_gain +=
                    (self.target_dry_gain - self.current_dry_gain) * param_alpha;
                self.current_wet_gain +=
                    (self.target_wet_gain - self.current_wet_gain) * param_alpha;
                self.current_mix += (self.target_mix - self.current_mix) * param_alpha;
                if self.wet_mix < self.target_wet_mix {
                    self.wet_mix =
                        (self.wet_mix + self.bypass_step_per_frame).min(self.target_wet_mix);
                } else if self.wet_mix > self.target_wet_mix {
                    self.wet_mix =
                        (self.wet_mix - self.bypass_step_per_frame).max(self.target_wet_mix);
                }

                let base = frame_idx * channels;
                let mut frame_in_peak = 0.0_f32;
                let mut active_count = 0usize;
                {
                    let samples = block.samples();
                    for ch in 0..channels {
                        let raw = samples[base + ch];
                        self.raw_scratch[ch] = raw;
                        let abs_r = raw.abs();
                        in_peak = in_peak.max(abs_r);

                        let st = &mut self.channel_states[ch];
                        st.current_participation +=
                            (st.target_participation - st.current_participation) * param_alpha;
                        if st.current_participation > 1e-4 || st.active_energy {
                            self.active_channels_scratch[active_count] = ch;
                            active_count += 1;
                            if st.current_participation > 1e-4 {
                                frame_in_peak = frame_in_peak.max(abs_r * st.current_participation);
                            }
                        }
                    }
                }

                // Ducking envelope tracks participating dry excitation level.
                if frame_in_peak >= self.duck_env {
                    self.duck_env += (frame_in_peak - self.duck_env) * self.duck_attack_coeff;
                } else {
                    self.duck_env = flush_denormal(
                        self.duck_env + (frame_in_peak - self.duck_env) * self.duck_release_coeff,
                    );
                }
                let duck_target = if duck_amt > 1e-4 && self.duck_env > 0.002 {
                    let over = (self.duck_env / 0.05).max(1.0);
                    let atten = (1.0 / (1.0 + duck_amt * 12.0 * (over - 1.0).min(8.0))).max(0.0158); // down to -36 dB
                    atten
                } else {
                    1.0
                };
                self.duck_gain += (duck_target - self.duck_gain) * 0.05;
                if self.duck_gain < 0.999 {
                    min_duck_gr_db = min_duck_gr_db.min(20.0 * self.duck_gain.max(1e-4).log10());
                }

                let mut frame_tank_peak = 0.0_f32;
                let mut frame_wet_peak = 0.0_f32;

                // Option A: run each participating channel's decorrelated Pre-Delay + Diffuser + 8-tap FDN.
                for k in 0..active_count {
                    let ch = self.active_channels_scratch[k];
                    let raw = self.raw_scratch[ch];
                    let st = &mut self.channel_states[ch];
                    let p = st.current_participation;

                    // Pre-Delay write & read + Early Reflection taps.
                    let pd_in = flush_denormal(raw * p * (1.0 - freeze_mix));
                    let pd_out = if self.current_pre_delay_frames < 1.0 {
                        pd_in
                    } else {
                        st.read_pd(self.current_pre_delay_frames)
                    };
                    let mut early_sum = 0.0_f32;
                    for tap in 0..EARLY_TAP_COUNT {
                        let d = self.current_pre_delay_frames + st.early_offsets[tap];
                        early_sum += st.read_pd(d) * EARLY_TAP_WEIGHTS[tap];
                    }
                    st.pd_buf[st.pd_write] = pd_in;
                    st.pd_write += 1;
                    if st.pd_write >= st.pd_buf.len() {
                        st.pd_write = 0;
                    }

                    // 4-stage Schroeder Allpass Input Diffuser.
                    let mut diff_x = pd_out * fdn_excite_scale;
                    for diffuser in st.diffusers.iter_mut().take(DIFFUSER_STAGES) {
                        diff_x = diffuser.process(diff_x, diff_g);
                    }

                    // Read 8 FDN lines.
                    let mut taps = [0.0_f32; FDN_ORDER];
                    let mut line_peak = 0.0_f32;
                    for (t, tap_val) in taps.iter_mut().enumerate() {
                        let v = st.read_fdn(t, st.fdn_delay_frames[t]);
                        *tap_val = v;
                        line_peak = line_peak.max(v.abs());
                    }
                    frame_tank_peak = frame_tank_peak.max(line_peak);

                    // Wet sum before stereo cross-feed (even/odd balanced tap sum for clean phase).
                    let fdn_sum = (taps[0] - taps[1] + taps[2] - taps[3] + taps[4] - taps[5]
                        + taps[6]
                        - taps[7])
                        * 0.35355339_f32;

                    // Unitary Hadamard 8x8 feedback matrix.
                    let mut mixed = taps;
                    fwht8(&mut mixed);

                    // 4-band complementary Decay Rate EQ + Freeze in feedback loop, then write back.
                    let exc = diff_x * 0.35355339_f32;
                    let w_base = st.fdn_write;
                    let stride = st.fdn_stride;
                    let freeze_blend = freeze_mix;
                    for t in 0..FDN_ORDER {
                        let x = mixed[t];
                        let fb_damped = if frozen_tank {
                            x
                        } else {
                            let lp = &mut st.fdn_lp[t];
                            lp[0] = flush_denormal(lp[0] + alphas[0] * (x - lp[0]));
                            lp[1] = flush_denormal(lp[1] + alphas[1] * (x - lp[1]));
                            lp[2] = flush_denormal(lp[2] + alphas[2] * (x - lp[2]));
                            let b0 = lp[0];
                            let b1 = lp[1] - lp[0];
                            let b2 = lp[2] - lp[1];
                            let b3 = x - lp[2];
                            let g = &st.fdn_band_gains[t];
                            let damped = b0 * g[0] + b1 * g[1] + b2 * g[2] + b3 * g[3];
                            damped * (1.0 - freeze_blend) + x * freeze_blend
                        };
                        let write_v = flush_denormal((exc + fb_damped).clamp(-8.0, 8.0));
                        st.fdn_buf[t * stride + w_base] = write_v;
                    }
                    st.fdn_write = if w_base + 1 >= stride { 0 } else { w_base + 1 };

                    let wet_raw = flush_denormal(early_sum * early_scale + fdn_sum);
                    self.wet_scratch[ch] = wet_raw;
                    st.active_energy =
                        line_peak > SILENCE_FLOOR || wet_raw.abs() > SILENCE_FLOOR || p > 1e-4;
                }

                // Cross-channel Stereo Width coupling strictly across participating channels.
                if active_count >= 2 && (width - 1.0).abs() > 1e-4 {
                    let mut sum = 0.0_f32;
                    for k in 0..active_count {
                        let ch = self.active_channels_scratch[k];
                        sum += self.wet_scratch[ch];
                    }
                    let mean = sum / (active_count as f32);
                    for k in 0..active_count {
                        let ch = self.active_channels_scratch[k];
                        let w_val = self.wet_scratch[ch];
                        self.wet_scratch[ch] = if width <= 1.0 {
                            mean * (1.0 - width) + w_val * width
                        } else {
                            w_val + (w_val - mean) * (width - 1.0)
                        };
                    }
                }

                // Measure wet peak before Auto-Gate for gate detector.
                for k in 0..active_count {
                    let ch = self.active_channels_scratch[k];
                    frame_wet_peak = frame_wet_peak.max(self.wet_scratch[ch].abs());
                }

                // Auto-Gate envelope & gain.
                if auto_gate {
                    let detect = frame_wet_peak.max(frame_in_peak);
                    if detect >= self.gate_env {
                        self.gate_env += (detect - self.gate_env) * self.gate_attack_coeff;
                    } else {
                        self.gate_env = flush_denormal(
                            self.gate_env + (detect - self.gate_env) * self.gate_release_coeff,
                        );
                    }
                    if self.gate_env >= gate_thresh_lin {
                        self.gate_hold_frames = gate_hold_max;
                        self.gate_gain += (1.0 - self.gate_gain) * self.gate_attack_coeff;
                    } else if self.gate_hold_frames > 0 {
                        self.gate_hold_frames -= 1;
                    } else {
                        self.gate_gain = flush_denormal(
                            self.gate_gain + (0.0 - self.gate_gain) * self.gate_release_coeff,
                        );
                    }
                } else {
                    self.gate_gain = 1.0;
                }

                // Apply Ducking + Auto-Gate + 6-band Post-EQ + Dry/Wet/Mix + Bypass crossfade.
                let wet_scale =
                    self.current_wet_gain * self.current_mix * self.duck_gain * self.gate_gain;
                let dry_scale = self.current_dry_gain;
                let bypass_wet = self.wet_mix;
                let out_samples = block.samples_mut();

                for k in 0..active_count {
                    let ch = self.active_channels_scratch[k];
                    let raw = self.raw_scratch[ch];
                    let st = &mut self.channel_states[ch];
                    let p = st.current_participation;

                    let mut w = self.wet_scratch[ch];
                    for (eq_state, coeffs) in st
                        .post_eq_states
                        .iter_mut()
                        .zip(self.post_eq_coeffs.iter())
                        .take(self.post_eq_count)
                    {
                        w = eq_state.process(w, coeffs);
                    }
                    let wet_out = w * wet_scale * p;
                    let dry_out = if p <= 1e-4 { raw } else { raw * dry_scale };
                    let processed = dry_out + wet_out;
                    let out_s = flush_denormal(raw * (1.0 - bypass_wet) + processed * bypass_wet);
                    out_samples[base + ch] = out_s;
                    out_peak = out_peak.max(out_s.abs());
                }

                // Update tail-active tracking cleanly for Pause / Stop / EOF ring-out.
                if frame_in_peak > SILENCE_FLOOR
                    || frame_tank_peak > SILENCE_FLOOR
                    || frame_wet_peak > SILENCE_FLOOR
                {
                    if auto_gate && self.gate_gain <= 1e-4 && frame_in_peak <= SILENCE_FLOOR {
                        self.remaining_active_frames = 0;
                    } else {
                        self.remaining_active_frames = horizon;
                    }
                } else {
                    self.remaining_active_frames = self.remaining_active_frames.saturating_sub(1);
                }
                self.tank_active = self.remaining_active_frames > 0
                    || (self.settings.freeze && !self.global_bypass);
            }
        }

        if let Some(meter) = &self.meter {
            meter.record_block(min_duck_gr_db, in_peak, out_peak);
        }
    }

    fn reset_state(&mut self) {
        for st in &mut self.channel_states {
            st.reset();
        }
        self.duck_env = 0.0;
        self.duck_gain = 1.0;
        self.gate_env = 0.0;
        self.gate_gain = if self.settings.auto_gate_enabled {
            0.0
        } else {
            1.0
        };
        self.gate_hold_frames = 0;
        self.remaining_active_frames = 0;
        self.tank_active = false;
        if let Some(meter) = &self.meter {
            meter.record_block(0.0, 0.0, 0.0);
        }
    }

    fn is_quiescent(&self) -> bool {
        if self.settings.freeze && !self.global_bypass {
            return false;
        }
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

    #[test]
    fn reverb_emits_dense_tail_and_becomes_quiescent_after_decay() {
        let mut settings = ReverbSettings {
            decay_secs: 0.25,
            pre_delay_ms: 0.0,
            dry_db: -60.0,
            wet_db: 0.0,
            mix: 1.0,
            ..ReverbSettings::default()
        };
        settings.normalize();
        let format = DspFormat::new(48_000, 2).unwrap();
        let spec = DspProcessSpec::new(format, 64).unwrap();
        let mut proc = ReverbProcessor::new(settings, false, None);
        proc.prepare(spec).unwrap();
        assert!(proc.has_tail());

        let mut impulse = vec![0.0_f32; 64 * 2];
        impulse[0] = 1.0;
        impulse[1] = 1.0;
        {
            let mut block = DspAudioBlock::new(&mut impulse, format).unwrap();
            proc.process(&mut block);
        }
        assert!(!proc.is_quiescent());

        // Render silence for 100ms: must produce audible tail across both channels.
        let mut tail_peak = 0.0_f32;
        let mut buf = vec![0.0_f32; 64 * 2];
        for _ in 0..80 {
            buf.fill(0.0);
            let mut block = DspAudioBlock::new(&mut buf, format).unwrap();
            proc.process(&mut block);
            for &s in &buf {
                assert!(s.is_finite());
                tail_peak = tail_peak.max(s.abs());
            }
        }
        assert!(
            tail_peak > 0.02,
            "expected audible reverb tail, got {tail_peak}"
        );

        // Render enough silence for 0.25s RT60 + horizon to reach quiescence.
        for _ in 0..4_500 {
            buf.fill(0.0);
            let mut block = DspAudioBlock::new(&mut buf, format).unwrap();
            proc.process(&mut block);
            if proc.is_quiescent() {
                break;
            }
        }
        assert!(
            proc.is_quiescent(),
            "short reverb should become quiescent cleanly"
        );
    }

    #[test]
    fn non_participating_channels_stay_100_percent_dry_and_untouched() {
        let mut settings = ReverbSettings {
            decay_secs: 1.5,
            dry_db: -60.0,
            wet_db: 0.0,
            mix: 1.0,
            channel_participation: vec![1.0, 0.0, 1.0, 0.0],
            ..ReverbSettings::default()
        };
        settings.normalize();
        let format = DspFormat::new(48_000, 4).unwrap();
        let spec = DspProcessSpec::new(format, 64).unwrap();
        let mut proc = ReverbProcessor::new(settings, false, None);
        proc.prepare(spec).unwrap();

        let mut samples = vec![0.0_f32; 64 * 4];
        for f in 0..64 {
            samples[f * 4] = 0.8;
            samples[f * 4 + 1] = 0.25;
            samples[f * 4 + 2] = -0.6;
            samples[f * 4 + 3] = -0.45;
        }
        let mut block = DspAudioBlock::new(&mut samples, format).unwrap();
        proc.process(&mut block);

        // Channels 1 and 3 were excluded (0.0 participation) -> must remain exact raw dry samples.
        for f in 0..64 {
            assert!((samples[f * 4 + 1] - 0.25).abs() < 1e-6);
            assert!((samples[f * 4 + 3] + 0.45).abs() < 1e-6);
        }
    }

    #[test]
    fn freeze_holds_tail_indefinitely_and_auto_gate_closes_quiet_tail() {
        let format = DspFormat::new(48_000, 2).unwrap();
        let spec = DspProcessSpec::new(format, 64).unwrap();

        // 1. Freeze sustains energy without decaying to silence.
        let mut freeze_cfg = ReverbSettings {
            decay_secs: 0.3,
            dry_db: -60.0,
            wet_db: 0.0,
            mix: 1.0,
            ..ReverbSettings::default()
        };
        freeze_cfg.normalize();
        let mut proc = ReverbProcessor::new(freeze_cfg, false, None);
        proc.prepare(spec).unwrap();

        let mut buf = vec![0.0_f32; 64 * 2];
        for f in 0..64 {
            buf[f * 2] = 0.7;
            buf[f * 2 + 1] = -0.7;
        }
        proc.process(&mut DspAudioBlock::new(&mut buf, format).unwrap());
        for _ in 0..40 {
            buf.fill(0.0);
            proc.process(&mut DspAudioBlock::new(&mut buf, format).unwrap());
        }
        proc.set_parameter(REVERB_PARAM_FREEZE, 1.0).unwrap();
        for _ in 0..1_500 {
            buf.fill(0.0);
            proc.process(&mut DspAudioBlock::new(&mut buf, format).unwrap());
        }
        assert!(!proc.is_quiescent());
        let frozen_peak = buf.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(
            frozen_peak > 0.01,
            "frozen reverb tail must keep ringing: {frozen_peak}"
        );

        // Unfreezing lets it decay to quiescence.
        proc.set_parameter(REVERB_PARAM_FREEZE, 0.0).unwrap();
        for _ in 0..4_500 {
            buf.fill(0.0);
            proc.process(&mut DspAudioBlock::new(&mut buf, format).unwrap());
            if proc.is_quiescent() {
                break;
            }
        }
        assert!(proc.is_quiescent());

        // 2. Auto-Gate cuts long decay tail below threshold cleanly.
        let gated_cfg = ReverbSettings {
            decay_secs: 15.0,
            auto_gate_enabled: true,
            auto_gate_threshold_db: -24.0,
            auto_gate_release_ms: 40.0,
            dry_db: -60.0,
            wet_db: 0.0,
            mix: 1.0,
            ..ReverbSettings::default()
        };
        let mut gated = ReverbProcessor::new(gated_cfg, false, None);
        gated.prepare(spec).unwrap();
        let mut quiet = vec![0.0_f32; 64 * 2];
        quiet[0] = 0.03;
        quiet[1] = -0.03;
        gated.process(&mut DspAudioBlock::new(&mut quiet, format).unwrap());
        for _ in 0..400 {
            quiet.fill(0.0);
            gated.process(&mut DspAudioBlock::new(&mut quiet, format).unwrap());
            if gated.is_quiescent() {
                break;
            }
        }
        assert!(
            gated.is_quiescent(),
            "Auto-Gate should close long quiet tail early"
        );
    }

    #[test]
    fn ducking_attenuates_wet_tail_while_dry_input_is_present() {
        let format = DspFormat::new(48_000, 2).unwrap();
        let spec = DspProcessSpec::new(format, 64).unwrap();

        let make_proc = |duck_amt: f32| {
            let cfg = ReverbSettings {
                decay_secs: 1.5,
                ducking_amount: duck_amt,
                ducking_attack_ms: 5.0,
                ducking_release_ms: 150.0,
                dry_db: -60.0,
                wet_db: 0.0,
                mix: 1.0,
                ..ReverbSettings::default()
            };
            let mut p = ReverbProcessor::new(cfg, false, None);
            p.prepare(spec).unwrap();
            p
        };

        let mut dry_only = make_proc(0.0);
        let mut ducked = make_proc(0.95);
        let mut b1 = vec![0.8_f32; 64 * 2];
        let mut b2 = vec![0.8_f32; 64 * 2];
        for _ in 0..40 {
            b1.fill(0.8);
            b2.fill(0.8);
            dry_only.process(&mut DspAudioBlock::new(&mut b1, format).unwrap());
            ducked.process(&mut DspAudioBlock::new(&mut b2, format).unwrap());
        }
        let rms1: f32 = b1.iter().map(|s| s * s).sum::<f32>().sqrt();
        let rms2: f32 = b2.iter().map(|s| s * s).sum::<f32>().sqrt();
        assert!(
            rms2 < rms1 * 0.5,
            "Ducking must significantly attenuate wet output during strong dry input (rms1={rms1}, rms2={rms2})"
        );
    }

    #[test]
    fn dynamic_post_eq_updates_via_control_preserve_active_reverb_tail() {
        use crate::audio::dsp::control::CueInsertControl;
        use crate::cue::{CueInsertEffect, CueInsertSlot, ParametricEqSettings};

        let format = DspFormat::new(48_000, 2).unwrap();
        let spec = DspProcessSpec::new(format, 64).unwrap();
        let rev = ReverbSettings {
            decay_secs: 1.5,
            pre_delay_ms: 0.0,
            dry_db: -60.0,
            wet_db: 0.0,
            mix: 1.0,
            ..ReverbSettings::default()
        };
        assert!(rev.post_eq.bands.is_empty());
        let (mut ctrl, mut owner) = CueInsertControl::new(
            spec,
            vec![CueInsertSlot {
                id: 1,
                bypass: false,
                effect: CueInsertEffect::Reverb(rev.clone()),
            }],
        );

        let mut buf = vec![0.0_f32; 64 * 2];
        buf[0] = 1.0;
        buf[1] = 1.0;
        owner
            .process_active_block(&mut DspAudioBlock::new(&mut buf, format).unwrap())
            .unwrap();
        for _ in 0..30 {
            buf.fill(0.0);
            owner
                .process_active_block(&mut DspAudioBlock::new(&mut buf, format).unwrap())
                .unwrap();
        }
        assert!(!owner.is_active_chain_quiescent());

        // Add HPF + Bell + LPF live while Reverb is ringing; tail must keep ringing cleanly.
        let mut updated = rev;
        updated.post_eq = ParametricEqSettings {
            bands: vec![
                EqBand::new(1, EqFilterType::Hpf, 200.0, 0.0, 0.707),
                EqBand::new(2, EqFilterType::Bell, 1_200.0, 6.0, 1.0),
                EqBand::new(3, EqFilterType::Lpf, 3_500.0, 0.0, 0.707),
            ],
            invert_polarity: false,
        };
        updated.normalize();
        ctrl.apply_inserts(vec![CueInsertSlot {
            id: 1,
            bypass: false,
            effect: CueInsertEffect::Reverb(updated),
        }]);
        owner.service_commands_now();

        let mut peak_after_eq_edit = 0.0_f32;
        for _ in 0..20 {
            buf.fill(0.0);
            owner
                .process_active_block(&mut DspAudioBlock::new(&mut buf, format).unwrap())
                .unwrap();
            for &s in &buf {
                assert!(s.is_finite());
                peak_after_eq_edit = peak_after_eq_edit.max(s.abs());
            }
        }
        assert!(
            peak_after_eq_edit > 0.005 && !owner.is_active_chain_quiescent(),
            "adding Post-EQ bands live must not drop the ringing reverb tail: peak={peak_after_eq_edit}"
        );
    }

    #[test]
    fn dynamic_decay_nodes_updates_via_control_preserve_active_reverb_tail() {
        use crate::audio::dsp::control::CueInsertControl;
        use crate::cue::{CueInsertEffect, CueInsertSlot, ReverbDecayNode};

        let format = DspFormat::new(48_000, 2).unwrap();
        let spec = DspProcessSpec::new(format, 64).unwrap();
        let rev = ReverbSettings {
            decay_secs: 1.5,
            pre_delay_ms: 0.0,
            dry_db: -60.0,
            wet_db: 0.0,
            mix: 1.0,
            ..ReverbSettings::default()
        };
        assert!(rev.decay_nodes.is_empty());
        let (mut ctrl, mut owner) = CueInsertControl::new(
            spec,
            vec![CueInsertSlot {
                id: 1,
                bypass: false,
                effect: CueInsertEffect::Reverb(rev.clone()),
            }],
        );

        let mut buf = vec![0.0_f32; 64 * 2];
        buf[0] = 1.0;
        buf[1] = 1.0;
        owner
            .process_active_block(&mut DspAudioBlock::new(&mut buf, format).unwrap())
            .unwrap();
        for _ in 0..30 {
            buf.fill(0.0);
            owner
                .process_active_block(&mut DspAudioBlock::new(&mut buf, format).unwrap())
                .unwrap();
        }
        assert!(!owner.is_active_chain_quiescent());

        // Add Decay Rate EQ nodes live while Reverb is ringing; tail must keep ringing cleanly.
        let mut updated = rev;
        updated.decay_nodes = vec![
            ReverbDecayNode::new(1, 200.0, 0.5),
            ReverbDecayNode::new(2, 2_000.0, 2.5),
        ];
        updated.normalize();
        ctrl.apply_inserts(vec![CueInsertSlot {
            id: 1,
            bypass: false,
            effect: CueInsertEffect::Reverb(updated),
        }]);
        owner.service_commands_now();

        let mut peak_after_decay_edit = 0.0_f32;
        for _ in 0..20 {
            buf.fill(0.0);
            owner
                .process_active_block(&mut DspAudioBlock::new(&mut buf, format).unwrap())
                .unwrap();
            for &s in &buf {
                assert!(s.is_finite());
                peak_after_decay_edit = peak_after_decay_edit.max(s.abs());
            }
        }
        assert!(
            peak_after_decay_edit > 0.005 && !owner.is_active_chain_quiescent(),
            "adding Decay Rate EQ nodes live must not drop the ringing reverb tail: peak={peak_after_decay_edit}"
        );
    }

    #[test]
    fn decay_rate_eq_supports_filter_modes_and_outermost_constraints() {
        let mut rev = ReverbSettings {
            brightness: 0.0,
            decay_nodes: vec![
                ReverbDecayNode::with_filter(1, EqFilterType::Hpf, 200.0, 1.0, 1.5),
                ReverbDecayNode::with_filter(2, EqFilterType::Hpf, 1_000.0, 2.0, 1.0),
                ReverbDecayNode::with_filter(3, EqFilterType::Lpf, 6_000.0, 1.0, 1.5),
            ],
            ..ReverbSettings::default()
        };
        rev.normalize();
        // Interior HPF must demote to Bell; outermost HPF & LPF remain valid.
        assert_eq!(rev.decay_nodes[0].filter_type, EqFilterType::Hpf);
        assert_eq!(rev.decay_nodes[1].filter_type, EqFilterType::Bell);
        assert_eq!(rev.decay_nodes[2].filter_type, EqFilterType::Lpf);

        rev.decay_nodes[1].rate = 2.0;

        // HPF cuts decay below 200 Hz, LPF cuts decay above 6 kHz, Bell boosts near 1 kHz.
        let low = rev.decay_multiplier_at(40.0);
        let mid = rev.decay_multiplier_at(1_000.0);
        let high = rev.decay_multiplier_at(16_000.0);
        assert!(low < 0.6, "HPF should damp low decay: low={low}");
        assert!(mid > 1.7, "Bell should boost mid decay: mid={mid}");
        assert!(high < 0.6, "LPF should damp high decay: high={high}");

        // Shelf shaping: LowShelf boosts lows cleanly without skewing highs.
        let shelf_nodes = [ReverbDecayNode::with_filter(
            1,
            EqFilterType::LowShelf,
            300.0,
            2.5,
            1.0,
        )];
        let ls_low = ReverbSettings::evaluate_decay_multiplier(&shelf_nodes, 0.0, 50.0);
        let ls_high = ReverbSettings::evaluate_decay_multiplier(&shelf_nodes, 0.0, 8_000.0);
        assert!(ls_low > 2.2 && (ls_high - 1.0).abs() < 0.05);
    }
}
