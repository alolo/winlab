//! Real-time safe, N-channel Parametric EQ processor with Polarity invert
//! and smooth click-free global bypass.

use super::{DspAudioBlock, DspParameterError, DspPrepareError, DspProcessSpec, DspProcessor};
use crate::cue::{biquad_coefficients_f64, EqBand, EqFilterType, ParametricEqSettings};

pub const EQ_PARAM_POLARITY: u32 = 1;
pub const EQ_PARAM_GLOBAL_BYPASS: u32 = 2;

const BAND_PARAM_BASE: u32 = 16;
const BAND_PARAM_STRIDE: u32 = 8;

pub const EQ_BAND_FIELD_ENABLED: u32 = 0;
pub const EQ_BAND_FIELD_FREQ_HZ: u32 = 1;
pub const EQ_BAND_FIELD_GAIN_DB: u32 = 2;
pub const EQ_BAND_FIELD_Q: u32 = 3;

#[inline]
pub fn eq_band_param_id(band_index: usize, field: u32) -> Option<u32> {
    if field >= BAND_PARAM_STRIDE {
        return None;
    }
    let idx = u32::try_from(band_index).ok()?;
    BAND_PARAM_BASE
        .checked_add(idx.checked_mul(BAND_PARAM_STRIDE)?)?
        .checked_add(field)
}

#[derive(Clone, Copy, Default)]
struct BiquadState {
    z1: f64,
    z2: f64,
}

impl BiquadState {
    #[inline]
    fn flush_denormal(&mut self) {
        if !self.z1.is_finite() || self.z1.abs() < 1e-18 {
            self.z1 = 0.0;
        }
        if !self.z2.is_finite() || self.z2.abs() < 1e-18 {
            self.z2 = 0.0;
        }
    }

    #[inline]
    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

struct EqBandRuntime {
    filter_type: EqFilterType,
    enabled: bool,
    current_freq_hz: f64,
    target_freq_hz: f64,
    current_gain_db: f64,
    target_gain_db: f64,
    current_q: f64,
    target_q: f64,
    coeffs: [f64; 5],
    states: Box<[BiquadState]>,
    smoothing_countdown: usize,
}

impl EqBandRuntime {
    fn from_band(band: &EqBand, sample_rate_hz: f64, channels: usize) -> Self {
        let freq_hz = f64::from(band.freq_hz).clamp(10.0, 0.49 * sample_rate_hz.max(1.0));
        let gain_db = if band.filter_type.uses_gain() {
            f64::from(band.gain_db).clamp(-24.0, 24.0)
        } else {
            0.0
        };
        let q = f64::from(band.q).clamp(0.05, 40.0);
        let coeffs = biquad_coefficients_f64(band.filter_type, sample_rate_hz, freq_hz, gain_db, q);
        Self {
            filter_type: band.filter_type,
            enabled: band.enabled,
            current_freq_hz: freq_hz,
            target_freq_hz: freq_hz,
            current_gain_db: gain_db,
            target_gain_db: gain_db,
            current_q: q,
            target_q: q,
            coeffs,
            states: vec![BiquadState::default(); channels].into_boxed_slice(),
            smoothing_countdown: 0,
        }
    }

    #[inline]
    fn is_smoothing(&self) -> bool {
        (self.current_freq_hz - self.target_freq_hz).abs() > 1e-3
            || (self.current_gain_db - self.target_gain_db).abs() > 1e-4
            || (self.current_q - self.target_q).abs() > 1e-4
    }

    #[inline]
    fn step_smoothing(&mut self, sample_rate_hz: f64, param_coeff: f64, frames: usize) {
        if !self.is_smoothing() {
            return;
        }
        let step_alpha = 1.0 - (1.0 - param_coeff).powi(frames.min(4096) as i32);
        let log_cur_f = self.current_freq_hz.ln();
        let log_tgt_f = self.target_freq_hz.ln();
        self.current_freq_hz = (log_cur_f + (log_tgt_f - log_cur_f) * step_alpha).exp();
        self.current_gain_db += (self.target_gain_db - self.current_gain_db) * step_alpha;
        let log_cur_q = self.current_q.ln();
        let log_tgt_q = self.target_q.ln();
        self.current_q = (log_cur_q + (log_tgt_q - log_cur_q) * step_alpha).exp();

        if !self.is_smoothing() {
            self.current_freq_hz = self.target_freq_hz;
            self.current_gain_db = self.target_gain_db;
            self.current_q = self.target_q;
            self.smoothing_countdown = 0;
        } else if self.smoothing_countdown >= frames {
            self.smoothing_countdown -= frames;
            return;
        } else {
            self.smoothing_countdown = 16;
        }

        self.coeffs = biquad_coefficients_f64(
            self.filter_type,
            sample_rate_hz,
            self.current_freq_hz,
            self.current_gain_db,
            self.current_q,
        );
    }

    #[inline]
    fn snap_coeffs(&mut self, sample_rate_hz: f64) {
        self.coeffs = biquad_coefficients_f64(
            self.filter_type,
            sample_rate_hz,
            self.current_freq_hz,
            self.current_gain_db,
            self.current_q,
        );
    }

    fn reset_states(&mut self) {
        for state in &mut self.states {
            state.reset();
        }
    }
}

/// Multi-band, arbitrary-count N-channel Parametric EQ with Polarity invert.
pub struct ParametricEqProcessor {
    settings: ParametricEqSettings,
    sample_rate_hz: f64,
    channels: usize,
    bands: Box<[EqBandRuntime]>,
    invert_polarity: bool,
    global_bypass: bool,
    /// Smooth 0.0 (bypassed) <-> 1.0 (active) mix preventing clicks on bypass toggle.
    wet_mix: f64,
    target_wet_mix: f64,
    bypass_step_per_frame: f64,
    param_smooth_coeff: f64,
    /// Reused per-frame dry buffer for smooth bypass crossfading, allocated only in `prepare`.
    dry_frame_scratch: Box<[f64]>,
}

impl ParametricEqProcessor {
    pub fn new(mut settings: ParametricEqSettings, initial_global_bypass: bool) -> Self {
        settings.normalize();
        let target_wet_mix = if initial_global_bypass { 0.0 } else { 1.0 };
        Self {
            invert_polarity: settings.invert_polarity,
            settings,
            sample_rate_hz: 48_000.0,
            channels: 0,
            bands: Box::new([]),
            global_bypass: initial_global_bypass,
            wet_mix: target_wet_mix,
            target_wet_mix,
            bypass_step_per_frame: 1.0 / 240.0,
            param_smooth_coeff: 0.01,
            dry_frame_scratch: Box::new([]),
        }
    }
}

impl DspProcessor for ParametricEqProcessor {
    fn prepare(&mut self, spec: DspProcessSpec) -> Result<(), DspPrepareError> {
        let channels = spec.format().channels() as usize;
        let sample_rate_hz = f64::from(spec.format().sample_rate_hz());
        if channels == 0 || sample_rate_hz <= 0.0 {
            return Err(DspPrepareError::UnsupportedFormat);
        }

        self.sample_rate_hz = sample_rate_hz;
        self.channels = channels;
        let fade_frames = (sample_rate_hz * 0.005).max(1.0); // 5 ms smooth bypass ramp
        self.bypass_step_per_frame = 1.0 / fade_frames;
        let tau_frames = (sample_rate_hz * 0.003).max(1.0);
        self.param_smooth_coeff = 1.0 - (-1.0 / tau_frames).exp();

        let mut bands = Vec::with_capacity(self.settings.bands.len());
        for band in &self.settings.bands {
            bands.push(EqBandRuntime::from_band(band, sample_rate_hz, channels));
        }
        self.bands = bands.into_boxed_slice();
        self.dry_frame_scratch = vec![0.0_f64; channels].into_boxed_slice();
        Ok(())
    }

    fn set_parameter(&mut self, id: u32, value: f32) -> Result<(), DspParameterError> {
        if !value.is_finite() {
            return Err(DspParameterError::NonFinite);
        }
        match id {
            EQ_PARAM_POLARITY => {
                self.invert_polarity = value >= 0.5;
                self.settings.invert_polarity = self.invert_polarity;
                Ok(())
            }
            EQ_PARAM_GLOBAL_BYPASS => {
                self.global_bypass = value >= 0.5;
                self.target_wet_mix = if self.global_bypass { 0.0 } else { 1.0 };
                Ok(())
            }
            other if other >= BAND_PARAM_BASE => {
                let rel = other - BAND_PARAM_BASE;
                let band_index = (rel / BAND_PARAM_STRIDE) as usize;
                let field = rel % BAND_PARAM_STRIDE;
                let band = self
                    .bands
                    .get_mut(band_index)
                    .ok_or(DspParameterError::UnknownNode)?;
                match field {
                    EQ_BAND_FIELD_ENABLED => {
                        let enabled = value >= 0.5;
                        if band.enabled != enabled {
                            band.enabled = enabled;
                            if !enabled {
                                band.reset_states();
                            } else {
                                band.snap_coeffs(self.sample_rate_hz);
                            }
                        }
                        Ok(())
                    }
                    EQ_BAND_FIELD_FREQ_HZ => {
                        band.target_freq_hz =
                            f64::from(value).clamp(10.0, 0.49 * self.sample_rate_hz.max(1.0));
                        Ok(())
                    }
                    EQ_BAND_FIELD_GAIN_DB => {
                        if band.filter_type.uses_gain() {
                            band.target_gain_db = f64::from(value).clamp(-24.0, 24.0);
                        }
                        Ok(())
                    }
                    EQ_BAND_FIELD_Q => {
                        band.target_q = f64::from(value).clamp(0.05, 40.0);
                        Ok(())
                    }
                    _ => Err(DspParameterError::Unsupported),
                }
            }
            _ => Err(DspParameterError::Unsupported),
        }
    }

    #[inline]
    fn process(&mut self, block: &mut DspAudioBlock<'_>) {
        let channels = block.channels();
        let frames = block.frames();
        if frames == 0 || channels == 0 || channels != self.channels {
            return;
        }

        // Fast zero-work bypass once the de-click ramp settles at 0.0.
        if self.wet_mix <= 0.0 && self.target_wet_mix <= 0.0 {
            for band in &mut self.bands {
                band.reset_states();
            }
            return;
        }

        for band in &mut self.bands {
            if band.enabled {
                band.step_smoothing(self.sample_rate_hz, self.param_smooth_coeff, frames);
            }
        }

        let samples = block.samples_mut();
        let full_wet = self.wet_mix >= 1.0 && self.target_wet_mix >= 1.0;

        for frame_idx in 0..frames {
            let base = frame_idx * channels;
            let frame_slice = &mut samples[base..base + channels];

            if !full_wet {
                for (dry, src) in self.dry_frame_scratch.iter_mut().zip(frame_slice.iter()) {
                    *dry = f64::from(*src);
                }
            }

            for band in &mut self.bands {
                if !band.enabled {
                    continue;
                }
                let [b0, b1, b2, a1, a2] = band.coeffs;
                for (ch, sample) in frame_slice.iter_mut().enumerate() {
                    let x = f64::from(*sample);
                    let state = &mut band.states[ch];
                    let y = b0 * x + state.z1;
                    state.z1 = b1 * x - a1 * y + state.z2;
                    state.z2 = b2 * x - a2 * y;
                    *sample = y as f32;
                }
            }

            if self.invert_polarity {
                for sample in frame_slice.iter_mut() {
                    *sample = -*sample;
                }
            }

            if !full_wet {
                if (self.wet_mix - self.target_wet_mix).abs() <= self.bypass_step_per_frame {
                    self.wet_mix = self.target_wet_mix;
                } else if self.wet_mix < self.target_wet_mix {
                    self.wet_mix = (self.wet_mix + self.bypass_step_per_frame).min(1.0);
                } else {
                    self.wet_mix = (self.wet_mix - self.bypass_step_per_frame).max(0.0);
                }
                let wet = self.wet_mix;
                let dry_mix = 1.0 - wet;
                for (sample, &dry) in frame_slice.iter_mut().zip(self.dry_frame_scratch.iter()) {
                    let mixed = dry * dry_mix + f64::from(*sample) * wet;
                    *sample = if mixed.is_finite() { mixed as f32 } else { 0.0 };
                }
            }
        }

        for band in &mut self.bands {
            for state in &mut band.states {
                state.flush_denormal();
            }
        }
    }

    fn reset_state(&mut self) {
        for band in &mut self.bands {
            band.reset_states();
        }
    }

    fn is_quiescent(&self) -> bool {
        self.bands.iter().all(|band| {
            !band.enabled
                || band
                    .states
                    .iter()
                    .all(|s| s.z1.abs() < 1e-6 && s.z2.abs() < 1e-6)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::dsp::{DspAudioBlock, DspFormat};

    fn make_spec(sr: u32, ch: u16, max_frames: usize) -> DspProcessSpec {
        DspProcessSpec::new(DspFormat::new(sr, ch).unwrap(), max_frames).unwrap()
    }

    fn sine_gain_db(
        proc_eq: &mut ParametricEqProcessor,
        spec: DspProcessSpec,
        freq_hz: f64,
    ) -> f64 {
        let sr = f64::from(spec.format().sample_rate_hz());
        let channels = spec.format().channels() as usize;
        let total_frames = 16_384;
        let mut buf = vec![0.0_f32; total_frames * channels];
        for frame in 0..total_frames {
            let v = (2.0 * std::f64::consts::PI * freq_hz * frame as f64 / sr).sin() as f32;
            buf[frame * channels] = v;
        }
        for chunk in buf.chunks_mut(spec.max_block_frames() * channels) {
            let mut block = DspAudioBlock::new(chunk, spec.format()).unwrap();
            proc_eq.process(&mut block);
        }
        let measure_start = total_frames / 2;
        let mut out_sq = 0.0_f64;
        let mut in_sq = 0.0_f64;
        for frame in measure_start..total_frames {
            let inp = (2.0 * std::f64::consts::PI * freq_hz * frame as f64 / sr).sin();
            let out = f64::from(buf[frame * channels]);
            in_sq += inp * inp;
            out_sq += out * out;
        }
        10.0 * (out_sq / in_sq).max(1e-24).log10()
    }

    #[test]
    fn parametric_eq_matches_rbj_bell_hpf_lpf_and_shelf_responses() {
        let spec = make_spec(48_000, 2, 512);
        let bell = EqBand::new(1, EqFilterType::Bell, 1_000.0, 6.0, 2.0);
        let mut eq = ParametricEqProcessor::new(
            ParametricEqSettings {
                bands: vec![bell],
                invert_polarity: false,
            },
            false,
        );
        eq.prepare(spec).unwrap();
        let gain_1k = sine_gain_db(&mut eq, spec, 1_000.0);
        let gain_50 = sine_gain_db(&mut eq, spec, 50.0);
        assert!((gain_1k - 6.0).abs() < 0.15, "bell gain_1k={gain_1k}");
        assert!(gain_50.abs() < 0.1, "bell gain_50={gain_50}");

        let hpf = EqBand::new(
            1,
            EqFilterType::Hpf,
            100.0,
            0.0,
            std::f32::consts::FRAC_1_SQRT_2,
        );
        let mut eq_hpf = ParametricEqProcessor::new(
            ParametricEqSettings {
                bands: vec![hpf],
                invert_polarity: false,
            },
            false,
        );
        eq_hpf.prepare(spec).unwrap();
        let gain_100 = sine_gain_db(&mut eq_hpf, spec, 100.0);
        let gain_50_hpf = sine_gain_db(&mut eq_hpf, spec, 50.0);
        assert!((gain_100 + 3.01).abs() < 0.15, "hpf gain_100={gain_100}");
        assert!(
            (gain_50_hpf + 12.2).abs() < 0.5,
            "hpf gain_50={gain_50_hpf}"
        );

        let lpf = EqBand::new(
            1,
            EqFilterType::Lpf,
            4_000.0,
            0.0,
            std::f32::consts::FRAC_1_SQRT_2,
        );
        let mut eq_lpf = ParametricEqProcessor::new(
            ParametricEqSettings {
                bands: vec![lpf],
                invert_polarity: false,
            },
            false,
        );
        eq_lpf.prepare(spec).unwrap();
        let gain_4k = sine_gain_db(&mut eq_lpf, spec, 4_000.0);
        let gain_8k = sine_gain_db(&mut eq_lpf, spec, 8_000.0);
        let expected_8k = f64::from(
            ParametricEqSettings {
                bands: vec![EqBand::new(
                    1,
                    EqFilterType::Lpf,
                    4_000.0,
                    0.0,
                    std::f32::consts::FRAC_1_SQRT_2,
                )],
                invert_polarity: false,
            }
            .magnitude_db_at(48_000.0, 8_000.0),
        );
        assert!((gain_4k + 3.01).abs() < 0.15, "lpf gain_4k={gain_4k}");
        assert!(
            (gain_8k - expected_8k).abs() < 0.15,
            "lpf gain_8k={gain_8k}, expected={expected_8k}"
        );
    }

    #[test]
    fn polarity_inverts_output_and_global_bypass_bypasses_eq_and_polarity() {
        let spec = make_spec(48_000, 2, 256);
        let settings = ParametricEqSettings {
            bands: vec![EqBand::new(1, EqFilterType::Bell, 1_000.0, 6.0, 1.0)],
            invert_polarity: false,
        };
        let mut normal = ParametricEqProcessor::new(settings.clone(), false);
        let mut inverted = ParametricEqProcessor::new(
            ParametricEqSettings {
                invert_polarity: true,
                ..settings.clone()
            },
            false,
        );
        let mut bypassed = ParametricEqProcessor::new(
            ParametricEqSettings {
                invert_polarity: true,
                ..settings
            },
            true,
        );
        normal.prepare(spec).unwrap();
        inverted.prepare(spec).unwrap();
        bypassed.prepare(spec).unwrap();

        let input = [0.25_f32, -0.5, 0.75, 0.125, -0.4, 0.6];
        let mut a = input;
        let mut b = input;
        let mut c = input;
        normal.process(&mut DspAudioBlock::new(&mut a, spec.format()).unwrap());
        inverted.process(&mut DspAudioBlock::new(&mut b, spec.format()).unwrap());
        bypassed.process(&mut DspAudioBlock::new(&mut c, spec.format()).unwrap());

        for i in 0..input.len() {
            assert!((a[i] + b[i]).abs() < 1e-6);
            assert_eq!(c[i], input[i]);
        }
    }

    #[test]
    fn arbitrary_band_count_and_native_multichannel_keep_zero_crosstalk() {
        let spec = make_spec(48_000, 6, 128);
        let mut bands = Vec::new();
        for i in 0..24 {
            let freq = 40.0 * 1.25_f32.powi(i);
            bands.push(EqBand::new(
                (i + 1) as u64,
                EqFilterType::Bell,
                freq,
                0.5,
                2.0,
            ));
        }
        let mut eq = ParametricEqProcessor::new(
            ParametricEqSettings {
                bands,
                invert_polarity: false,
            },
            false,
        );
        eq.prepare(spec).unwrap();

        let mut buf = vec![0.0_f32; 64 * 6];
        buf[2] = 1.0; // impulse only on channel 2 of 6
        eq.process(&mut DspAudioBlock::new(&mut buf, spec.format()).unwrap());
        for frame in 0..64 {
            for ch in 0..6 {
                let sample = buf[frame * 6 + ch];
                assert!(sample.is_finite());
                if ch != 2 {
                    assert_eq!(sample, 0.0, "crosstalk on ch {ch}");
                }
            }
        }
    }

    #[test]
    fn high_q_low_freq_silence_flushes_denormals_without_nan() {
        let spec = make_spec(192_000, 2, 512);
        let mut eq = ParametricEqProcessor::new(
            ParametricEqSettings {
                bands: vec![EqBand::new(1, EqFilterType::Bell, 20.0, 18.0, 18.0)],
                invert_polarity: false,
            },
            false,
        );
        eq.prepare(spec).unwrap();
        let mut buf = vec![0.0_f32; 512 * 2];
        buf[0] = 1e-12;
        for _ in 0..100 {
            buf.fill(0.0);
            eq.process(&mut DspAudioBlock::new(&mut buf, spec.format()).unwrap());
        }
        for band in &eq.bands {
            for st in &band.states {
                assert!(st.z1 == 0.0 || st.z1.abs() >= 1e-18);
                assert!(st.z2 == 0.0 || st.z2.abs() >= 1e-18);
            }
        }
    }
}
