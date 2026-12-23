use crate::audio::dsp::dynamics::{DynamicsMeterSnapshot, DynamicsTelemetryTarget};
use crate::audio::dsp::rta::{
    rta_bin_band_hz, RtaSpectrumFrame, RTA_BIN_COUNT, RTA_MAX_DB, RTA_MIN_DB,
};
use crate::audio::dsp::suppressor::SUPPRESSOR_SPECTRUM_BINS;
use crate::cue::{
    CompStyle, CompressorSettings, Cue, CueInsertEffect, CueInsertSlot, CueState, CueType,
    DynamicsDetectorMode, DynamicsLinkMode, EqBand, EqFilterType, FxReturnBus, LimOversampling,
    LimStyle, LimiterSettings, ParametricEqSettings, ResonanceSuppressorSettings, ReverbSettings,
    SuppressorBand, SuppressorLinkMode, SuppressorMode, SuppressorQuality,
};
use crate::ui::theme::Theme;
use egui::{Color32, Pos2, Rect, Sense, Stroke, Vec2};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use uuid::Uuid;

const DYNAMICS_HISTORY_LEN: usize = 160;

const RTA_PEAK_HOLD_DURATION: Duration = Duration::from_millis(700);
const RTA_MAIN_DECAY_DB_PER_SEC: f32 = 26.0;
const RTA_PEAK_DECAY_DB_PER_SEC: f32 = 7.5;
const RTA_STALE_TIMEOUT: Duration = Duration::from_millis(140);

#[derive(Debug, Clone)]
pub struct RtaVisualState {
    pub enabled: bool,
    cue_id: Option<Uuid>,
    latest_bins_db: Vec<f32>,
    display_bins_db: Vec<f32>,
    peak_bins_db: Vec<f32>,
    peak_hold_until: Vec<Option<Instant>>,
    last_incoming_at: Option<Instant>,
    last_tick_at: Option<Instant>,
}

impl Default for RtaVisualState {
    fn default() -> Self {
        Self {
            enabled: true,
            cue_id: None,
            latest_bins_db: vec![RTA_MIN_DB; RTA_BIN_COUNT],
            display_bins_db: vec![RTA_MIN_DB; RTA_BIN_COUNT],
            peak_bins_db: vec![RTA_MIN_DB; RTA_BIN_COUNT],
            peak_hold_until: vec![None; RTA_BIN_COUNT],
            last_incoming_at: None,
            last_tick_at: None,
        }
    }
}

impl RtaVisualState {
    pub fn reset_for_cue(&mut self, cue_id: Option<Uuid>) {
        self.cue_id = cue_id;
        self.latest_bins_db.fill(RTA_MIN_DB);
        self.display_bins_db.fill(RTA_MIN_DB);
        self.peak_bins_db.fill(RTA_MIN_DB);
        self.peak_hold_until.fill(None);
        self.last_incoming_at = None;
        self.last_tick_at = None;
    }

    pub fn clear_peaks(&mut self) {
        self.peak_bins_db.fill(RTA_MIN_DB);
        self.peak_hold_until.fill(None);
    }

    pub fn push_frame(&mut self, frame: &RtaSpectrumFrame, now: Instant) {
        if !self.enabled || frame.bins_db.len() != RTA_BIN_COUNT {
            return;
        }
        if self.cue_id != Some(frame.cue_id) {
            self.reset_for_cue(Some(frame.cue_id));
        }
        for (i, &raw_db) in frame.bins_db.iter().enumerate() {
            let db = if raw_db.is_finite() {
                raw_db.clamp(RTA_MIN_DB, RTA_MAX_DB)
            } else {
                RTA_MIN_DB
            };
            self.latest_bins_db[i] = db;
            if db >= self.peak_bins_db[i] {
                self.peak_bins_db[i] = db;
                self.peak_hold_until[i] = Some(now + RTA_PEAK_HOLD_DURATION);
            }
        }
        self.last_incoming_at = Some(now);
    }

    pub fn tick(&mut self, cue_id: Uuid, is_playing: bool, now: Instant) {
        if self.cue_id != Some(cue_id) {
            self.reset_for_cue(Some(cue_id));
        }
        let dt = self
            .last_tick_at
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 60.0)
            .clamp(0.0, 0.2);
        self.last_tick_at = Some(now);

        let stream_live = self.enabled
            && is_playing
            && self
                .last_incoming_at
                .is_some_and(|t| now.saturating_duration_since(t) <= RTA_STALE_TIMEOUT);

        let attack_alpha = 1.0 - (-dt * 42.0).exp();
        for i in 0..RTA_BIN_COUNT {
            let target = if stream_live {
                self.latest_bins_db[i]
            } else {
                RTA_MIN_DB
            };
            let current = self.display_bins_db[i];
            if target >= current {
                self.display_bins_db[i] = current + (target - current) * attack_alpha;
            } else {
                self.display_bins_db[i] = (current - RTA_MAIN_DECAY_DB_PER_SEC * dt).max(target);
            }

            if self.peak_hold_until[i].is_none_or(|until| now >= until) {
                self.peak_bins_db[i] =
                    (self.peak_bins_db[i] - RTA_PEAK_DECAY_DB_PER_SEC * dt).max(RTA_MIN_DB);
                if self.peak_bins_db[i] <= RTA_MIN_DB + 0.05 {
                    self.peak_hold_until[i] = None;
                }
            }
            if stream_live && self.display_bins_db[i] > self.peak_bins_db[i] {
                self.peak_bins_db[i] = self.display_bins_db[i];
                self.peak_hold_until[i] = Some(now + RTA_PEAK_HOLD_DURATION);
            }
        }
    }

    pub fn has_visible_activity(&self) -> bool {
        self.display_bins_db.iter().any(|&db| db > RTA_MIN_DB + 0.3)
            || self.peak_bins_db.iter().any(|&db| db > RTA_MIN_DB + 0.3)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EqWindowTarget {
    Cue { cue_id: Uuid, slot_id: u64 },
    FxReturn { bus_id: Uuid, slot_id: u64 },
}

impl EqWindowTarget {
    pub fn cue_id(self) -> Option<Uuid> {
        match self {
            Self::Cue { cue_id, .. } => Some(cue_id),
            Self::FxReturn { bus_id, .. } => Some(bus_id),
        }
    }

    fn slot_id(self) -> u64 {
        match self {
            Self::Cue { slot_id, .. } | Self::FxReturn { slot_id, .. } => slot_id,
        }
    }

    fn with_slot(self, slot_id: u64) -> Self {
        match self {
            Self::Cue { cue_id, .. } => Self::Cue { cue_id, slot_id },
            Self::FxReturn { bus_id, .. } => Self::FxReturn { bus_id, slot_id },
        }
    }
}

#[derive(Debug, Clone)]
pub struct DynamicsVisualState {
    pub active_target: Option<DynamicsTelemetryTarget>,
    pub gr_db: f32,
    pub input_peak_db: f32,
    pub output_peak_db: f32,
    pub out_tp_db: f32,
    pub out_lufs_db: f32,
    pub history: VecDeque<(f32, f32, f32)>,
    pub suppressor_input_bins: Vec<f32>,
    pub suppressor_reduction_db: Vec<f32>,
    last_incoming_at: Option<Instant>,
    last_tick_at: Option<Instant>,
}

impl Default for DynamicsVisualState {
    fn default() -> Self {
        Self {
            active_target: None,
            gr_db: 0.0,
            input_peak_db: -60.0,
            output_peak_db: -60.0,
            out_tp_db: -60.0,
            out_lufs_db: -70.0,
            history: VecDeque::with_capacity(DYNAMICS_HISTORY_LEN),
            suppressor_input_bins: vec![-90.0; SUPPRESSOR_SPECTRUM_BINS],
            suppressor_reduction_db: vec![0.0; SUPPRESSOR_SPECTRUM_BINS],
            last_incoming_at: None,
            last_tick_at: None,
        }
    }
}

impl DynamicsVisualState {
    pub fn reset(&mut self) {
        self.active_target = None;
        self.gr_db = 0.0;
        self.input_peak_db = -60.0;
        self.output_peak_db = -60.0;
        self.out_tp_db = -60.0;
        self.out_lufs_db = -70.0;
        self.history.clear();
        self.suppressor_input_bins.fill(-90.0);
        self.suppressor_reduction_db.fill(0.0);
        self.last_incoming_at = None;
        self.last_tick_at = None;
    }

    pub fn push_snapshot(&mut self, snap: &DynamicsMeterSnapshot, now: Instant) {
        if self.active_target != Some(snap.target) {
            self.reset();
            self.active_target = Some(snap.target);
        }
        let gr = if snap.gr_db.is_finite() {
            snap.gr_db.clamp(-60.0, 0.0)
        } else {
            0.0
        };
        let in_db = if snap.input_peak_db.is_finite() {
            snap.input_peak_db.clamp(-60.0, 12.0)
        } else {
            -60.0
        };
        let out_db = if snap.output_peak_db.is_finite() {
            snap.output_peak_db.clamp(-60.0, 12.0)
        } else {
            -60.0
        };
        let tp_db = if snap.out_tp_db.is_finite() {
            snap.out_tp_db.clamp(-60.0, 12.0)
        } else {
            out_db
        };
        let lufs_db = if snap.out_lufs_db.is_finite() {
            snap.out_lufs_db.clamp(-70.0, 0.0)
        } else {
            -70.0
        };
        self.gr_db = self.gr_db.min(gr);
        self.input_peak_db = self.input_peak_db.max(in_db);
        self.output_peak_db = self.output_peak_db.max(out_db);
        self.out_tp_db = self.out_tp_db.max(tp_db);
        self.out_lufs_db = lufs_db;
        if let Some(spec) = &snap.suppressor_spectrum {
            if self.suppressor_input_bins.len() != SUPPRESSOR_SPECTRUM_BINS {
                self.suppressor_input_bins
                    .resize(SUPPRESSOR_SPECTRUM_BINS, -90.0);
            }
            if self.suppressor_reduction_db.len() != SUPPRESSOR_SPECTRUM_BINS {
                self.suppressor_reduction_db
                    .resize(SUPPRESSOR_SPECTRUM_BINS, 0.0);
            }
            for (dst, &src) in self
                .suppressor_input_bins
                .iter_mut()
                .zip(&spec.input_bins_db)
            {
                let s = if src.is_finite() {
                    src.clamp(-90.0, 6.0)
                } else {
                    -90.0
                };
                *dst = (*dst).max(s);
            }
            for (dst, &src) in self
                .suppressor_reduction_db
                .iter_mut()
                .zip(&spec.reduction_db)
            {
                let s = if src.is_finite() {
                    src.clamp(0.0, 36.0)
                } else {
                    0.0
                };
                *dst = (*dst).max(s);
            }
        }
        self.last_incoming_at = Some(now);
    }

    pub fn tick(&mut self, target: DynamicsTelemetryTarget, is_active: bool, now: Instant) {
        if self.active_target != Some(target) {
            self.reset();
            self.active_target = Some(target);
        }
        let dt = self
            .last_tick_at
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 60.0)
            .clamp(0.0, 0.2);
        self.last_tick_at = Some(now);

        if is_active || self.has_visible_activity() {
            if self.history.len() >= DYNAMICS_HISTORY_LEN {
                self.history.pop_front();
            }
            self.history
                .push_back((self.input_peak_db, self.output_peak_db, self.gr_db));
        }

        let decay = if is_active
            && self
                .last_incoming_at
                .is_some_and(|t| now.saturating_duration_since(t) <= Duration::from_millis(180))
        {
            24.0 * dt
        } else {
            42.0 * dt
        };
        self.gr_db = (self.gr_db + decay).min(0.0);
        self.input_peak_db = (self.input_peak_db - decay).max(-60.0);
        self.output_peak_db = (self.output_peak_db - decay).max(-60.0);
        self.out_tp_db = (self.out_tp_db - decay).max(-60.0);
        if !is_active {
            self.out_lufs_db = (self.out_lufs_db - 24.0 * dt).max(-70.0);
        }
        let spec_in_decay = if is_active { 32.0 * dt } else { 54.0 * dt };
        let spec_red_decay = if is_active { 28.0 * dt } else { 48.0 * dt };
        for v in &mut self.suppressor_input_bins {
            *v = (*v - spec_in_decay).max(-90.0);
        }
        for v in &mut self.suppressor_reduction_db {
            *v = (*v - spec_red_decay).max(0.0);
        }
    }

    pub fn has_visible_activity(&self) -> bool {
        self.gr_db < -0.05
            || self.input_peak_db > -59.5
            || self.output_peak_db > -59.5
            || self.out_tp_db > -59.5
            || self.suppressor_reduction_db.iter().any(|&v| v > 0.05)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DynamicsDragHandle {
    CompThreshold,
    CompRatio,
    CompMakeup,
    CompKnee,
    LimCeiling,
    LimDrive {
        start_drive_db: f32,
        start_x_db: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelayDragHandle {
    PrimaryTap,
    SecondaryTap,
    Hpf,
    Lpf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReverbCurveEditMode {
    #[default]
    DecayRate,
    PostEq,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReverbDragHandle {
    DecayNode(u64),
    PostEqBand(u64),
}

#[derive(Debug, Clone)]
pub struct CueInsertUiState {
    pub open_eq_window: Option<EqWindowTarget>,
    pub selected_band_id: Option<u64>,
    pub dragging_band_id: Option<u64>,
    pub rta: RtaVisualState,
    pub dynamics: DynamicsVisualState,
    pub dragging_dynamics_handle: Option<DynamicsDragHandle>,
    pub delay_tap_times: Vec<Instant>,
    pub dragging_delay_handle: Option<DelayDragHandle>,
    pub reverb_curve_mode: ReverbCurveEditMode,
    pub dragging_reverb_handle: Option<ReverbDragHandle>,
    pub selected_reverb_node: Option<ReverbDragHandle>,
    pub suppressor_live_fft: bool,
    pub selected_suppressor_band: Option<u64>,
    pub dragging_suppressor_band: Option<u64>,
}

impl Default for CueInsertUiState {
    fn default() -> Self {
        Self {
            open_eq_window: None,
            selected_band_id: None,
            dragging_band_id: None,
            rta: RtaVisualState::default(),
            dynamics: DynamicsVisualState::default(),
            dragging_dynamics_handle: None,
            delay_tap_times: Vec::new(),
            dragging_delay_handle: None,
            reverb_curve_mode: ReverbCurveEditMode::default(),
            dragging_reverb_handle: None,
            selected_reverb_node: None,
            suppressor_live_fft: true,
            selected_suppressor_band: None,
            dragging_suppressor_band: None,
        }
    }
}

impl CueInsertUiState {
    pub fn active_rta_cue_id(&self) -> Option<Uuid> {
        if self.rta.enabled {
            self.open_eq_window.and_then(EqWindowTarget::cue_id)
        } else {
            None
        }
    }

    pub fn active_dynamics_target(&self) -> Option<DynamicsTelemetryTarget> {
        self.dynamics.active_target
    }
}

pub fn show_cue_insert_panel(
    ui: &mut egui::Ui,
    cue: Option<&mut Cue>,
    state: &mut CueInsertUiState,
) -> bool {
    let Some(cue) = cue else {
        ui.centered_and_justified(|ui| {
            ui.label(
                egui::RichText::new("Select an Audio Cue to configure its Cue Insert chain")
                    .color(Theme::text_dim()),
            );
        });
        return false;
    };

    if !matches!(&cue.cue_type, CueType::Audio) {
        ui.centered_and_justified(|ui| {
            ui.label(
                egui::RichText::new("Insert is available only for Audio Cues")
                    .color(Theme::text_dim()),
            );
        });
        return false;
    }

    let mut changed = false;
    let cue_id = cue.id;
    let cue_label = if cue.number.trim().is_empty() {
        cue.name.clone()
    } else {
        format!("{} · {}", cue.number, cue.name)
    };

    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!("Insert · {cue_label}"))
                    .strong()
                    .color(Theme::text()),
            );
            ui.label(
                egui::RichText::new("Post-Insert -> Cue Volume / Fade -> I/O Routing")
                    .small()
                    .color(Theme::text_dim()),
            );
        });
        ui.add_space(8.0);

        changed = show_insert_slots_strip(
            ui,
            &mut cue.inserts,
            EqWindowTarget::Cue { cue_id, slot_id: 0 },
            state,
        );
    });

    changed
}

/// Renders the shared effect picker menu used by both `+ Add` and right-click `Replace`.
fn pick_effect_from_menu(
    ui: &mut egui::Ui,
    is_fx_return: bool,
) -> Option<(CueInsertEffect, Option<u64>)> {
    let mut picked: Option<(CueInsertEffect, Option<u64>)> = None;
    if ui.button("Parametric EQ").clicked() {
        picked = Some((
            CueInsertEffect::ParametricEq(ParametricEqSettings::default()),
            None,
        ));
    }
    if ui.button("Parametric EQ (HPF + 3 Bands)").clicked() {
        let mut eq = ParametricEqSettings {
            bands: vec![
                EqBand::new(1, EqFilterType::Hpf, 80.0, 0.0, 0.707),
                EqBand::new(2, EqFilterType::Bell, 350.0, 0.0, 1.0),
                EqBand::new(3, EqFilterType::Bell, 2_500.0, 0.0, 1.0),
            ],
            invert_polarity: false,
        };
        eq.normalize();
        picked = Some((CueInsertEffect::ParametricEq(eq), Some(2)));
    }
    ui.separator();
    if ui.button("Compressor").clicked() {
        picked = Some((
            CueInsertEffect::Compressor(CompressorSettings::default()),
            None,
        ));
    }
    if ui.button("Limiter").clicked() {
        picked = Some((CueInsertEffect::Limiter(LimiterSettings::default()), None));
    }
    ui.separator();
    if ui.button("Delay").clicked() {
        let delay = if is_fx_return {
            crate::cue::DelaySettings::default_for_fx_return()
        } else {
            crate::cue::DelaySettings::default()
        };
        picked = Some((CueInsertEffect::Delay(delay), None));
    }
    if ui.button("Reverb").clicked() {
        let reverb = if is_fx_return {
            ReverbSettings::default_for_fx_return()
        } else {
            ReverbSettings::default()
        };
        picked = Some((CueInsertEffect::Reverb(reverb), None));
    }
    if ui.button("Resonance Suppressor").clicked() {
        picked = Some((
            CueInsertEffect::ResonanceSuppressor(ResonanceSuppressorSettings::default()),
            None,
        ));
    }
    if picked.is_some() {
        ui.close_menu();
    }
    picked
}

fn reset_effect_interaction_state(state: &mut CueInsertUiState, selected_band_id: Option<u64>) {
    state.selected_band_id = selected_band_id;
    state.dragging_band_id = None;
    state.dragging_dynamics_handle = None;
    state.dragging_delay_handle = None;
    state.dragging_reverb_handle = None;
    state.selected_reverb_node = None;
    state.selected_suppressor_band = None;
    state.dragging_suppressor_band = None;
    state.dynamics.reset();
}

/// Shared horizontal Insert chain editor reused for both Audio Cue Inserts and FX Return Buses.
fn show_add_effect_menu_items(
    ui: &mut egui::Ui,
    inserts: &mut Vec<CueInsertSlot>,
    owner_template: EqWindowTarget,
    state: &mut CueInsertUiState,
) -> bool {
    let is_fx_return = matches!(owner_template, EqWindowTarget::FxReturn { .. });
    let Some((effect, selected_band)) = pick_effect_from_menu(ui, is_fx_return) else {
        return false;
    };
    let next_id = inserts
        .iter()
        .map(|s| s.id)
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    inserts.push(CueInsertSlot {
        id: next_id,
        bypass: false,
        effect,
    });
    state.open_eq_window = Some(owner_template.with_slot(next_id));
    reset_effect_interaction_state(state, selected_band);
    true
}

fn apply_slot_replace_context_menu(
    response: egui::Response,
    slot: &mut CueInsertSlot,
    target: EqWindowTarget,
    is_fx_return: bool,
    state: &mut CueInsertUiState,
) -> bool {
    let mut changed = false;
    response.context_menu(|ui| {
        ui.set_min_width(185.0);
        ui.label(
            egui::RichText::new("Replace effect with:")
                .small()
                .color(Theme::text_dim()),
        );
        ui.separator();
        if let Some((new_effect, selected_band)) = pick_effect_from_menu(ui, is_fx_return) {
            slot.effect = new_effect;
            slot.bypass = false;
            state.open_eq_window = Some(target);
            reset_effect_interaction_state(state, selected_band);
            changed = true;
        }
    });
    changed
}

fn fx_return_compact_slot_label(slot: &CueInsertSlot) -> String {
    match &slot.effect {
        CueInsertEffect::ParametricEq(eq) => {
            let active_bands = eq.bands.iter().filter(|b| b.enabled).count();
            let mut label = format!("EQ ({active_bands})");
            if eq.invert_polarity {
                label.push_str(" Ø");
            }
            label
        }
        CueInsertEffect::Compressor(comp) => format!("Comp {:.1}:1", comp.ratio),
        CueInsertEffect::Limiter(lim) => format!("Lim {:.1}", lim.ceiling_db),
        CueInsertEffect::Delay(delay) => match delay.time_mode {
            crate::cue::DelayTimeMode::Ms => format!("Dly {:.0}ms", delay.delay_ms),
            crate::cue::DelayTimeMode::BpmSync => format!("Dly {}", delay.division.label()),
        },
        CueInsertEffect::Reverb(rev) => {
            if rev.freeze {
                "Rev FRZ".to_string()
            } else {
                format!("Rev {:.1}s", rev.decay_secs)
            }
        }
        CueInsertEffect::ResonanceSuppressor(sup) => {
            format!("ResSup {:.1}", sup.depth)
        }
    }
}

/// Compact vertical FX rack used inside narrow `FX Returns` channel strips above the fader.
pub fn show_fx_return_insert_slots_compact(
    ui: &mut egui::Ui,
    inserts: &mut Vec<CueInsertSlot>,
    owner_template: EqWindowTarget,
    state: &mut CueInsertUiState,
) -> bool {
    let mut changed = false;
    let mut remove_slot_idx: Option<usize> = None;

    let add_menu = ui
        .scope(|ui| {
            ui.style_mut().spacing.button_padding = Vec2::new(8.0, 2.0);
            ui.menu_button(
                egui::RichText::new("+ FX")
                    .small()
                    .strong()
                    .color(Theme::text()),
                |ui| {
                    ui.set_min_width(180.0);
                    changed |= show_add_effect_menu_items(ui, inserts, owner_template, state);
                },
            )
        })
        .inner;
    add_menu
        .response
        .on_hover_text("Add effect to FX Return bus");

    if !inserts.is_empty() {
        let bus_id = match owner_template {
            EqWindowTarget::FxReturn { bus_id, .. } => bus_id,
            EqWindowTarget::Cue { cue_id, .. } => cue_id,
        };
        egui::ScrollArea::vertical()
            .id_salt(("fx_return_inserts_vscroll", bus_id))
            .max_height(64.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.style_mut().spacing.item_spacing.x = 3.0;
                ui.style_mut().spacing.button_padding = Vec2::new(4.0, 2.0);
                for (idx, slot) in inserts.iter_mut().enumerate() {
                    let target = owner_template.with_slot(slot.id);
                    let is_open = state.open_eq_window == Some(target);
                    ui.horizontal(|ui| {
                        let bypass_label = if slot.bypass { "OFF" } else { "ON" };
                        let bypass_color = if slot.bypass {
                            Theme::bg_dark()
                        } else {
                            Theme::accent()
                        };
                        let bypass_btn = egui::Button::new(
                            egui::RichText::new(bypass_label)
                                .small()
                                .strong()
                                .color(Theme::contrasting_text_color(bypass_color)),
                        )
                        .fill(bypass_color);
                        if ui.add(bypass_btn).on_hover_text("Bypass effect").clicked() {
                            slot.bypass = !slot.bypass;
                            changed = true;
                        }

                        let summary = fx_return_compact_slot_label(slot);
                        let effect_btn = egui::Button::new(
                            egui::RichText::new(summary).small().color(if slot.bypass {
                                Theme::text_dim()
                            } else {
                                Theme::text()
                            }),
                        )
                        .fill(if is_open {
                            Theme::bg_active()
                        } else {
                            Theme::button_bg()
                        });
                        let effect_resp = ui
                            .add(effect_btn)
                            .on_hover_text("Click to open settings · Right-click to replace");
                        if effect_resp.clicked() {
                            state.open_eq_window = Some(target);
                            state.selected_band_id = match &slot.effect {
                                CueInsertEffect::ParametricEq(eq) => eq.bands.first().map(|b| b.id),
                                CueInsertEffect::Compressor(_)
                                | CueInsertEffect::Limiter(_)
                                | CueInsertEffect::Delay(_)
                                | CueInsertEffect::Reverb(_)
                                | CueInsertEffect::ResonanceSuppressor(_) => None,
                            };
                        }
                        changed |=
                            apply_slot_replace_context_menu(effect_resp, slot, target, true, state);

                        if ui
                            .small_button("X")
                            .on_hover_text("Remove effect")
                            .clicked()
                        {
                            remove_slot_idx = Some(idx);
                        }
                    });
                }
            });
    }

    if let Some(remove_idx) = remove_slot_idx {
        let removed = inserts.remove(remove_idx);
        if state.open_eq_window == Some(owner_template.with_slot(removed.id)) {
            state.open_eq_window = None;
            state.selected_band_id = None;
        }
        changed = true;
    }

    changed
}

fn estimate_insert_slot_card_width(ui: &egui::Ui, label: &str) -> f32 {
    let small_font = egui::TextStyle::Small.resolve(ui.style());
    let body_font = egui::TextStyle::Button.resolve(ui.style());
    let (off_w, label_w, x_w) = ui.fonts(|fonts| {
        let off_w = fonts
            .layout_no_wrap("OFF".to_owned(), small_font.clone(), Color32::WHITE)
            .size()
            .x;
        let label_w = fonts
            .layout_no_wrap(label.to_owned(), body_font, Color32::WHITE)
            .size()
            .x;
        let x_w = fonts
            .layout_no_wrap("X".to_owned(), small_font, Color32::WHITE)
            .size()
            .x;
        (off_w, label_w, x_w)
    });
    let btn_pad_x = ui.spacing().button_padding.x;
    let item_gap = ui.spacing().item_spacing.x;
    18.0 + (12.0 + off_w) + (2.0 * btn_pad_x + label_w) + (2.0 * btn_pad_x + x_w) + 2.0 * item_gap
}

fn render_insert_add_button(
    ui: &mut egui::Ui,
    inserts: &mut Vec<CueInsertSlot>,
    owner_template: EqWindowTarget,
    state: &mut CueInsertUiState,
) -> (bool, f32) {
    let mut changed = false;
    let add_menu = ui
        .scope(|ui| {
            ui.style_mut().spacing.button_padding = Vec2::new(12.0, 4.0);
            ui.menu_button(
                egui::RichText::new("+")
                    .size(20.0_f32)
                    .strong()
                    .color(Theme::text()),
                |ui| {
                    ui.set_min_width(180.0);
                    changed |= show_add_effect_menu_items(ui, inserts, owner_template, state);
                },
            )
        })
        .inner;
    let width = add_menu.response.rect.width();
    add_menu
        .response
        .on_hover_text("Add effect to Insert chain");
    (changed, width)
}

pub fn show_insert_slots_strip(
    ui: &mut egui::Ui,
    inserts: &mut Vec<CueInsertSlot>,
    owner_template: EqWindowTarget,
    state: &mut CueInsertUiState,
) -> bool {
    let mut changed = false;
    let mut remove_slot_idx: Option<usize> = None;
    let slot_count = inserts.len();
    let owner_salt = match owner_template {
        EqWindowTarget::Cue { cue_id, .. } => ("cue_insert_chain", cue_id),
        EqWindowTarget::FxReturn { bus_id, .. } => ("fx_return_insert_chain", bus_id),
    };

    const CHAIN_ROW_HEIGHT: f32 = 40.0;
    const ITEM_GAP_X: f32 = 6.0;
    const ROW_GAP_Y: f32 = 4.0;
    let avail_width = ui.available_width().max(1.0);
    let arrow_font = egui::TextStyle::Monospace.resolve(ui.style());
    let arrow_w = ui.fonts(|fonts| {
        fonts
            .layout_no_wrap("->".to_owned(), arrow_font, Color32::WHITE)
            .size()
            .x
    });
    let width_cache_id = egui::Id::new(("insert_chain_width_cache", owner_salt));
    let cached_widths = ui.ctx().data(|d| {
        d.get_temp::<(std::collections::HashMap<(u64, &'static str), f32>, f32)>(width_cache_id)
    });
    let (mut slot_width_cache, cached_add_w) = cached_widths.unwrap_or_default();
    let add_btn_w = if cached_add_w > 1.0 {
        cached_add_w
    } else {
        44.0
    };

    // Pack slot cards (together with any trailing "->") into flat aligned rows so
    // overflowing chains wrap cleanly instead of stepping downward or clipping.
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut current_row: Vec<usize> = Vec::new();
    let mut row_used = 0.0_f32;
    for (idx, slot) in inserts.iter().enumerate() {
        let label = slot.label();
        let card_w = slot_width_cache
            .get(&(slot.id, label))
            .copied()
            .unwrap_or_else(|| estimate_insert_slot_card_width(ui, label) + 4.0);
        let has_arrow = idx + 1 < slot_count;
        let item_w = card_w
            + if has_arrow {
                ITEM_GAP_X + arrow_w + ITEM_GAP_X
            } else {
                0.0
            };
        let prefix = if current_row.is_empty() {
            0.0
        } else {
            ITEM_GAP_X
        };
        if !current_row.is_empty() && row_used + prefix + item_w > avail_width {
            rows.push(std::mem::take(&mut current_row));
            row_used = 0.0;
        }
        let gap = if current_row.is_empty() {
            0.0
        } else {
            ITEM_GAP_X
        };
        current_row.push(idx);
        row_used += gap + item_w;
    }
    let add_fits_last_row = if current_row.is_empty() {
        true
    } else {
        row_used + ITEM_GAP_X + 4.0 + add_btn_w <= avail_width
    };
    if !current_row.is_empty() {
        rows.push(current_row);
    }

    let mut measured_add_w = cached_add_w;
    let is_fx_return = matches!(owner_template, EqWindowTarget::FxReturn { .. });

    egui::ScrollArea::vertical()
        .id_salt(owner_salt)
        .auto_shrink([false, true])
        .min_scrolled_height(0.0)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = ROW_GAP_Y;
            let row_width = ui.available_width().max(avail_width);
            for (render_row_idx, row_indices) in rows.iter().enumerate() {
                let put_add_here = add_fits_last_row && render_row_idx + 1 == rows.len();

                ui.allocate_ui_with_layout(
                    Vec2::new(row_width, CHAIN_ROW_HEIGHT),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_height(CHAIN_ROW_HEIGHT);
                        ui.spacing_mut().item_spacing.x = ITEM_GAP_X;
                        for &idx in row_indices {
                            let slot = &mut inserts[idx];
                            let target = owner_template.with_slot(slot.id);
                            let is_open = state.open_eq_window == Some(target);
                            let frame_stroke = if is_open {
                                Stroke::new(1.5_f32, Theme::accent())
                            } else {
                                Stroke::new(1.0_f32, Theme::border())
                            };
                            let bg = if slot.bypass {
                                Theme::bg_dark()
                            } else {
                                Theme::bg_panel()
                            };

                            let label = slot.label();
                            let card_resp = egui::Frame::new()
                                .fill(bg)
                                .stroke(frame_stroke)
                                .corner_radius(6.0)
                                .inner_margin(egui::Margin::symmetric(8, 5))
                                .show(ui, |ui| {
                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.spacing_mut().button_padding = Vec2::new(6.0, 2.0);
                                            let bypass_label =
                                                if slot.bypass { "OFF" } else { "ON" };
                                            let bypass_color = if slot.bypass {
                                                Theme::bg_dark()
                                            } else {
                                                Theme::accent()
                                            };
                                            let bypass_btn = egui::Button::new(
                                                egui::RichText::new(bypass_label)
                                                    .small()
                                                    .strong()
                                                    .color(Theme::contrasting_text_color(
                                                        bypass_color,
                                                    )),
                                            )
                                            .fill(bypass_color);
                                            if ui
                                                .add(bypass_btn)
                                                .on_hover_text("Bypass this Insert slot")
                                                .clicked()
                                            {
                                                slot.bypass = !slot.bypass;
                                                changed = true;
                                            }

                                            let effect_btn = egui::Button::new(
                                                egui::RichText::new(label).color(if slot.bypass {
                                                    Theme::text_dim()
                                                } else {
                                                    Theme::text()
                                                }),
                                            )
                                            .fill(if is_open {
                                                Theme::bg_active()
                                            } else {
                                                Theme::button_bg()
                                            });
                                            let effect_resp = ui.add(effect_btn).on_hover_text(
                                                "Click to open settings · Right-click to replace",
                                            );
                                            if effect_resp.clicked() {
                                                state.open_eq_window = Some(target);
                                                state.selected_band_id = match &slot.effect {
                                                    CueInsertEffect::ParametricEq(eq) => {
                                                        eq.bands.first().map(|b| b.id)
                                                    }
                                                    CueInsertEffect::Compressor(_)
                                                    | CueInsertEffect::Limiter(_)
                                                    | CueInsertEffect::Delay(_)
                                                    | CueInsertEffect::Reverb(_)
                                                    | CueInsertEffect::ResonanceSuppressor(_) => {
                                                        None
                                                    }
                                                };
                                            }
                                            changed |= apply_slot_replace_context_menu(
                                                effect_resp,
                                                slot,
                                                target,
                                                is_fx_return,
                                                state,
                                            );

                                            if ui
                                                .small_button("X")
                                                .on_hover_text("Remove Insert")
                                                .clicked()
                                            {
                                                remove_slot_idx = Some(idx);
                                            }
                                        },
                                    );
                                });
                            slot_width_cache
                                .insert((slot.id, label), card_resp.response.rect.width());

                            if idx + 1 < slot_count {
                                ui.label(
                                    egui::RichText::new("->")
                                        .monospace()
                                        .strong()
                                        .color(Theme::text_dim()),
                                );
                            }
                        }

                        if put_add_here {
                            ui.add_space(4.0);
                            let (add_changed, w) =
                                render_insert_add_button(ui, inserts, owner_template, state);
                            changed |= add_changed;
                            measured_add_w = w;
                        }
                    },
                );
            }

            if !add_fits_last_row || rows.is_empty() {
                ui.allocate_ui_with_layout(
                    Vec2::new(row_width, CHAIN_ROW_HEIGHT),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_height(CHAIN_ROW_HEIGHT);
                        let (add_changed, w) =
                            render_insert_add_button(ui, inserts, owner_template, state);
                        changed |= add_changed;
                        measured_add_w = w;
                    },
                );
            }
        });

    ui.ctx()
        .data_mut(|d| d.insert_temp(width_cache_id, (slot_width_cache, measured_add_w)));

    if let Some(remove_idx) = remove_slot_idx {
        let removed = inserts.remove(remove_idx);
        if state.open_eq_window == Some(owner_template.with_slot(removed.id)) {
            state.open_eq_window = None;
            state.selected_band_id = None;
        }
        changed = true;
    }

    changed
}

pub fn show_parametric_eq_window(
    ctx: &egui::Context,
    target_cue: Option<&mut Cue>,
    target_fx_return: Option<&mut FxReturnBus>,
    state: &mut CueInsertUiState,
) -> bool {
    let Some(target) = state.open_eq_window else {
        state.rta.reset_for_cue(None);
        state.dynamics.reset();
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), None::<Rect>));
        return false;
    };
    let slot_id = target.slot_id();
    let dyn_target = match target {
        EqWindowTarget::Cue { cue_id, slot_id } => DynamicsTelemetryTarget::Cue { cue_id, slot_id },
        EqWindowTarget::FxReturn { bus_id, slot_id } => {
            DynamicsTelemetryTarget::FxReturn { bus_id, slot_id }
        }
    };
    let (title_label, is_cue_target, is_rendering_audio, channel_count_hint, slot_opt) =
        match target {
            EqWindowTarget::Cue { cue_id, .. } => {
                let Some(cue) =
                    target_cue.filter(|c| c.id == cue_id && matches!(c.cue_type, CueType::Audio))
                else {
                    state.open_eq_window = None;
                    state.rta.reset_for_cue(None);
                    state.dynamics.reset();
                    ctx.data_mut(|d| {
                        d.insert_temp(egui::Id::new("parametric_eq_window_rect"), None::<Rect>)
                    });
                    return false;
                };
                let rendering = matches!(
                    cue.state,
                    CueState::Playing | CueState::FadingIn | CueState::FadingOut
                );
                state.rta.tick(cue_id, rendering, Instant::now());
                let ch_hint = if cue.audio_channels == 0 {
                    2
                } else {
                    cue.audio_channels
                };
                let label = if cue.number.trim().is_empty() {
                    cue.name.clone()
                } else {
                    format!("{} · {}", cue.number, cue.name)
                };
                (
                    label,
                    true,
                    rendering,
                    ch_hint,
                    cue.inserts.iter_mut().find(|s| s.id == slot_id),
                )
            }
            EqWindowTarget::FxReturn { bus_id, .. } => {
                state.rta.tick(bus_id, true, Instant::now());
                let Some(bus) = target_fx_return.filter(|b| b.id == bus_id) else {
                    state.open_eq_window = None;
                    state.dynamics.reset();
                    ctx.data_mut(|d| {
                        d.insert_temp(egui::Id::new("parametric_eq_window_rect"), None::<Rect>)
                    });
                    return false;
                };
                (
                    format!("FX Return: {}", bus.name),
                    false,
                    true,
                    2,
                    bus.inserts.iter_mut().find(|s| s.id == slot_id),
                )
            }
        };
    let Some(slot) = slot_opt else {
        state.open_eq_window = None;
        state.rta.reset_for_cue(None);
        state.dynamics.reset();
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), None::<Rect>));
        return false;
    };

    if matches!(
        &slot.effect,
        CueInsertEffect::Compressor(_)
            | CueInsertEffect::Limiter(_)
            | CueInsertEffect::Delay(_)
            | CueInsertEffect::Reverb(_)
            | CueInsertEffect::ResonanceSuppressor(_)
    ) {
        if !matches!(&slot.effect, CueInsertEffect::Reverb(_)) {
            state.rta.reset_for_cue(None);
        }
        state
            .dynamics
            .tick(dyn_target, is_rendering_audio, Instant::now());
        if state.dynamics.has_visible_activity()
            || is_rendering_audio
            || (matches!(&slot.effect, CueInsertEffect::Reverb(_))
                && (state.rta.enabled || state.rta.has_visible_activity()))
        {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        if matches!(&slot.effect, CueInsertEffect::Delay(_)) {
            return show_delay_effect_window(
                ctx,
                target,
                &title_label,
                is_cue_target,
                channel_count_hint,
                slot,
                state,
            );
        }
        if matches!(&slot.effect, CueInsertEffect::Reverb(_)) {
            return show_reverb_effect_window(
                ctx,
                target,
                &title_label,
                is_cue_target,
                channel_count_hint,
                slot,
                state,
            );
        }
        if matches!(&slot.effect, CueInsertEffect::ResonanceSuppressor(_)) {
            return show_resonance_suppressor_window(
                ctx,
                target,
                &title_label,
                channel_count_hint,
                slot,
                state,
            );
        }
        return show_dynamics_effect_window(ctx, target, &title_label, slot, state);
    }

    state.dynamics.reset();
    let CueInsertEffect::ParametricEq(eq) = &mut slot.effect else {
        return false;
    };
    eq.normalize();

    let mut open = true;
    let mut changed = false;

    let win_resp = egui::Window::new(format!("Parametric EQ — {title_label}"))
        .id(egui::Id::new(("parametric_eq_window", target)))
        .open(&mut open)
        .interactable(true)
        .resizable(true)
        .collapsible(false)
        .default_size(Vec2::new(720.0, 450.0))
        .min_size(Vec2::new(560.0, 360.0))
        .show(ctx, |ui| {
            // Absorb clicks/drags on empty interior/edge areas so rows in the
            // Cue Table underneath cannot be selected or dragged through the window.
            ui.interact(
                ui.max_rect(),
                ui.id().with("eq_window_bg_blocker"),
                Sense::click_and_drag(),
            );
            // Top bar: Polarity, Global Bypass, + Add Band, Reset
            ui.horizontal(|ui| {
                let pol_bg = if eq.invert_polarity {
                    Theme::accent2()
                } else {
                    Theme::button_bg()
                };
                let pol_btn = egui::Button::new(egui::RichText::new("Ø Polarity").strong().color(
                    if eq.invert_polarity {
                        Theme::contrasting_text_color(pol_bg)
                    } else {
                        Theme::text()
                    },
                ))
                .fill(pol_bg);
                if ui
                    .add(pol_btn)
                    .on_hover_text("Invert phase 180° (× -1.0); disabled when EQ is bypassed")
                    .clicked()
                {
                    eq.invert_polarity = !eq.invert_polarity;
                    changed = true;
                }

                let byp_bg = if slot.bypass {
                    Theme::warning_text()
                } else {
                    Theme::button_bg()
                };
                let byp_text = if slot.bypass { "BYPASSED" } else { "Bypass" };
                let byp_btn = egui::Button::new(egui::RichText::new(byp_text).strong().color(
                    if slot.bypass {
                        Theme::contrasting_text_color(byp_bg)
                    } else {
                        Theme::text()
                    },
                ))
                .fill(byp_bg);
                if ui
                    .add(byp_btn)
                    .on_hover_text("Bypass entire Parametric EQ module (including Polarity)")
                    .clicked()
                {
                    slot.bypass = !slot.bypass;
                    changed = true;
                }

                ui.separator();

                if ui
                    .button("+ Add Band")
                    .on_hover_text("Add a new Bell point (or double-click on the frequency graph)")
                    .clicked()
                {
                    let new_freq = pick_free_frequency(eq);
                    let new_id = eq.next_band_id();
                    eq.bands
                        .push(EqBand::new(new_id, EqFilterType::Bell, new_freq, 0.0, 1.0));
                    eq.normalize();
                    state.selected_band_id = Some(new_id);
                    changed = true;
                }

                if ui.button("Reset").clicked() && (!eq.bands.is_empty() || eq.invert_polarity) {
                    eq.bands.clear();
                    eq.invert_polarity = false;
                    state.selected_band_id = None;
                    changed = true;
                }

                if is_cue_target {
                    ui.separator();

                    let rta_bg = if state.rta.enabled {
                        Theme::accent()
                    } else {
                        Theme::button_bg()
                    };
                    let rta_btn = egui::Button::new(egui::RichText::new("RTA").strong().color(
                        if state.rta.enabled {
                            Theme::contrasting_text_color(rta_bg)
                        } else {
                            Theme::text()
                        },
                    ))
                    .fill(rta_bg);
                    if ui
                        .add(rta_btn)
                        .on_hover_text("Toggle live post-EQ spectrum analyzer with peak hold")
                        .clicked()
                    {
                        state.rta.enabled = !state.rta.enabled;
                        if !state.rta.enabled {
                            state.rta.clear_peaks();
                        }
                    }

                    if state.rta.enabled
                        && state.rta.has_visible_activity()
                        && ui
                            .button("Clear Peaks")
                            .on_hover_text("Reset the RTA peak-hold line")
                            .clicked()
                    {
                        state.rta.clear_peaks();
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!("{} bands · Mix 100%", eq.bands.len()))
                            .small()
                            .color(Theme::text_dim()),
                    );
                });
            });

            ui.add_space(6.0);

            // Interactive FabFilter-style response plot
            let avail_w = ui.available_width().max(320.0);
            let plot_h = (ui.available_height() - 88.0).clamp(180.0, 380.0);
            let (plot_rect, response) =
                ui.allocate_exact_size(Vec2::new(avail_w, plot_h), Sense::click_and_drag());
            let painter = ui.painter_at(plot_rect);
            let bg = Theme::bg_dark();
            painter.rect_filled(plot_rect, 6.0, bg);
            painter.rect_stroke(
                plot_rect,
                6.0,
                Stroke::new(1.0_f32, Theme::border()),
                egui::StrokeKind::Inside,
            );

            draw_eq_grid(&painter, plot_rect);
            if is_cue_target {
                draw_rta_spectrum(&painter, plot_rect, &state.rta);
            }
            draw_eq_curves(&painter, plot_rect, eq, state.selected_band_id, slot.bypass);

            // Handle plot interactions: select, drag, double-click add, right-click delete, wheel Q
            let pointer_pos = response.interact_pointer_pos();
            if response.double_clicked() {
                if let Some(pos) = pointer_pos {
                    let mut freq = x_to_freq(pos.x, plot_rect);
                    let gain = y_to_db(pos.y, plot_rect);
                    freq = clamp_interior_against_edge_filters(eq, None, freq);
                    let new_id = eq.next_band_id();
                    eq.bands
                        .push(EqBand::new(new_id, EqFilterType::Bell, freq, gain, 1.0));
                    eq.normalize();
                    state.selected_band_id = Some(new_id);
                    changed = true;
                }
            }

            if response.drag_started() || response.clicked() {
                if let Some(pos) = pointer_pos {
                    if let Some(hit_id) = find_nearest_band_handle(eq, plot_rect, pos, 20.0) {
                        state.selected_band_id = Some(hit_id);
                        if response.drag_started() {
                            state.dragging_band_id = Some(hit_id);
                        }
                    }
                }
            }

            if response.dragged() {
                if let (Some(drag_id), Some(pos)) = (state.dragging_band_id, pointer_pos) {
                    if let Some(idx) = eq.bands.iter().position(|b| b.id == drag_id) {
                        let raw_freq = x_to_freq(pos.x, plot_rect);
                        let clamped_freq = clamp_freq_preserving_outermost(eq, idx, raw_freq);
                        let filter_type = eq.bands[idx].filter_type;
                        if filter_type.uses_gain() {
                            let new_gain = y_to_db(pos.y, plot_rect);
                            eq.bands[idx].freq_hz = clamped_freq;
                            eq.bands[idx].gain_db = new_gain;
                        } else {
                            // Dragging HPF/LPF vertically adjusts Q smoothly.
                            let delta_y = ui.input(|i| i.pointer.delta().y);
                            let q_factor = (1.0 - delta_y * 0.01).clamp(0.85, 1.15);
                            eq.bands[idx].freq_hz = clamped_freq;
                            eq.bands[idx].q = (eq.bands[idx].q * q_factor).clamp(0.1, 18.0);
                        }
                        eq.normalize();
                        changed = true;
                    }
                }
            }

            if response.drag_stopped() {
                state.dragging_band_id = None;
            }

            if response.secondary_clicked() {
                if let Some(pos) = pointer_pos {
                    if let Some(hit_id) = find_nearest_band_handle(eq, plot_rect, pos, 20.0) {
                        eq.bands.retain(|b| b.id != hit_id);
                        eq.normalize();
                        if state.selected_band_id == Some(hit_id) {
                            state.selected_band_id = eq.bands.first().map(|b| b.id);
                        }
                        changed = true;
                    }
                }
            }

            if response.hovered() {
                let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll_y.abs() > 0.01 {
                    let target_id = ui
                        .input(|i| i.pointer.hover_pos())
                        .and_then(|pos| find_nearest_band_handle(eq, plot_rect, pos, 22.0))
                        .or(state.selected_band_id);
                    if let Some(bid) = target_id {
                        if let Some(band) = eq.bands.iter_mut().find(|b| b.id == bid) {
                            let mult = if scroll_y > 0.0 { 1.08 } else { 1.0 / 1.08 };
                            band.q = (band.q * mult)
                                .clamp(ParametricEqSettings::MIN_Q, ParametricEqSettings::MAX_Q);
                            state.selected_band_id = Some(bid);
                            changed = true;
                        }
                    }
                }
            }

            draw_band_handles(&painter, plot_rect, eq, state.selected_band_id, slot.bypass);

            ui.add_space(6.0);

            // Bottom bar: Selected band controls & HPF/LPF boundary-enforced selector
            changed |= show_eq_band_inspector_row(
                ui,
                eq,
                &mut state.selected_band_id,
                "Double-click on the frequency graph or click '+ Add Band' to create an EQ band.",
                false,
            );
        });

    if !open {
        state.open_eq_window = None;
        state.dragging_band_id = None;
        state.rta.reset_for_cue(None);
        state.dynamics.reset();
        state.dragging_dynamics_handle = None;
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), None::<Rect>));
    } else {
        let eq_rect = win_resp.as_ref().map(|r| r.response.rect);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), eq_rect));
    }

    changed
}

fn comp_preset_apply(c: &mut CompressorSettings, idx: usize) {
    let mut next = CompressorSettings::default();
    match idx {
        1 => {
            // Vocal Smooth
            next.style = CompStyle::Vocal;
            next.threshold_db = -18.0;
            next.ratio = 3.2;
            next.knee_db = 10.0;
            next.attack_ms = 8.0;
            next.release_ms = 110.0;
            next.auto_release = true;
            next.sc_hpf_enabled = true;
            next.sc_hpf_hz = 90.0;
        }
        2 => {
            // Drum Punch
            next.style = CompStyle::Punch;
            next.threshold_db = -16.0;
            next.ratio = 4.0;
            next.knee_db = 3.0;
            next.attack_ms = 18.0;
            next.hold_ms = 12.0;
            next.release_ms = 80.0;
            next.lookahead_ms = 2.0;
            next.detector = DynamicsDetectorMode::Peak;
        }
        3 => {
            // Mix Bus Glue
            next.style = CompStyle::Bus;
            next.threshold_db = -14.0;
            next.ratio = 2.0;
            next.knee_db = 6.0;
            next.attack_ms = 25.0;
            next.release_ms = 160.0;
            next.auto_release = true;
            next.sc_hpf_enabled = true;
            next.sc_hpf_hz = 60.0;
        }
        4 => {
            // Opto Slow
            next.style = CompStyle::Opto;
            next.threshold_db = -20.0;
            next.ratio = 2.5;
            next.knee_db = 12.0;
            next.attack_ms = 15.0;
            next.release_ms = 280.0;
        }
        5 => {
            // SFX Slam
            next.style = CompStyle::Pumping;
            next.threshold_db = -24.0;
            next.ratio = 8.0;
            next.knee_db = 2.0;
            next.attack_ms = 1.0;
            next.release_ms = 70.0;
            next.sc_hpf_enabled = true;
            next.sc_hpf_hz = 80.0;
        }
        _ => {}
    }
    next.normalize();
    *c = next;
}

fn lim_preset_apply(l: &mut LimiterSettings, idx: usize) {
    let mut next = LimiterSettings::default();
    match idx {
        1 => {
            // Transparent Master
            next.style = LimStyle::Transparent;
            next.ceiling_db = -1.0;
            next.input_gain_db = 3.0;
            next.attack_ms = 0.5;
            next.release_ms = 120.0;
            next.lookahead_ms = 2.0;
            next.true_peak = true;
            next.oversampling = LimOversampling::X4;
        }
        2 => {
            // Live Show Loud
            next.style = LimStyle::Modern;
            next.ceiling_db = -0.5;
            next.input_gain_db = 4.0;
            next.attack_ms = 0.4;
            next.release_ms = 80.0;
            next.lookahead_ms = 1.5;
            next.true_peak = true;
            next.oversampling = LimOversampling::X2;
        }
        3 => {
            // Punchy Drums
            next.style = LimStyle::Punchy;
            next.ceiling_db = -1.0;
            next.input_gain_db = 3.0;
            next.attack_ms = 2.0;
            next.release_ms = 65.0;
            next.lookahead_ms = 1.5;
            next.true_peak = true;
            next.oversampling = LimOversampling::X2;
        }
        4 => {
            // Broadcast Safe
            next.style = LimStyle::Safe;
            next.ceiling_db = -1.5;
            next.input_gain_db = 2.0;
            next.attack_ms = 0.2;
            next.release_ms = 180.0;
            next.lookahead_ms = 4.0;
            next.true_peak = true;
            next.oversampling = LimOversampling::X4;
        }
        _ => {}
    }
    next.normalize();
    *l = next;
}

fn draw_dynamics_history_scope(
    painter: &egui::Painter,
    rect: Rect,
    state: &DynamicsVisualState,
    ceiling_db: Option<f32>,
) {
    painter.rect_filled(rect, 6.0, Theme::bg_dark());
    let grid_col = Color32::from_rgba_unmultiplied(128, 136, 150, 34);
    for db in [-48.0_f32, -36.0, -24.0, -12.0, -6.0, 0.0] {
        let ny = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        let y = rect.bottom() - ny * rect.height();
        painter.line_segment(
            [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
            Stroke::new(1.0_f32, grid_col),
        );
    }

    if let Some(c_db) = ceiling_db {
        let ny = ((c_db.clamp(-24.0, 0.0) + 60.0) / 60.0).clamp(0.0, 1.0);
        let cy = rect.bottom() - ny * rect.height();
        painter.line_segment(
            [Pos2::new(rect.left(), cy), Pos2::new(rect.right(), cy)],
            Stroke::new(1.1_f32, Theme::accent2().gamma_multiply(0.7)),
        );
    }

    let n = state.history.len();
    if n >= 2 {
        let mut in_pts = Vec::with_capacity(n);
        let mut out_pts = Vec::with_capacity(n);
        let mut gr_pts = Vec::with_capacity(n);
        let dx = rect.width() / (DYNAMICS_HISTORY_LEN.saturating_sub(1).max(1) as f32);
        let start_x = rect.right() - ((n - 1) as f32) * dx;
        for (i, &(in_db, out_db, gr_db)) in state.history.iter().enumerate() {
            let x = start_x + (i as f32) * dx;
            let yin = rect.bottom() - ((in_db + 60.0) / 60.0).clamp(0.0, 1.0) * rect.height();
            let yout = rect.bottom() - ((out_db + 60.0) / 60.0).clamp(0.0, 1.0) * rect.height();
            // GR line drops downward from rect.top() in 0..-30 dB scale
            let gr_norm = ((-gr_db).clamp(0.0, 30.0) / 30.0).clamp(0.0, 1.0);
            let ygr = rect.top() + gr_norm * rect.height();
            in_pts.push(Pos2::new(x, yin));
            out_pts.push(Pos2::new(x, yout));
            gr_pts.push(Pos2::new(x, ygr));
        }

        let in_col = Color32::from_rgba_unmultiplied(150, 165, 190, 85);
        painter.add(egui::Shape::line(in_pts, Stroke::new(1.0_f32, in_col)));

        let out_col = Theme::accent();
        for pair in out_pts.windows(2) {
            let p0 = pair[0];
            let p1 = pair[1];
            painter.add(egui::Shape::convex_polygon(
                vec![
                    p0,
                    p1,
                    Pos2::new(p1.x, rect.bottom()),
                    Pos2::new(p0.x, rect.bottom()),
                ],
                Color32::from_rgba_unmultiplied(out_col.r(), out_col.g(), out_col.b(), 26),
                Stroke::NONE,
            ));
        }
        painter.add(egui::Shape::line(out_pts, Stroke::new(1.4_f32, out_col)));

        let gr_col = Theme::meter_red();
        for pair in gr_pts.windows(2) {
            let p0 = pair[0];
            let p1 = pair[1];
            if p0.y > rect.top() + 0.5 || p1.y > rect.top() + 0.5 {
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        Pos2::new(p0.x, rect.top()),
                        Pos2::new(p1.x, rect.top()),
                        p1,
                        p0,
                    ],
                    Color32::from_rgba_unmultiplied(gr_col.r(), gr_col.g(), gr_col.b(), 44),
                    Stroke::NONE,
                ));
            }
        }
        painter.add(egui::Shape::line(gr_pts, Stroke::new(1.7_f32, gr_col)));
    }

    painter.text(
        Pos2::new(rect.left() + 6.0, rect.top() + 4.0),
        egui::Align2::LEFT_TOP,
        "GR / Level History",
        egui::FontId::proportional(9.5),
        Theme::text_dim(),
    );
    painter.rect_stroke(
        rect,
        6.0,
        Stroke::new(1.0_f32, Theme::border()),
        egui::StrokeKind::Inside,
    );
}

fn show_dynamics_effect_window(
    ctx: &egui::Context,
    target: EqWindowTarget,
    title_label: &str,
    slot: &mut CueInsertSlot,
    state: &mut CueInsertUiState,
) -> bool {
    let effect_title = match &slot.effect {
        CueInsertEffect::Compressor(_) => "Compressor (Pro-C 2)",
        CueInsertEffect::Limiter(_) => "Limiter (Pro-L 2)",
        _ => slot.label(),
    };
    let mut open = true;
    let mut changed = false;

    let win_resp = egui::Window::new(format!("{effect_title} — {title_label}"))
        .id(egui::Id::new(("dynamics_window", target)))
        .open(&mut open)
        .interactable(true)
        .resizable(true)
        .collapsible(false)
        .default_size(Vec2::new(640.0, 515.0))
        .min_size(Vec2::new(540.0, 430.0))
        .show(ctx, |ui| {
            ui.interact(
                ui.max_rect(),
                ui.id().with("dynamics_window_bg_blocker"),
                Sense::click_and_drag(),
            );

            let is_limiter = matches!(&slot.effect, CueInsertEffect::Limiter(_));

            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("dynamics_preset_combo")
                    .selected_text("Presets")
                    .width(115.0)
                    .show_ui(ui, |ui| match &mut slot.effect {
                        CueInsertEffect::Compressor(c) => {
                            for (idx, name) in [
                                (0usize, "Default"),
                                (1, "Vocal Smooth"),
                                (2, "Drum Punch"),
                                (3, "Mix Bus Glue"),
                                (4, "Opto Slow"),
                                (5, "SFX Slam"),
                            ] {
                                if ui.selectable_label(false, name).clicked() {
                                    comp_preset_apply(c, idx);
                                    changed = true;
                                }
                            }
                        }
                        CueInsertEffect::Limiter(l) => {
                            for (idx, name) in [
                                (0usize, "Default"),
                                (1, "Transparent Master"),
                                (2, "Live Show Loud"),
                                (3, "Punchy Drums"),
                                (4, "Broadcast Safe"),
                            ] {
                                if ui.selectable_label(false, name).clicked() {
                                    lim_preset_apply(l, idx);
                                    changed = true;
                                }
                            }
                        }
                        _ => {}
                    });

                let byp_bg = if slot.bypass {
                    Theme::warning_text()
                } else {
                    Theme::button_bg()
                };
                let byp_btn = egui::Button::new(
                    egui::RichText::new(if slot.bypass { "Bypassed" } else { "Bypass" }).color(
                        if slot.bypass {
                            Theme::contrasting_text_color(byp_bg)
                        } else {
                            Theme::text()
                        },
                    ),
                )
                .fill(byp_bg);
                if ui.add(byp_btn).clicked() {
                    slot.bypass = !slot.bypass;
                    changed = true;
                }

                if ui.button("Reset").clicked() {
                    match &mut slot.effect {
                        CueInsertEffect::Compressor(c) => *c = CompressorSettings::default(),
                        CueInsertEffect::Limiter(l) => *l = LimiterSettings::default(),
                        CueInsertEffect::ParametricEq(_)
                        | CueInsertEffect::Delay(_)
                        | CueInsertEffect::Reverb(_)
                        | CueInsertEffect::ResonanceSuppressor(_) => {}
                    }
                    changed = true;
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!("GR: {:+.1} dB", state.dynamics.gr_db))
                            .monospace()
                            .strong()
                            .color(if state.dynamics.gr_db < -0.2 {
                                Theme::accent2()
                            } else {
                                Theme::text_dim()
                            }),
                    );
                    if is_limiter {
                        ui.separator();
                        ui.label(
                            egui::RichText::new(format!(
                                "TP: {:.1} dBTP",
                                state.dynamics.out_tp_db
                            ))
                            .monospace()
                            .color(
                                if state.dynamics.out_tp_db > -0.3 {
                                    Theme::meter_red()
                                } else {
                                    Theme::text_dim()
                                },
                            ),
                        );
                        ui.label(
                            egui::RichText::new(format!(
                                "LUFS-M: {:.1}",
                                state.dynamics.out_lufs_db
                            ))
                            .monospace()
                            .color(Theme::text()),
                        );
                    }
                });
            });

            ui.separator();

            // Tier 1: Compact visual strip (Transfer Curve + Scrolling History Scope + Meters).
            // Keep exact width <= available_width() - 2 so Resize never triggers per-frame growth.
            let visual_h = 166.0;
            let plot_w = 166.0;
            let meters_box_w = if is_limiter { 100.0 } else { 74.0 };
            let avail_w = ui.available_width();
            let scope_w = (avail_w - plot_w - meters_box_w - 14.0).max(120.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (plot_rect, plot_response) =
                    ui.allocate_exact_size(Vec2::new(plot_w, visual_h), Sense::click_and_drag());
                let (curve_changed, need_repaint) = interact_and_draw_dynamics_curve(
                    ui,
                    plot_rect,
                    &plot_response,
                    &mut slot.effect,
                    &mut state.dragging_dynamics_handle,
                );
                changed |= curve_changed;
                if need_repaint {
                    ctx.request_repaint();
                }

                let (scope_rect, _) =
                    ui.allocate_exact_size(Vec2::new(scope_w, visual_h), Sense::hover());
                let ceiling_opt = match &slot.effect {
                    CueInsertEffect::Limiter(l) => Some(l.ceiling_db),
                    _ => None,
                };
                draw_dynamics_history_scope(
                    &ui.painter_at(scope_rect),
                    scope_rect,
                    &state.dynamics,
                    ceiling_opt,
                );

                ui.allocate_ui_with_layout(
                    Vec2::new(meters_box_w, visual_h),
                    egui::Layout::left_to_right(egui::Align::Min),
                    |ui| {
                        draw_dynamics_meters_trio(ui, &state.dynamics, visual_h, is_limiter);
                    },
                );
            });

            ui.separator();

            // Tier 2: Compact two-column framed parameters sized strictly inside window width
            egui::ScrollArea::vertical()
                .id_salt("dynamics_params_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| match &mut slot.effect {
                    CueInsertEffect::Compressor(comp) => {
                        comp.normalize();
                        let def = CompressorSettings::default();
                        ui.group(|ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(egui::RichText::new("Style").color(Theme::text_dim()));
                                egui::ComboBox::from_id_salt("comp_style_combo")
                                    .selected_text(comp.style.label())
                                    .width(92.0)
                                    .show_ui(ui, |ui| {
                                        for style in CompStyle::ALL {
                                            if ui
                                                .selectable_label(
                                                    comp.style == style,
                                                    style.label(),
                                                )
                                                .clicked()
                                            {
                                                comp.apply_style_voicing(style);
                                                changed = true;
                                            }
                                        }
                                    });
                                ui.separator();
                                for mode in [DynamicsDetectorMode::Rms, DynamicsDetectorMode::Peak]
                                {
                                    if ui
                                        .selectable_value(&mut comp.detector, mode, mode.label())
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                }
                                ui.separator();
                                ui.label(egui::RichText::new("Ch").color(Theme::text_dim()));
                                for mode in [DynamicsLinkMode::Linked, DynamicsLinkMode::PerChannel]
                                {
                                    if ui
                                        .selectable_value(&mut comp.link, mode, mode.label())
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                }
                            });
                        });
                        ui.add_space(4.0);

                        ui.columns(2, |cols| {
                            // Constant slider width breaks egui's column-vs-group measurement feedback loop.
                            for col in cols.iter_mut() {
                                col.spacing_mut().slider_width = 96.0;
                            }

                            cols[0].group(|ui| {
                                ui.label(
                                    egui::RichText::new("Threshold & Gain")
                                        .small()
                                        .strong()
                                        .color(Theme::text()),
                                );
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Threshold",
                                    &mut comp.threshold_db,
                                    -60.0..=0.0,
                                    def.threshold_db,
                                    " dB",
                                    false,
                                );
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Ratio",
                                    &mut comp.ratio,
                                    1.0..=20.0,
                                    def.ratio,
                                    " :1",
                                    false,
                                );
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Knee",
                                    &mut comp.knee_db,
                                    0.0..=24.0,
                                    def.knee_db,
                                    " dB",
                                    false,
                                );
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Range",
                                    &mut comp.range_db,
                                    0.0..=60.0,
                                    def.range_db,
                                    " dB",
                                    false,
                                );
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Makeup",
                                    &mut comp.makeup_db,
                                    -12.0..=24.0,
                                    def.makeup_db,
                                    " dB",
                                    false,
                                );
                                let mut mix_pct = comp.mix * 100.0;
                                if dynamics_param_slider(
                                    ui,
                                    "Mix",
                                    &mut mix_pct,
                                    0.0..=100.0,
                                    def.mix * 100.0,
                                    "%",
                                    false,
                                ) {
                                    comp.mix = (mix_pct / 100.0).clamp(0.0, 1.0);
                                    changed = true;
                                }
                            });

                            cols[1].group(|ui| {
                                ui.label(
                                    egui::RichText::new("Timing & Sidechain")
                                        .small()
                                        .strong()
                                        .color(Theme::text()),
                                );
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Attack",
                                    &mut comp.attack_ms,
                                    0.05..=250.0,
                                    def.attack_ms,
                                    " ms",
                                    true,
                                );
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Hold",
                                    &mut comp.hold_ms,
                                    0.0..=500.0,
                                    def.hold_ms,
                                    " ms",
                                    false,
                                );
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Release",
                                    &mut comp.release_ms,
                                    5.0..=2500.0,
                                    def.release_ms,
                                    " ms",
                                    true,
                                );
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Lookahead",
                                    &mut comp.lookahead_ms,
                                    0.0..=20.0,
                                    def.lookahead_ms,
                                    " ms",
                                    false,
                                );
                                ui.horizontal_wrapped(|ui| {
                                    changed |=
                                        ui.checkbox(&mut comp.auto_release, "Auto Rel").changed();
                                    changed |=
                                        ui.checkbox(&mut comp.auto_makeup, "Auto Gain").changed();
                                });
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        egui::RichText::new("SC")
                                            .small()
                                            .strong()
                                            .color(Theme::text()),
                                    );
                                    changed |=
                                        ui.checkbox(&mut comp.sc_hpf_enabled, "HPF").changed();
                                    changed |=
                                        ui.checkbox(&mut comp.sc_lpf_enabled, "LPF").changed();
                                    let aud_bg = if comp.sc_audition {
                                        Theme::accent2()
                                    } else {
                                        Theme::button_bg()
                                    };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("Audition").small().color(
                                                    if comp.sc_audition {
                                                        Theme::contrasting_text_color(aud_bg)
                                                    } else {
                                                        Theme::text()
                                                    },
                                                ),
                                            )
                                            .fill(aud_bg),
                                        )
                                        .on_hover_text(
                                            "Listen to the filtered sidechain detector signal",
                                        )
                                        .clicked()
                                    {
                                        comp.sc_audition = !comp.sc_audition;
                                        changed = true;
                                    }
                                });
                                if comp.sc_hpf_enabled {
                                    changed |= dynamics_param_slider(
                                        ui,
                                        "SC HPF",
                                        &mut comp.sc_hpf_hz,
                                        20.0..=2_000.0,
                                        def.sc_hpf_hz,
                                        " Hz",
                                        true,
                                    );
                                }
                                if comp.sc_lpf_enabled {
                                    changed |= dynamics_param_slider(
                                        ui,
                                        "SC LPF",
                                        &mut comp.sc_lpf_hz,
                                        1_000.0..=20_000.0,
                                        def.sc_lpf_hz,
                                        " Hz",
                                        true,
                                    );
                                }
                            });
                        });
                    }
                    CueInsertEffect::Limiter(lim) => {
                        lim.normalize();
                        let def = LimiterSettings::default();
                        ui.group(|ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(egui::RichText::new("Style").color(Theme::text_dim()));
                                egui::ComboBox::from_id_salt("lim_style_combo")
                                    .selected_text(lim.style.label())
                                    .width(98.0)
                                    .show_ui(ui, |ui| {
                                        for style in LimStyle::ALL {
                                            if ui
                                                .selectable_value(
                                                    &mut lim.style,
                                                    style,
                                                    style.label(),
                                                )
                                                .changed()
                                            {
                                                changed = true;
                                            }
                                        }
                                    });
                                ui.separator();
                                ui.label(egui::RichText::new("OS").color(Theme::text_dim()));
                                for os in LimOversampling::ALL {
                                    if ui
                                        .selectable_value(&mut lim.oversampling, os, os.label())
                                        .on_hover_text(
                                            "Oversampling for alias-free ceiling limiting",
                                        )
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                }
                                ui.separator();
                                ui.label(egui::RichText::new("Ch").color(Theme::text_dim()));
                                for mode in [DynamicsLinkMode::Linked, DynamicsLinkMode::PerChannel]
                                {
                                    if ui
                                        .selectable_value(&mut lim.link, mode, mode.label())
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                }
                            });
                        });
                        ui.add_space(4.0);

                        ui.columns(2, |cols| {
                            // Constant slider width breaks egui's column-vs-group measurement feedback loop.
                            for col in cols.iter_mut() {
                                col.spacing_mut().slider_width = 96.0;
                            }

                            cols[0].group(|ui| {
                                ui.label(
                                    egui::RichText::new("Ceiling & Input")
                                        .small()
                                        .strong()
                                        .color(Theme::text()),
                                );
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Ceiling",
                                    &mut lim.ceiling_db,
                                    -24.0..=0.0,
                                    def.ceiling_db,
                                    " dB",
                                    false,
                                );
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Drive",
                                    &mut lim.input_gain_db,
                                    -12.0..=24.0,
                                    def.input_gain_db,
                                    " dB",
                                    false,
                                );
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Lookahead",
                                    &mut lim.lookahead_ms,
                                    0.0..=10.0,
                                    def.lookahead_ms,
                                    " ms",
                                    false,
                                );
                            });

                            cols[1].group(|ui| {
                                ui.label(
                                    egui::RichText::new("Ballistics & ISP")
                                        .small()
                                        .strong()
                                        .color(Theme::text()),
                                );
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Attack",
                                    &mut lim.attack_ms,
                                    0.05..=50.0,
                                    def.attack_ms,
                                    " ms",
                                    true,
                                );
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Release",
                                    &mut lim.release_ms,
                                    5.0..=1000.0,
                                    def.release_ms,
                                    " ms",
                                    true,
                                );
                                ui.horizontal_wrapped(|ui| {
                                    changed |= ui
                                        .checkbox(&mut lim.true_peak, "True Peak (ISP)")
                                        .on_hover_text(
                                            "Detect and prevent 4x inter-sample overshoots (dBTP)",
                                        )
                                        .changed();
                                    changed |=
                                        ui.checkbox(&mut lim.soft_clip, "Soft-Clip").changed();
                                    let aud_bg = if lim.audition_delta {
                                        Theme::accent2()
                                    } else {
                                        Theme::button_bg()
                                    };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("Audition Δ").small().color(
                                                    if lim.audition_delta {
                                                        Theme::contrasting_text_color(aud_bg)
                                                    } else {
                                                        Theme::text()
                                                    },
                                                ),
                                            )
                                            .fill(aud_bg),
                                        )
                                        .on_hover_text(
                                            "Listen only to the peaks removed by the limiter",
                                        )
                                        .clicked()
                                    {
                                        lim.audition_delta = !lim.audition_delta;
                                        changed = true;
                                    }
                                });
                            });
                        });
                    }
                    CueInsertEffect::ParametricEq(_)
                    | CueInsertEffect::Delay(_)
                    | CueInsertEffect::Reverb(_)
                    | CueInsertEffect::ResonanceSuppressor(_) => {}
                });
        });

    if !open {
        state.open_eq_window = None;
        state.dynamics.reset();
        state.dragging_dynamics_handle = None;
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), None::<Rect>));
    } else {
        let win_rect = win_resp.as_ref().map(|r| r.response.rect);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), win_rect));
    }

    changed
}

fn delay_preset_apply(delay: &mut crate::cue::DelaySettings, is_cue_target: bool, preset: usize) {
    let prev_dry = delay.dry_db;
    let prev_wet = delay.wet_db;
    let prev_mix = delay.mix;
    let prev_part = delay.channel_participation.clone();

    let mut next = if is_cue_target {
        crate::cue::DelaySettings::default()
    } else {
        crate::cue::DelaySettings::default_for_fx_return()
    };

    match preset {
        1 => {
            // Slapback
            next.time_mode = crate::cue::DelayTimeMode::Ms;
            next.delay_ms = 95.0;
            next.link_channels = true;
            next.routing_mode = crate::cue::DelayRoutingMode::Parallel;
            next.feedback = 0.18;
            next.hpf_hz = 180.0;
            next.lpf_hz = 4_500.0;
        }
        2 => {
            // Warm Tape
            next.time_mode = crate::cue::DelayTimeMode::Ms;
            next.delay_ms = 380.0;
            next.link_channels = true;
            next.routing_mode = crate::cue::DelayRoutingMode::Parallel;
            next.feedback = 0.48;
            next.cross_feed = 0.12;
            next.hpf_hz = 160.0;
            next.lpf_hz = 3_200.0;
            next.drive = 0.38;
            next.mod_rate_hz = 0.55;
            next.mod_depth_ms = 1.2;
        }
        3 => {
            // Ping-Pong 1/8
            next.time_mode = crate::cue::DelayTimeMode::BpmSync;
            next.division = crate::cue::DelayNoteDivision::Eighth;
            next.link_channels = true;
            next.routing_mode = crate::cue::DelayRoutingMode::PingPong;
            next.feedback = 0.42;
            next.cross_feed = 0.15;
            next.hpf_hz = 140.0;
            next.lpf_hz = 7_500.0;
        }
        4 => {
            // Dotted 1/8
            next.time_mode = crate::cue::DelayTimeMode::BpmSync;
            next.division = crate::cue::DelayNoteDivision::EighthDotted;
            next.link_channels = false;
            next.secondary_division = crate::cue::DelayNoteDivision::Quarter;
            next.routing_mode = crate::cue::DelayRoutingMode::PingPong;
            next.feedback = 0.40;
            next.hpf_hz = 120.0;
            next.lpf_hz = 6_800.0;
        }
        5 => {
            // Wide 1/4
            next.time_mode = crate::cue::DelayTimeMode::Ms;
            next.delay_ms = 320.0;
            next.link_channels = true;
            next.spread_ms = 35.0;
            next.routing_mode = crate::cue::DelayRoutingMode::Parallel;
            next.feedback = 0.36;
            next.hpf_hz = 100.0;
            next.lpf_hz = 8_500.0;
            next.mod_rate_hz = 0.8;
            next.mod_depth_ms = 2.0;
        }
        _ => {}
    }

    if preset != 0 {
        if is_cue_target {
            next.dry_db = prev_dry;
            next.wet_db = prev_wet;
            next.mix = prev_mix;
        }
        next.channel_participation = prev_part;
    }
    next.normalize();
    *delay = next;
}

fn show_delay_effect_window(
    ctx: &egui::Context,
    target: EqWindowTarget,
    title_label: &str,
    is_cue_target: bool,
    channel_count_hint: usize,
    slot: &mut CueInsertSlot,
    state: &mut CueInsertUiState,
) -> bool {
    let CueInsertEffect::Delay(delay) = &mut slot.effect else {
        return false;
    };
    delay.normalize();

    let mut open = true;
    let mut changed = false;

    let win_resp = egui::Window::new(format!("Delay — {title_label}"))
        .id(egui::Id::new(("parametric_eq_window", target)))
        .open(&mut open)
        .interactable(true)
        .resizable(true)
        .collapsible(false)
        .default_size(Vec2::new(860.0, 530.0))
        .min_size(Vec2::new(720.0, 460.0))
        .show(ctx, |ui| {
            ui.interact(
                ui.max_rect(),
                ui.id().with("delay_window_bg_blocker"),
                Sense::click_and_drag(),
            );

            // Top bar: Presets, Kill Dry, Bypass, Reset, Live Timing Readout
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("delay_preset_combo")
                    .selected_text("Presets")
                    .width(105.0)
                    .show_ui(ui, |ui| {
                        for (idx, name) in [
                            (0usize, "Default"),
                            (1, "Slapback"),
                            (2, "Warm Tape"),
                            (3, "Ping-Pong 1/8"),
                            (4, "Dotted 1/8"),
                            (5, "Wide 1/4"),
                        ] {
                            if ui.selectable_label(false, name).clicked() {
                                delay_preset_apply(delay, is_cue_target, idx);
                                changed = true;
                            }
                        }
                    });

                let kill_dry = delay.dry_db <= -59.5;
                let kd_bg = if kill_dry {
                    Theme::accent2()
                } else {
                    Theme::button_bg()
                };
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("Kill Dry").color(if kill_dry {
                            Theme::contrasting_text_color(kd_bg)
                        } else {
                            Theme::text()
                        }))
                        .fill(kd_bg),
                    )
                    .on_hover_text("Mute Dry path (-60 dB) for wet-only Delay / FX Return output")
                    .clicked()
                {
                    delay.dry_db = if kill_dry { 0.0 } else { -60.0 };
                    changed = true;
                }

                let byp_bg = if slot.bypass {
                    Theme::warning_text()
                } else {
                    Theme::button_bg()
                };
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(if slot.bypass { "Bypassed" } else { "Bypass" })
                                .color(if slot.bypass {
                                    Theme::contrasting_text_color(byp_bg)
                                } else {
                                    Theme::text()
                                }),
                        )
                        .fill(byp_bg),
                    )
                    .clicked()
                {
                    slot.bypass = !slot.bypass;
                    changed = true;
                }

                if ui.button("Reset").clicked() {
                    *delay = if is_cue_target {
                        crate::cue::DelaySettings::default()
                    } else {
                        crate::cue::DelaySettings::default_for_fx_return()
                    };
                    changed = true;
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let eff_a = delay.effective_primary_ms();
                    let readout = if delay.link_channels {
                        format!("{eff_a:.1} ms · FB {:.0}%", delay.feedback * 100.0)
                    } else {
                        let eff_b = delay.effective_secondary_ms();
                        format!(
                            "A {eff_a:.0}ms / B {eff_b:.0}ms · FB {:.0}%",
                            delay.feedback * 100.0
                        )
                    };
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(readout)
                                .monospace()
                                .strong()
                                .color(Theme::accent()),
                        )
                        .truncate(),
                    );
                });
            });

            ui.add_space(6.0);

            // Interactive Delay Display (Echo Timeline + Feedback HPF/LPF Curve) + Live Meters
            let canvas_height = 224.0_f32;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let meter_reserve = 80.0_f32;
                let graph_w = (ui.available_width() - meter_reserve).max(240.0);
                let (rect, response) = ui.allocate_exact_size(
                    Vec2::new(graph_w, canvas_height),
                    Sense::click_and_drag(),
                );
                let (c, _) = interact_and_draw_delay_display(
                    ui,
                    rect,
                    &response,
                    delay,
                    slot.bypass,
                    &mut state.dragging_delay_handle,
                );
                changed |= c;

                let meter_h = (canvas_height - 18.0).max(80.0);
                draw_level_meter_bar(ui, "IN", state.dynamics.input_peak_db, false, meter_h);
                draw_level_meter_bar(ui, "OUT", state.dynamics.output_peak_db, false, meter_h);
            });

            ui.add_space(8.0);

            // 3 Parameter Columns: Time & Sync | Feedback, Filter & Mod | Output Mix & Native Channels
            let defaults = if is_cue_target {
                crate::cue::DelaySettings::default()
            } else {
                crate::cue::DelaySettings::default_for_fx_return()
            };
            ui.columns(3, |cols| {
                // Constant slider width breaks egui's column-vs-group measurement feedback loop.
                for col in cols.iter_mut() {
                    col.spacing_mut().slider_width = 72.0;
                }

                // Column 1: Time & BPM Sync
                cols[0].group(|ui| {
                    ui.label(
                        egui::RichText::new("Time & Sync")
                            .strong()
                            .color(Theme::text()),
                    );
                    ui.horizontal(|ui| {
                        if ui
                            .selectable_label(
                                delay.time_mode == crate::cue::DelayTimeMode::Ms,
                                "ms",
                            )
                            .clicked()
                        {
                            delay.time_mode = crate::cue::DelayTimeMode::Ms;
                            changed = true;
                        }
                        if ui
                            .selectable_label(
                                delay.time_mode == crate::cue::DelayTimeMode::BpmSync,
                                "BPM Sync",
                            )
                            .clicked()
                        {
                            delay.time_mode = crate::cue::DelayTimeMode::BpmSync;
                            changed = true;
                        }
                        ui.separator();
                        if ui.checkbox(&mut delay.link_channels, "Link").changed() {
                            changed = true;
                        }
                    });

                    match delay.time_mode {
                        crate::cue::DelayTimeMode::Ms => {
                            changed |= dynamics_param_slider(
                                ui,
                                if delay.link_channels {
                                    "Delay"
                                } else {
                                    "Ch A Delay"
                                },
                                &mut delay.delay_ms,
                                crate::cue::MIN_DELAY_MS..=crate::cue::MAX_DELAY_MS,
                                defaults.delay_ms,
                                " ms",
                                true,
                            );
                            if !delay.link_channels {
                                changed |= dynamics_param_slider(
                                    ui,
                                    "Ch B Delay",
                                    &mut delay.secondary_delay_ms,
                                    crate::cue::MIN_DELAY_MS..=crate::cue::MAX_DELAY_MS,
                                    defaults.secondary_delay_ms,
                                    " ms",
                                    true,
                                );
                            }
                        }
                        crate::cue::DelayTimeMode::BpmSync => {
                            ui.horizontal(|ui| {
                                changed |= dynamics_param_slider(
                                    ui,
                                    "BPM",
                                    &mut delay.bpm,
                                    20.0..=300.0,
                                    defaults.bpm,
                                    "",
                                    false,
                                );
                                if ui
                                    .button("Tap")
                                    .on_hover_text("Click repeatedly in tempo to set BPM")
                                    .clicked()
                                {
                                    let now = Instant::now();
                                    state.delay_tap_times.retain(|t| {
                                        now.saturating_duration_since(*t)
                                            <= Duration::from_millis(2500)
                                    });
                                    state.delay_tap_times.push(now);
                                    if state.delay_tap_times.len() > 6 {
                                        let drain = state.delay_tap_times.len() - 6;
                                        state.delay_tap_times.drain(..drain);
                                    }
                                    if state.delay_tap_times.len() >= 2 {
                                        let first = state.delay_tap_times[0];
                                        let last = *state.delay_tap_times.last().unwrap();
                                        let span =
                                            last.saturating_duration_since(first).as_secs_f32();
                                        let intervals = (state.delay_tap_times.len() - 1) as f32;
                                        if span > 0.05 {
                                            let bpm = (60.0 * intervals / span).clamp(20.0, 300.0);
                                            delay.bpm = (bpm * 2.0).round() * 0.5;
                                            changed = true;
                                        }
                                    }
                                }
                            });

                            ui.horizontal(|ui| {
                                ui.add_sized(
                                    [74.0, 20.0],
                                    egui::Label::new(
                                        egui::RichText::new(if delay.link_channels {
                                            "Division"
                                        } else {
                                            "Ch A Div"
                                        })
                                        .color(Theme::text_dim()),
                                    ),
                                );
                                egui::ComboBox::from_id_salt("delay_div_a")
                                    .selected_text(delay.division.label())
                                    .width(86.0)
                                    .show_ui(ui, |ui| {
                                        for div in crate::cue::DelayNoteDivision::ALL {
                                            if ui
                                                .selectable_value(
                                                    &mut delay.division,
                                                    div,
                                                    div.label(),
                                                )
                                                .changed()
                                            {
                                                changed = true;
                                            }
                                        }
                                    });
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{:.0} ms",
                                        delay.effective_primary_ms()
                                    ))
                                    .small()
                                    .color(Theme::text_dim()),
                                );
                            });

                            if !delay.link_channels {
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        [74.0, 20.0],
                                        egui::Label::new(
                                            egui::RichText::new("Ch B Div")
                                                .color(Theme::text_dim()),
                                        ),
                                    );
                                    egui::ComboBox::from_id_salt("delay_div_b")
                                        .selected_text(delay.secondary_division.label())
                                        .width(86.0)
                                        .show_ui(ui, |ui| {
                                            for div in crate::cue::DelayNoteDivision::ALL {
                                                if ui
                                                    .selectable_value(
                                                        &mut delay.secondary_division,
                                                        div,
                                                        div.label(),
                                                    )
                                                    .changed()
                                                {
                                                    changed = true;
                                                }
                                            }
                                        });
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{:.0} ms",
                                            delay.effective_secondary_ms()
                                        ))
                                        .small()
                                        .color(Theme::text_dim()),
                                    );
                                });
                            }
                        }
                    }

                    changed |= dynamics_param_slider(
                        ui,
                        "Spread",
                        &mut delay.spread_ms,
                        0.0..=250.0,
                        defaults.spread_ms,
                        " ms",
                        false,
                    );
                });

                // Column 2: Feedback, Filters & Tape Modulation
                cols[1].group(|ui| {
                    ui.label(
                        egui::RichText::new("Feedback & Tone")
                            .strong()
                            .color(Theme::text()),
                    );
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Routing").color(Theme::text_dim()));
                        if ui
                            .selectable_label(
                                delay.routing_mode == crate::cue::DelayRoutingMode::Parallel,
                                crate::cue::DelayRoutingMode::Parallel.label(),
                            )
                            .clicked()
                        {
                            delay.routing_mode = crate::cue::DelayRoutingMode::Parallel;
                            changed = true;
                        }
                        if ui
                            .selectable_label(
                                delay.routing_mode == crate::cue::DelayRoutingMode::PingPong,
                                crate::cue::DelayRoutingMode::PingPong.label(),
                            )
                            .clicked()
                        {
                            delay.routing_mode = crate::cue::DelayRoutingMode::PingPong;
                            changed = true;
                        }
                    });

                    let mut fb_pct = delay.feedback * 100.0;
                    if dynamics_param_slider(
                        ui,
                        "Feedback",
                        &mut fb_pct,
                        0.0..=98.0,
                        defaults.feedback * 100.0,
                        "%",
                        false,
                    ) {
                        delay.feedback = (fb_pct / 100.0).clamp(0.0, 0.98);
                        changed = true;
                    }

                    let mut cf_pct = delay.cross_feed * 100.0;
                    if dynamics_param_slider(
                        ui,
                        "Cross-Feed",
                        &mut cf_pct,
                        -100.0..=100.0,
                        defaults.cross_feed * 100.0,
                        "%",
                        false,
                    ) {
                        delay.cross_feed = (cf_pct / 100.0).clamp(-1.0, 1.0);
                        changed = true;
                    }

                    changed |= dynamics_param_slider(
                        ui,
                        "HPF",
                        &mut delay.hpf_hz,
                        20.0..=2_000.0,
                        defaults.hpf_hz,
                        " Hz",
                        true,
                    );
                    changed |= dynamics_param_slider(
                        ui,
                        "LPF",
                        &mut delay.lpf_hz,
                        200.0..=20_000.0,
                        defaults.lpf_hz,
                        " Hz",
                        true,
                    );

                    let mut drive_pct = delay.drive * 100.0;
                    if dynamics_param_slider(
                        ui,
                        "Drive",
                        &mut drive_pct,
                        0.0..=100.0,
                        defaults.drive * 100.0,
                        "%",
                        false,
                    ) {
                        delay.drive = (drive_pct / 100.0).clamp(0.0, 1.0);
                        changed = true;
                    }

                    changed |= dynamics_param_slider(
                        ui,
                        "Mod Rate",
                        &mut delay.mod_rate_hz,
                        0.05..=8.0,
                        defaults.mod_rate_hz,
                        " Hz",
                        true,
                    );
                    changed |= dynamics_param_slider(
                        ui,
                        "Mod Depth",
                        &mut delay.mod_depth_ms,
                        0.0..=15.0,
                        defaults.mod_depth_ms,
                        " ms",
                        false,
                    );
                });

                // Column 3: Output Stage (Dry / Wet / Mix) & Native Channel Participation
                cols[2].group(|ui| {
                    ui.label(
                        egui::RichText::new("Output & Channels")
                            .strong()
                            .color(Theme::text()),
                    );
                    changed |= dynamics_param_slider(
                        ui,
                        "Dry",
                        &mut delay.dry_db,
                        -60.0..=12.0,
                        defaults.dry_db,
                        " dB",
                        false,
                    );
                    changed |= dynamics_param_slider(
                        ui,
                        "Wet",
                        &mut delay.wet_db,
                        -60.0..=12.0,
                        defaults.wet_db,
                        " dB",
                        false,
                    );
                    let mut mix_pct = delay.mix * 100.0;
                    if dynamics_param_slider(
                        ui,
                        "Mix",
                        &mut mix_pct,
                        0.0..=100.0,
                        defaults.mix * 100.0,
                        "%",
                        false,
                    ) {
                        delay.mix = (mix_pct / 100.0).clamp(0.0, 1.0);
                        changed = true;
                    }

                    ui.add_space(4.0);
                    let ch_total = channel_count_hint
                        .max(delay.channel_participation.len())
                        .clamp(1, crate::cue::MAX_SPATIAL_PARTICIPATION_CHANNELS);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Channels")
                                .small()
                                .color(Theme::text_dim()),
                        );
                        if ui
                            .small_button("All")
                            .on_hover_text("Enable Delay processing on every channel")
                            .clicked()
                        {
                            delay.channel_participation.clear();
                            changed = true;
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        for ch in 0..ch_total {
                            let active = delay.channel_weight(ch) > 0.5;
                            let bg = if active {
                                Theme::accent()
                            } else {
                                Theme::button_bg()
                            };
                            let txt_col = if active {
                                Theme::contrasting_text_color(bg)
                            } else {
                                Theme::text_dim()
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(format!("Ch {}", ch + 1))
                                            .small()
                                            .color(txt_col),
                                    )
                                    .fill(bg),
                                )
                                .on_hover_text(if active {
                                    "Active in Delay (click to leave dry)"
                                } else {
                                    "Bypassed from Delay (click to include)"
                                })
                                .clicked()
                            {
                                if delay.channel_participation.len() <= ch {
                                    delay.channel_participation.resize(ch + 1, 1.0);
                                }
                                delay.channel_participation[ch] = if active { 0.0 } else { 1.0 };
                                changed = true;
                            }
                        }
                    });
                });
            });
            delay.normalize();
        });

    if !open {
        state.open_eq_window = None;
        state.dynamics.reset();
        state.dragging_delay_handle = None;
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), None::<Rect>));
    } else {
        let win_rect = win_resp.as_ref().map(|r| r.response.rect);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), win_rect));
    }

    changed
}

fn reverb_preset_apply(
    reverb: &mut crate::cue::ReverbSettings,
    is_cue_target: bool,
    preset: usize,
) {
    let prev_dry = reverb.dry_db;
    let prev_wet = reverb.wet_db;
    let prev_mix = reverb.mix;
    let prev_part = reverb.channel_participation.clone();
    let prev_decay_nodes = reverb.decay_nodes.clone();
    let prev_post_eq = reverb.post_eq.clone();

    let mut next = if is_cue_target {
        crate::cue::ReverbSettings::default()
    } else {
        crate::cue::ReverbSettings::default_for_fx_return()
    };

    match preset {
        1 => {
            // Vocal Plate
            next.space = 0.42;
            next.decay_secs = 1.65;
            next.brightness = 0.28;
            next.character = 0.52;
            next.distance = 0.40;
            next.pre_delay_ms = 24.0;
            next.stereo_width = 1.05;
            next.ducking_amount = 0.25;
        }
        2 => {
            // Warm Chamber
            next.space = 0.52;
            next.decay_secs = 1.40;
            next.brightness = -0.22;
            next.character = 0.65;
            next.distance = 0.58;
            next.pre_delay_ms = 12.0;
            next.stereo_width = 0.90;
        }
        3 => {
            // Concert Hall
            next.space = 0.78;
            next.decay_secs = 2.85;
            next.brightness = 0.05;
            next.character = 0.48;
            next.distance = 0.68;
            next.pre_delay_ms = 32.0;
            next.stereo_width = 1.15;
        }
        4 => {
            // Ambient Cathedral
            next.space = 0.95;
            next.decay_secs = 6.50;
            next.brightness = 0.18;
            next.character = 0.72;
            next.distance = 0.80;
            next.pre_delay_ms = 48.0;
            next.stereo_width = 1.30;
            next.ducking_amount = 0.20;
        }
        5 => {
            // Gated Hall / SFX
            next.space = 0.62;
            next.decay_secs = 1.90;
            next.brightness = 0.30;
            next.character = 0.55;
            next.distance = 0.45;
            next.pre_delay_ms = 10.0;
            next.auto_gate_enabled = true;
            next.auto_gate_threshold_db = -38.0;
            next.auto_gate_release_ms = 160.0;
        }
        6 => {
            // Shimmer Freeze Pad
            next.space = 0.90;
            next.decay_secs = 8.00;
            next.brightness = 0.45;
            next.character = 0.85;
            next.distance = 0.75;
            next.pre_delay_ms = 35.0;
            next.stereo_width = 1.40;
            next.freeze = true;
        }
        _ => {}
    }

    if preset != 0 {
        next.dry_db = prev_dry;
        next.wet_db = prev_wet;
        next.mix = prev_mix;
        next.decay_nodes = prev_decay_nodes;
        next.post_eq = prev_post_eq;
    }
    next.channel_participation = prev_part;
    next.normalize();
    *reverb = next;
}

#[allow(clippy::too_many_lines)]
fn show_reverb_effect_window(
    ctx: &egui::Context,
    target: EqWindowTarget,
    title_label: &str,
    is_cue_target: bool,
    channel_count_hint: usize,
    slot: &mut CueInsertSlot,
    state: &mut CueInsertUiState,
) -> bool {
    let CueInsertEffect::Reverb(reverb) = &mut slot.effect else {
        return false;
    };
    reverb.normalize();

    let defaults = if is_cue_target {
        crate::cue::ReverbSettings::default()
    } else {
        crate::cue::ReverbSettings::default_for_fx_return()
    };

    let mut open = true;
    let mut changed = false;

    let win_resp = egui::Window::new(format!("Reverb — {title_label}"))
        .id(egui::Id::new(("parametric_eq_window", target)))
        .open(&mut open)
        .interactable(true)
        .resizable(true)
        .collapsible(false)
        .default_size(Vec2::new(860.0, 570.0))
        .min_size(Vec2::new(720.0, 480.0))
        .show(ctx, |ui| {
            ui.interact(
                ui.max_rect(),
                ui.id().with("reverb_window_bg_blocker"),
                Sense::click_and_drag(),
            );

            // Top bar: Presets, Freeze, Kill Dry, Bypass, Reset, RTA, Readout
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("reverb_preset_combo")
                    .selected_text("Presets")
                    .width(98.0)
                    .show_ui(ui, |ui| {
                        for (idx, name) in [
                            (0usize, "Default"),
                            (1, "Vocal Plate"),
                            (2, "Warm Chamber"),
                            (3, "Concert Hall"),
                            (4, "Ambient Cathedral"),
                            (5, "Gated Hall / SFX"),
                            (6, "Shimmer Freeze"),
                        ] {
                            if ui.selectable_label(false, name).clicked() {
                                reverb_preset_apply(reverb, is_cue_target, idx);
                                changed = true;
                            }
                        }
                    });

                let frz_bg = if reverb.freeze {
                    Theme::accent2()
                } else {
                    Theme::button_bg()
                };
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("Freeze").color(if reverb.freeze {
                            Theme::contrasting_text_color(frz_bg)
                        } else {
                            Theme::text()
                        }))
                        .fill(frz_bg),
                    )
                    .on_hover_text("Hold the reverberation tail indefinitely while new inputs stop feeding")
                    .clicked()
                {
                    reverb.freeze = !reverb.freeze;
                    changed = true;
                }

                let kill_dry = reverb.dry_db <= -59.5;
                let kd_bg = if kill_dry {
                    Theme::accent2()
                } else {
                    Theme::button_bg()
                };
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("Kill Dry").color(if kill_dry {
                            Theme::contrasting_text_color(kd_bg)
                        } else {
                            Theme::text()
                        }))
                        .fill(kd_bg),
                    )
                    .on_hover_text("Mute Dry path (-60 dB) for wet-only Reverb / FX Return output")
                    .clicked()
                {
                    reverb.dry_db = if kill_dry { 0.0 } else { -60.0 };
                    changed = true;
                }

                let byp_bg = if slot.bypass {
                    Theme::warning_text()
                } else {
                    Theme::button_bg()
                };
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(if slot.bypass { "Bypassed" } else { "Bypass" })
                                .color(if slot.bypass {
                                    Theme::contrasting_text_color(byp_bg)
                                } else {
                                    Theme::text()
                                }),
                        )
                        .fill(byp_bg),
                    )
                    .clicked()
                {
                    slot.bypass = !slot.bypass;
                    changed = true;
                }

                if ui.button("Reset").clicked() {
                    *reverb = defaults.clone();
                    state.dragging_reverb_handle = None;
                    state.selected_reverb_node = None;
                    changed = true;
                }

                let rta_bg = if state.rta.enabled {
                    Theme::accent()
                } else {
                    Theme::button_bg()
                };
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("RTA").color(if state.rta.enabled {
                            Theme::contrasting_text_color(rta_bg)
                        } else {
                            Theme::text()
                        }))
                        .fill(rta_bg),
                    )
                    .on_hover_text("Show live real-time spectrum analyzer behind the Decay Rate & Post-EQ curves")
                    .clicked()
                {
                    state.rta.enabled = !state.rta.enabled;
                    if !state.rta.enabled {
                        state.rta.clear_peaks();
                    }
                }
                if state.rta.enabled && ui.small_button("Clr Pk").clicked() {
                    state.rta.clear_peaks();
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let prefix = if reverb.freeze { "FROZEN · " } else { "" };
                    let readout = format!(
                        "{prefix}{:.2}s · Pre {:.0}ms",
                        reverb.decay_secs, reverb.pre_delay_ms
                    );
                    ui.label(
                        egui::RichText::new(readout)
                            .monospace()
                            .strong()
                            .color(if reverb.freeze {
                                Theme::accent2()
                            } else {
                                Theme::accent()
                            }),
                    );
                });
            });

            ui.add_space(4.0);

            // Curve edit mode switch + selected node summary
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Edit Curve:")
                        .small()
                        .color(Theme::text_dim()),
                );
                let dr_selected = state.reverb_curve_mode == ReverbCurveEditMode::DecayRate;
                let dr_bg = if dr_selected {
                    Theme::accent()
                } else {
                    Theme::button_bg()
                };
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(format!(
                                "Decay Rate EQ ({})",
                                reverb.decay_nodes.len()
                            ))
                            .small()
                            .color(if dr_selected {
                                Theme::contrasting_text_color(dr_bg)
                            } else {
                                Theme::text()
                            }),
                        )
                        .fill(dr_bg),
                    )
                    .clicked()
                {
                    state.reverb_curve_mode = ReverbCurveEditMode::DecayRate;
                    state.dragging_reverb_handle = None;
                }

                let peq_selected = state.reverb_curve_mode == ReverbCurveEditMode::PostEq;
                let peq_bg = if peq_selected {
                    Theme::accent2()
                } else {
                    Theme::button_bg()
                };
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(format!("Post-EQ ({})", reverb.post_eq.bands.len()))
                                .small()
                                .color(if peq_selected {
                                    Theme::contrasting_text_color(peq_bg)
                                } else {
                                    Theme::text()
                                }),
                        )
                        .fill(peq_bg),
                    )
                    .clicked()
                {
                    state.reverb_curve_mode = ReverbCurveEditMode::PostEq;
                    state.dragging_reverb_handle = None;
                }

                if dr_selected {
                    let can_add = reverb.decay_nodes.len() < crate::cue::MAX_REVERB_DECAY_NODES;
                    if ui
                        .add_enabled(can_add, egui::Button::new("+ Add Node").small())
                        .on_hover_text(
                            "Add a Decay Rate EQ node (or double-click on the frequency graph)",
                        )
                        .clicked()
                    {
                        let new_freq = pick_free_decay_frequency(&reverb.decay_nodes);
                        let new_id = reverb.next_decay_node_id();
                        reverb
                            .decay_nodes
                            .push(crate::cue::ReverbDecayNode::new(new_id, new_freq, 1.0));
                        reverb.normalize();
                        state.selected_reverb_node = Some(ReverbDragHandle::DecayNode(new_id));
                        changed = true;
                    }
                } else {
                    let can_add = reverb.post_eq.bands.len() < crate::cue::MAX_REVERB_POST_EQ_BANDS;
                    if ui
                        .add_enabled(can_add, egui::Button::new("+ Add Band").small())
                        .on_hover_text("Add a Post-EQ point (or double-click on the frequency graph)")
                        .clicked()
                    {
                        let new_freq = pick_free_frequency(&reverb.post_eq);
                        let new_id = reverb.post_eq.next_band_id();
                        reverb.post_eq.bands.push(EqBand::new(
                            new_id,
                            EqFilterType::Bell,
                            new_freq,
                            0.0,
                            1.0,
                        ));
                        reverb.post_eq.normalize();
                        state.selected_reverb_node = Some(ReverbDragHandle::PostEqBand(new_id));
                        changed = true;
                    }
                }
            });

            ui.add_space(2.0);
            // Always reserve a dedicated fixed-height compact strip for the selected Decay / Post-EQ controls
            // so switching modes or selecting/deselecting points never resizes the window under any theme padding.
            let strip_h = (ui.spacing().interact_size.y + 10.0).max(30.0);
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), strip_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_size(Vec2::new(ui.available_width(), strip_h));
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.spacing_mut().button_padding = Vec2::new(6.0, 2.0);
                    match state.reverb_curve_mode {
                    ReverbCurveEditMode::DecayRate => {
                        let selected_id = match state.selected_reverb_node {
                            Some(ReverbDragHandle::DecayNode(id)) => Some(id),
                            _ => None,
                        };
                        let idx_opt = selected_id
                            .and_then(|sid| reverb.decay_nodes.iter().position(|n| n.id == sid))
                            .or_else(|| (!reverb.decay_nodes.is_empty()).then_some(0));
                        if let Some(idx) = idx_opt {
                            let nid = reverb.decay_nodes[idx].id;
                            state.selected_reverb_node = Some(ReverbDragHandle::DecayNode(nid));
                            ui.label(
                                egui::RichText::new(format!("Node #{}", idx + 1))
                                    .strong()
                                    .color(Theme::text()),
                            );
                            if ui
                                .checkbox(&mut reverb.decay_nodes[idx].enabled, "On")
                                .changed()
                            {
                                changed = true;
                            }
                            ui.separator();

                            let can_hpf = reverb.can_decay_node_be_hpf(idx);
                            let can_lpf = reverb.can_decay_node_be_lpf(idx);
                            for filter_type in [
                                EqFilterType::Hpf,
                                EqFilterType::LowShelf,
                                EqFilterType::Bell,
                                EqFilterType::HighShelf,
                                EqFilterType::Lpf,
                            ] {
                                let allowed = match filter_type {
                                    EqFilterType::Hpf => can_hpf,
                                    EqFilterType::Lpf => can_lpf,
                                    _ => true,
                                };
                                let active = reverb.decay_nodes[idx].filter_type == filter_type;
                                let text = match filter_type {
                                    EqFilterType::LowShelf => "LoSh",
                                    EqFilterType::HighShelf => "HiSh",
                                    _ => filter_type.label(),
                                };
                                let btn = egui::Button::new(text).fill(if active {
                                    Theme::accent()
                                } else {
                                    Theme::button_bg()
                                });
                                let resp = ui.add_enabled(allowed, btn);
                                let resp = match filter_type {
                                    EqFilterType::Hpf if !allowed => resp.on_disabled_hover_text(
                                        "HPF доступен только для крайней левой (самой низкочастотной) точки",
                                    ),
                                    EqFilterType::Lpf if !allowed => resp.on_disabled_hover_text(
                                        "LPF доступен только для крайней правой (самой высокочастотной) точки",
                                    ),
                                    _ => resp,
                                };
                                if resp.clicked() {
                                    reverb.decay_nodes[idx].filter_type = filter_type;
                                    if !filter_type.uses_gain() {
                                        reverb.decay_nodes[idx].rate = 1.0;
                                    }
                                    reverb.normalize();
                                    changed = true;
                                }
                            }

                            ui.separator();
                            ui.label("Freq:");
                            let mut freq = reverb.decay_nodes[idx].freq_hz;
                            if ui
                                .add(
                                    egui::DragValue::new(&mut freq)
                                        .range(20.0..=20_000.0)
                                        .speed(1.0)
                                        .suffix(" Hz")
                                        .max_decimals(0),
                                )
                                .changed()
                            {
                                reverb.decay_nodes[idx].freq_hz =
                                    clamp_decay_freq_preserving_outermost(reverb, idx, freq);
                                reverb.normalize();
                                changed = true;
                            }
                            let uses_rate = reverb.decay_nodes[idx].filter_type.uses_gain();
                            ui.label("Rate:");
                            if ui
                                .add_enabled(
                                    uses_rate,
                                    egui::DragValue::new(&mut reverb.decay_nodes[idx].rate)
                                        .range(0.25..=4.0)
                                        .speed(0.01)
                                        .suffix("x")
                                        .max_decimals(2),
                                )
                                .changed()
                            {
                                reverb.normalize();
                                changed = true;
                            }
                            ui.label("Q:");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut reverb.decay_nodes[idx].q)
                                        .range(
                                            crate::cue::MIN_DECAY_NODE_Q
                                                ..=crate::cue::MAX_DECAY_NODE_Q,
                                        )
                                        .speed(0.02)
                                        .max_decimals(2),
                                )
                                .changed()
                            {
                                reverb.normalize();
                                changed = true;
                            }
                            let eff_secs = reverb.decay_secs * reverb.decay_nodes[idx].rate;
                            ui.label(
                                egui::RichText::new(format!("({eff_secs:.2}s)"))
                                    .small()
                                    .color(Theme::text_dim()),
                            );
                            if ui.button("Del").clicked() {
                                reverb.decay_nodes.retain(|n| n.id != nid);
                                reverb.normalize();
                                state.selected_reverb_node = reverb
                                    .decay_nodes
                                    .first()
                                    .map(|n| ReverbDragHandle::DecayNode(n.id));
                                changed = true;
                            }
                        } else {
                            ui.label(
                                egui::RichText::new(
                                    "Double-click graph or '+ Add Node' (right-click node to delete).",
                                )
                                .small()
                                .color(Theme::text_dim()),
                            );
                        }
                    }
                    ReverbCurveEditMode::PostEq => {
                        let mut selected_eq_id = match state.selected_reverb_node {
                            Some(ReverbDragHandle::PostEqBand(id)) => Some(id),
                            _ => None,
                        };
                        if show_eq_band_inspector_row(
                            ui,
                            &mut reverb.post_eq,
                            &mut selected_eq_id,
                            "Double-click graph or '+ Add Band' (right-click node to delete).",
                            true,
                        ) {
                            changed = true;
                        }
                        state.selected_reverb_node =
                            selected_eq_id.map(ReverbDragHandle::PostEqBand);
                    }
                    }
                },
            );

            ui.add_space(4.0);

            // Tier 1: Interactive Decay Rate / Post-EQ + Live RTA Display + IN / DK / OUT Meters
            let canvas_height = 200.0_f32;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let meter_reserve = 116.0_f32;
                let graph_w = (ui.available_width() - meter_reserve).max(240.0);
                let (rect, response) = ui.allocate_exact_size(
                    Vec2::new(graph_w, canvas_height),
                    Sense::click_and_drag(),
                );
                let plot_changed = interact_and_draw_reverb_display(
                    ui,
                    rect,
                    &response,
                    reverb,
                    &defaults,
                    state,
                );
                changed |= plot_changed;

                let meter_h = (canvas_height - 18.0).max(80.0);
                draw_level_meter_bar(ui, "IN", state.dynamics.input_peak_db, false, meter_h);
                draw_level_meter_bar(ui, "DK", state.dynamics.gr_db, true, meter_h);
                draw_level_meter_bar(ui, "OUT", state.dynamics.output_peak_db, false, meter_h);
            });

            ui.add_space(6.0);

            // Tier 2: Compact 3-Column Reverb Controls
            ui.columns(3, |cols| {
                // Constant slider width breaks egui's column-vs-group measurement feedback loop.
                for col in cols.iter_mut() {
                    col.spacing_mut().slider_width = 72.0;
                }

                // Column 1: Space & Decay
                cols[0].group(|ui| {
                    ui.label(
                        egui::RichText::new("Space & Tone")
                            .small()
                            .strong()
                            .color(Theme::text()),
                    );
                    let mut space_pct = reverb.space * 100.0;
                    if dynamics_param_slider(
                        ui,
                        "Space",
                        &mut space_pct,
                        0.0..=100.0,
                        defaults.space * 100.0,
                        "%",
                        false,
                    ) {
                        reverb.space = (space_pct / 100.0).clamp(0.0, 1.0);
                        changed = true;
                    }
                    changed |= dynamics_param_slider(
                        ui,
                        "Decay",
                        &mut reverb.decay_secs,
                        crate::cue::MIN_REVERB_DECAY_SECS..=crate::cue::MAX_REVERB_DECAY_SECS,
                        defaults.decay_secs,
                        " s",
                        true,
                    );
                    changed |= dynamics_param_slider(
                        ui,
                        "Pre-Delay",
                        &mut reverb.pre_delay_ms,
                        0.0..=crate::cue::MAX_REVERB_PRE_DELAY_MS,
                        defaults.pre_delay_ms,
                        " ms",
                        false,
                    );
                    let mut bright_pct = reverb.brightness * 100.0;
                    if dynamics_param_slider(
                        ui,
                        "Brightness",
                        &mut bright_pct,
                        -100.0..=100.0,
                        defaults.brightness * 100.0,
                        "%",
                        false,
                    ) {
                        reverb.brightness = (bright_pct / 100.0).clamp(-1.0, 1.0);
                        changed = true;
                    }
                    let mut char_pct = reverb.character * 100.0;
                    if dynamics_param_slider(
                        ui,
                        "Character",
                        &mut char_pct,
                        0.0..=100.0,
                        defaults.character * 100.0,
                        "%",
                        false,
                    ) {
                        reverb.character = (char_pct / 100.0).clamp(0.0, 1.0);
                        changed = true;
                    }
                    let mut dist_pct = reverb.distance * 100.0;
                    if dynamics_param_slider(
                        ui,
                        "Distance",
                        &mut dist_pct,
                        0.0..=100.0,
                        defaults.distance * 100.0,
                        "%",
                        false,
                    ) {
                        reverb.distance = (dist_pct / 100.0).clamp(0.0, 1.0);
                        changed = true;
                    }
                });

                // Column 2: Stereo Width, Ducking & Auto-Gate
                cols[1].group(|ui| {
                    ui.label(
                        egui::RichText::new("Width, Ducking & Gate")
                            .small()
                            .strong()
                            .color(Theme::text()),
                    );
                    let mut width_pct = reverb.stereo_width * 100.0;
                    if dynamics_param_slider(
                        ui,
                        "Width",
                        &mut width_pct,
                        0.0..=150.0,
                        defaults.stereo_width * 100.0,
                        "%",
                        false,
                    ) {
                        reverb.stereo_width = (width_pct / 100.0).clamp(0.0, 1.5);
                        changed = true;
                    }
                    let mut duck_pct = reverb.ducking_amount * 100.0;
                    if dynamics_param_slider(
                        ui,
                        "Ducking",
                        &mut duck_pct,
                        0.0..=100.0,
                        defaults.ducking_amount * 100.0,
                        "%",
                        false,
                    ) {
                        reverb.ducking_amount = (duck_pct / 100.0).clamp(0.0, 1.0);
                        changed = true;
                    }
                    changed |= dynamics_param_slider(
                        ui,
                        "Duck Atk",
                        &mut reverb.ducking_attack_ms,
                        1.0..=100.0,
                        defaults.ducking_attack_ms,
                        " ms",
                        true,
                    );
                    changed |= dynamics_param_slider(
                        ui,
                        "Duck Rel",
                        &mut reverb.ducking_release_ms,
                        20.0..=1_500.0,
                        defaults.ducking_release_ms,
                        " ms",
                        true,
                    );
                    changed |= ui
                        .checkbox(&mut reverb.auto_gate_enabled, "Auto-Gate")
                        .changed();
                    changed |= dynamics_param_slider(
                        ui,
                        "Gate Thr",
                        &mut reverb.auto_gate_threshold_db,
                        -80.0..=-18.0,
                        defaults.auto_gate_threshold_db,
                        " dB",
                        false,
                    );
                    changed |= dynamics_param_slider(
                        ui,
                        "Gate Rel",
                        &mut reverb.auto_gate_release_ms,
                        30.0..=1_500.0,
                        defaults.auto_gate_release_ms,
                        " ms",
                        true,
                    );
                });

                // Column 3: Output & Per-Channel Participation
                cols[2].group(|ui| {
                    ui.label(
                        egui::RichText::new("Output & Channels")
                            .small()
                            .strong()
                            .color(Theme::text()),
                    );
                    changed |= dynamics_param_slider(
                        ui,
                        "Dry",
                        &mut reverb.dry_db,
                        -60.0..=12.0,
                        defaults.dry_db,
                        " dB",
                        false,
                    );
                    changed |= dynamics_param_slider(
                        ui,
                        "Wet",
                        &mut reverb.wet_db,
                        -60.0..=12.0,
                        defaults.wet_db,
                        " dB",
                        false,
                    );
                    let mut mix_pct = reverb.mix * 100.0;
                    if dynamics_param_slider(
                        ui,
                        "Mix",
                        &mut mix_pct,
                        0.0..=100.0,
                        defaults.mix * 100.0,
                        "%",
                        false,
                    ) {
                        reverb.mix = (mix_pct / 100.0).clamp(0.0, 1.0);
                        changed = true;
                    }

                    ui.add_space(4.0);
                    let ch_total = channel_count_hint
                        .max(reverb.channel_participation.len())
                        .clamp(1, crate::cue::MAX_SPATIAL_PARTICIPATION_CHANNELS);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Channels")
                                .small()
                                .color(Theme::text_dim()),
                        );
                        if ui
                            .small_button("All")
                            .on_hover_text("Enable Reverb processing on every channel")
                            .clicked()
                        {
                            reverb.channel_participation.clear();
                            changed = true;
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        for ch in 0..ch_total {
                            let active = reverb.channel_weight(ch) > 0.5;
                            let bg = if active {
                                Theme::accent()
                            } else {
                                Theme::button_bg()
                            };
                            let txt_col = if active {
                                Theme::contrasting_text_color(bg)
                            } else {
                                Theme::text_dim()
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(format!("Ch {}", ch + 1))
                                            .small()
                                            .color(txt_col),
                                    )
                                    .fill(bg),
                                )
                                .on_hover_text(if active {
                                    "Active in Reverb (click to leave dry)"
                                } else {
                                    "Bypassed from Reverb (click to include)"
                                })
                                .clicked()
                            {
                                if reverb.channel_participation.len() <= ch {
                                    reverb.channel_participation.resize(ch + 1, 1.0);
                                }
                                reverb.channel_participation[ch] = if active { 0.0 } else { 1.0 };
                                changed = true;
                            }
                        }
                    });
                });
            });
            reverb.normalize();
        });

    if !open {
        state.open_eq_window = None;
        state.dynamics.reset();
        state.dragging_reverb_handle = None;
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), None::<Rect>));
    } else {
        let win_rect = win_resp.as_ref().map(|r| r.response.rect);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), win_rect));
    }

    changed
}

#[inline]
fn decay_rate_to_y(rate: f32, rect: Rect) -> f32 {
    let norm = ((rate.clamp(0.25, 4.0).log2() + 2.0) / 4.0).clamp(0.0, 1.0);
    rect.bottom() - (0.125 + norm * 0.75) * rect.height()
}

#[inline]
fn y_to_decay_rate(y: f32, rect: Rect) -> f32 {
    let norm = (((rect.bottom() - y) / rect.height().max(1.0) - 0.125) / 0.75).clamp(0.0, 1.0);
    (-2.0 + norm * 4.0).exp2().clamp(0.25, 4.0)
}

fn draw_reverb_grid(painter: &egui::Painter, rect: Rect, mode: ReverbCurveEditMode) {
    let grid_color = Color32::from_rgba_unmultiplied(128, 136, 150, 38);
    let zero_color = Color32::from_rgba_unmultiplied(180, 190, 210, 90);
    let label_color = Theme::text_dim();

    for (freq, label) in [
        (20.0, "20"),
        (50.0, "50"),
        (100.0, "100"),
        (200.0, "200"),
        (500.0, "500"),
        (1_000.0, "1k"),
        (2_000.0, "2k"),
        (5_000.0, "5k"),
        (10_000.0, "10k"),
        (20_000.0, "20k"),
    ] {
        let x = freq_to_x(freq, rect);
        painter.line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            Stroke::new(1.0_f32, grid_color),
        );
        if freq > 20.0 && freq < 20_000.0 {
            painter.text(
                Pos2::new(x + 2.0, rect.bottom() - 4.0),
                egui::Align2::LEFT_BOTTOM,
                label,
                egui::FontId::proportional(10.0),
                label_color,
            );
        }
    }

    match mode {
        ReverbCurveEditMode::DecayRate => {
            for (rate, label) in [
                (4.0_f32, "4.0x"),
                (2.0, "2.0x"),
                (1.0, "1.0x"),
                (0.5, "0.5x"),
                (0.25, "0.25x"),
            ] {
                let y = decay_rate_to_y(rate, rect);
                let stroke = if (rate - 1.0).abs() < 0.01 {
                    Stroke::new(1.2_f32, zero_color)
                } else {
                    Stroke::new(1.0_f32, grid_color)
                };
                painter.line_segment(
                    [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                    stroke,
                );
                painter.text(
                    Pos2::new(rect.left() + 4.0, y - 2.0),
                    egui::Align2::LEFT_BOTTOM,
                    label,
                    egui::FontId::proportional(10.0),
                    label_color,
                );
            }
        }
        ReverbCurveEditMode::PostEq => {
            for db in [-18.0_f32, -12.0, -6.0, 0.0, 6.0, 12.0, 18.0] {
                let y = db_to_y(db, rect);
                let stroke = if db == 0.0 {
                    Stroke::new(1.2_f32, zero_color)
                } else {
                    Stroke::new(1.0_f32, grid_color)
                };
                painter.line_segment(
                    [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                    stroke,
                );
                if db != 0.0 {
                    painter.text(
                        Pos2::new(rect.left() + 4.0, y - 2.0),
                        egui::Align2::LEFT_BOTTOM,
                        format!("{db:+.0}"),
                        egui::FontId::proportional(10.0),
                        label_color,
                    );
                }
            }
        }
    }
}

fn interact_and_draw_reverb_display(
    ui: &egui::Ui,
    rect: Rect,
    response: &egui::Response,
    reverb: &mut crate::cue::ReverbSettings,
    _defaults: &crate::cue::ReverbSettings,
    state: &mut CueInsertUiState,
) -> bool {
    let mut changed = false;
    let active_mode = state.reverb_curve_mode;
    let handle_radius = 20.0_f32;

    if response.drag_started() {
        if let Some(pointer) = response.interact_pointer_pos() {
            match active_mode {
                ReverbCurveEditMode::DecayRate => {
                    if let Some(hit_id) = find_nearest_decay_node_handle(
                        &reverb.decay_nodes,
                        rect,
                        pointer,
                        handle_radius,
                    ) {
                        let handle = ReverbDragHandle::DecayNode(hit_id);
                        state.dragging_reverb_handle = Some(handle);
                        state.selected_reverb_node = Some(handle);
                    }
                }
                ReverbCurveEditMode::PostEq => {
                    if let Some(hit_id) =
                        find_nearest_band_handle(&reverb.post_eq, rect, pointer, handle_radius)
                    {
                        let handle = ReverbDragHandle::PostEqBand(hit_id);
                        state.dragging_reverb_handle = Some(handle);
                        state.selected_reverb_node = Some(handle);
                    }
                }
            }
        }
    }

    if response.dragged() {
        if let (Some(handle), Some(pointer)) = (
            state.dragging_reverb_handle,
            response.interact_pointer_pos(),
        ) {
            let raw_freq = x_to_freq(pointer.x, rect);
            match handle {
                ReverbDragHandle::DecayNode(node_id) => {
                    if let Some(idx) = reverb.decay_nodes.iter().position(|n| n.id == node_id) {
                        let clamped_freq =
                            clamp_decay_freq_preserving_outermost(reverb, idx, raw_freq);
                        let ftype = reverb.decay_nodes[idx].filter_type;
                        reverb.decay_nodes[idx].freq_hz = clamped_freq;
                        reverb.decay_nodes[idx].enabled = true;
                        if ftype.uses_gain() {
                            reverb.decay_nodes[idx].rate = y_to_decay_rate(pointer.y, rect);
                        } else {
                            let delta_y = ui.input(|i| i.pointer.delta().y);
                            let q_factor = (1.0 - delta_y * 0.01).clamp(0.85, 1.15);
                            reverb.decay_nodes[idx].q = (reverb.decay_nodes[idx].q * q_factor)
                                .clamp(crate::cue::MIN_DECAY_NODE_Q, crate::cue::MAX_DECAY_NODE_Q);
                        }
                        reverb.normalize();
                        changed = true;
                    }
                }
                ReverbDragHandle::PostEqBand(band_id) => {
                    if let Some(idx) = reverb.post_eq.bands.iter().position(|b| b.id == band_id) {
                        let clamped_freq =
                            clamp_freq_preserving_outermost(&reverb.post_eq, idx, raw_freq);
                        let ftype = reverb.post_eq.bands[idx].filter_type;
                        reverb.post_eq.bands[idx].freq_hz = clamped_freq;
                        reverb.post_eq.bands[idx].enabled = true;
                        if ftype.uses_gain() {
                            reverb.post_eq.bands[idx].gain_db = y_to_db(pointer.y, rect);
                        } else {
                            let delta_y = ui.input(|i| i.pointer.delta().y);
                            let q_factor = (1.0 - delta_y * 0.01).clamp(0.85, 1.15);
                            reverb.post_eq.bands[idx].q = (reverb.post_eq.bands[idx].q * q_factor)
                                .clamp(ParametricEqSettings::MIN_Q, ParametricEqSettings::MAX_Q);
                        }
                        reverb.post_eq.normalize();
                        changed = true;
                    }
                }
            }
        }
    }

    if response.drag_stopped() {
        state.dragging_reverb_handle = None;
    }

    if response.clicked() {
        if let Some(pointer) = response.interact_pointer_pos() {
            match active_mode {
                ReverbCurveEditMode::DecayRate => {
                    if let Some(hit_id) = find_nearest_decay_node_handle(
                        &reverb.decay_nodes,
                        rect,
                        pointer,
                        handle_radius,
                    ) {
                        state.selected_reverb_node = Some(ReverbDragHandle::DecayNode(hit_id));
                    }
                }
                ReverbCurveEditMode::PostEq => {
                    if let Some(hit_id) =
                        find_nearest_band_handle(&reverb.post_eq, rect, pointer, handle_radius)
                    {
                        state.selected_reverb_node = Some(ReverbDragHandle::PostEqBand(hit_id));
                    }
                }
            }
        }
    }

    if response.secondary_clicked() {
        if let Some(pointer) = response.interact_pointer_pos() {
            match active_mode {
                ReverbCurveEditMode::DecayRate => {
                    if let Some(hit_id) = find_nearest_decay_node_handle(
                        &reverb.decay_nodes,
                        rect,
                        pointer,
                        handle_radius,
                    ) {
                        reverb.decay_nodes.retain(|n| n.id != hit_id);
                        reverb.normalize();
                        if state.selected_reverb_node == Some(ReverbDragHandle::DecayNode(hit_id)) {
                            state.selected_reverb_node = reverb
                                .decay_nodes
                                .first()
                                .map(|n| ReverbDragHandle::DecayNode(n.id));
                        }
                        changed = true;
                    }
                }
                ReverbCurveEditMode::PostEq => {
                    if let Some(hit_id) =
                        find_nearest_band_handle(&reverb.post_eq, rect, pointer, handle_radius)
                    {
                        reverb.post_eq.bands.retain(|b| b.id != hit_id);
                        reverb.post_eq.normalize();
                        if state.selected_reverb_node == Some(ReverbDragHandle::PostEqBand(hit_id))
                        {
                            state.selected_reverb_node = reverb
                                .post_eq
                                .bands
                                .first()
                                .map(|b| ReverbDragHandle::PostEqBand(b.id));
                        }
                        changed = true;
                    }
                }
            }
        }
    }

    if response.double_clicked() {
        if let Some(pointer) = response.interact_pointer_pos() {
            match active_mode {
                ReverbCurveEditMode::DecayRate => {
                    if let Some(hit_id) = find_nearest_decay_node_handle(
                        &reverb.decay_nodes,
                        rect,
                        pointer,
                        handle_radius,
                    ) {
                        if let Some(node) = reverb.decay_nodes.iter_mut().find(|n| n.id == hit_id) {
                            node.rate = 1.0;
                            node.q = 1.0;
                            changed = true;
                        }
                    } else if reverb.decay_nodes.len() < crate::cue::MAX_REVERB_DECAY_NODES {
                        let raw_freq = x_to_freq(pointer.x, rect);
                        let freq =
                            clamp_decay_interior_against_edge_filters(reverb, None, raw_freq);
                        let rate = y_to_decay_rate(pointer.y, rect);
                        let new_id = reverb.next_decay_node_id();
                        reverb
                            .decay_nodes
                            .push(crate::cue::ReverbDecayNode::new(new_id, freq, rate));
                        reverb.normalize();
                        state.selected_reverb_node = Some(ReverbDragHandle::DecayNode(new_id));
                        changed = true;
                    }
                }
                ReverbCurveEditMode::PostEq => {
                    if let Some(hit_id) =
                        find_nearest_band_handle(&reverb.post_eq, rect, pointer, handle_radius)
                    {
                        if let Some(band) = reverb.post_eq.bands.iter_mut().find(|b| b.id == hit_id)
                        {
                            band.gain_db = 0.0;
                            band.q = 1.0;
                            changed = true;
                        }
                    } else if reverb.post_eq.bands.len() < crate::cue::MAX_REVERB_POST_EQ_BANDS {
                        let raw_freq = x_to_freq(pointer.x, rect);
                        let freq =
                            clamp_interior_against_edge_filters(&reverb.post_eq, None, raw_freq);
                        let gain = y_to_db(pointer.y, rect);
                        let new_id = reverb.post_eq.next_band_id();
                        reverb.post_eq.bands.push(EqBand::new(
                            new_id,
                            EqFilterType::Bell,
                            freq,
                            gain,
                            1.0,
                        ));
                        reverb.post_eq.normalize();
                        state.selected_reverb_node = Some(ReverbDragHandle::PostEqBand(new_id));
                        changed = true;
                    }
                }
            }
        }
    }

    // Mouse wheel adjusts Q on hovered/selected node for both Decay Rate EQ and Post-EQ
    if response.hovered() {
        let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll_y.abs() > 0.1 {
            let mult = if scroll_y > 0.0 { 1.08 } else { 1.0 / 1.08 };
            match active_mode {
                ReverbCurveEditMode::DecayRate => {
                    let hover_hit = ui.input(|i| i.pointer.hover_pos()).and_then(|pos| {
                        find_nearest_decay_node_handle(&reverb.decay_nodes, rect, pos, 22.0)
                    });
                    let selected_id = match state.selected_reverb_node {
                        Some(ReverbDragHandle::DecayNode(id)) => Some(id),
                        _ => None,
                    };
                    if let Some(nid) = hover_hit.or(selected_id) {
                        if let Some(node) = reverb.decay_nodes.iter_mut().find(|n| n.id == nid) {
                            node.q = (node.q * mult)
                                .clamp(crate::cue::MIN_DECAY_NODE_Q, crate::cue::MAX_DECAY_NODE_Q);
                            state.selected_reverb_node = Some(ReverbDragHandle::DecayNode(nid));
                            changed = true;
                        }
                    }
                }
                ReverbCurveEditMode::PostEq => {
                    let hover_hit = ui
                        .input(|i| i.pointer.hover_pos())
                        .and_then(|pos| find_nearest_band_handle(&reverb.post_eq, rect, pos, 22.0));
                    let selected_id = match state.selected_reverb_node {
                        Some(ReverbDragHandle::PostEqBand(id)) => Some(id),
                        _ => None,
                    };
                    if let Some(bid) = hover_hit.or(selected_id) {
                        if let Some(band) = reverb.post_eq.bands.iter_mut().find(|b| b.id == bid) {
                            band.q = (band.q * mult)
                                .clamp(ParametricEqSettings::MIN_Q, ParametricEqSettings::MAX_Q);
                            state.selected_reverb_node = Some(ReverbDragHandle::PostEqBand(bid));
                            changed = true;
                        }
                    }
                }
            }
        }
    }

    let bg = Theme::bg_dark();
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, bg);

    // Live RTA overlay behind Reverb curves
    draw_rta_spectrum(&painter, rect, &state.rta);
    draw_reverb_grid(&painter, rect, active_mode);

    let decay_col = Theme::contrast_safe_graphic_color(Theme::accent(), bg);
    let post_eq_col = Theme::contrast_safe_graphic_color(Theme::accent2(), bg);

    let sample_steps = 112usize;
    let mut decay_pts = Vec::with_capacity(sample_steps);
    let mut post_eq_pts = Vec::with_capacity(sample_steps);
    for step in 0..sample_steps {
        let x = rect.left() + rect.width() * (step as f32 / (sample_steps - 1) as f32);
        let freq = x_to_freq(x, rect);
        let mul = reverb.decay_multiplier_at(freq);
        decay_pts.push(Pos2::new(x, decay_rate_to_y(mul, rect)));
        let eq_db = reverb.post_eq_magnitude_db_at(freq, 48_000.0);
        post_eq_pts.push(Pos2::new(x, db_to_y(eq_db, rect)));
    }

    // Draw inactive curve first in subdued alpha, then active curve prominently
    match active_mode {
        ReverbCurveEditMode::DecayRate => {
            let dim_peq = Color32::from_rgba_unmultiplied(
                post_eq_col.r(),
                post_eq_col.g(),
                post_eq_col.b(),
                105,
            );
            painter.add(egui::Shape::line(
                post_eq_pts,
                Stroke::new(1.3_f32, dim_peq),
            ));
            let fill =
                Color32::from_rgba_unmultiplied(decay_col.r(), decay_col.g(), decay_col.b(), 26);
            let baseline_y = decay_rate_to_y(1.0, rect);
            for w in decay_pts.windows(2) {
                let mesh_pts = vec![
                    w[0],
                    w[1],
                    Pos2::new(w[1].x, baseline_y),
                    Pos2::new(w[0].x, baseline_y),
                ];
                painter.add(egui::Shape::convex_polygon(mesh_pts, fill, Stroke::NONE));
            }
            painter.add(egui::Shape::line(
                decay_pts,
                Stroke::new(2.2_f32, decay_col),
            ));
        }
        ReverbCurveEditMode::PostEq => {
            let dim_dec =
                Color32::from_rgba_unmultiplied(decay_col.r(), decay_col.g(), decay_col.b(), 105);
            painter.add(egui::Shape::line(decay_pts, Stroke::new(1.3_f32, dim_dec)));
            let fill = Color32::from_rgba_unmultiplied(
                post_eq_col.r(),
                post_eq_col.g(),
                post_eq_col.b(),
                26,
            );
            let baseline_y = db_to_y(0.0, rect);
            for w in post_eq_pts.windows(2) {
                let mesh_pts = vec![
                    w[0],
                    w[1],
                    Pos2::new(w[1].x, baseline_y),
                    Pos2::new(w[0].x, baseline_y),
                ];
                painter.add(egui::Shape::convex_polygon(mesh_pts, fill, Stroke::NONE));
            }
            painter.add(egui::Shape::line(
                post_eq_pts,
                Stroke::new(2.2_f32, post_eq_col),
            ));
        }
    }

    // Draw interactive handles for the active curve mode
    let hover_pos = response.hover_pos();
    match active_mode {
        ReverbCurveEditMode::DecayRate => {
            for (idx, node) in reverb.decay_nodes.iter().enumerate() {
                let hy = decay_rate_to_y(
                    if node.filter_type.uses_gain() {
                        node.rate
                    } else {
                        1.0
                    },
                    rect,
                );
                let center = Pos2::new(freq_to_x(node.freq_hz, rect), hy);
                let is_sel =
                    state.selected_reverb_node == Some(ReverbDragHandle::DecayNode(node.id));
                let is_hov = hover_pos.is_some_and(|p| p.distance(center) <= handle_radius);
                let fill = if node.enabled {
                    decay_col
                } else {
                    Theme::button_bg()
                };
                if is_sel || is_hov {
                    painter.circle_stroke(
                        center,
                        10.5,
                        Stroke::new(1.4_f32, Color32::from_white_alpha(190)),
                    );
                }
                painter.circle_filled(center, if is_sel { 8.5 } else { 7.5 }, fill);
                painter.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    format!("{}", idx + 1),
                    egui::FontId::proportional(9.5),
                    Theme::contrasting_text_color(fill),
                );
            }
        }
        ReverbCurveEditMode::PostEq => {
            for (idx, band) in reverb.post_eq.bands.iter().enumerate() {
                let hy = if band.filter_type.uses_gain() {
                    db_to_y(band.gain_db, rect)
                } else {
                    db_to_y(0.0, rect)
                };
                let center = Pos2::new(freq_to_x(band.freq_hz, rect), hy);
                let is_sel =
                    state.selected_reverb_node == Some(ReverbDragHandle::PostEqBand(band.id));
                let is_hov = hover_pos.is_some_and(|p| p.distance(center) <= handle_radius);
                let fill = if band.enabled {
                    post_eq_col
                } else {
                    Theme::button_bg()
                };
                if is_sel || is_hov {
                    painter.circle_stroke(
                        center,
                        10.5,
                        Stroke::new(1.4_f32, Color32::from_white_alpha(190)),
                    );
                }
                painter.circle_filled(center, if is_sel { 8.5 } else { 7.5 }, fill);
                painter.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    format!("{}", idx + 1),
                    egui::FontId::proportional(9.5),
                    Theme::contrasting_text_color(fill),
                );
            }
        }
    }

    if reverb.freeze {
        painter.text(
            Pos2::new(rect.right() - 8.0, rect.top() + 8.0),
            egui::Align2::RIGHT_TOP,
            "FREEZE",
            egui::FontId::proportional(Theme::scaled_font_size(10.0)),
            post_eq_col,
        );
    }

    painter.rect_stroke(
        rect,
        6.0,
        Stroke::new(1.0_f32, Theme::border()),
        egui::StrokeKind::Inside,
    );

    changed
}

fn suppressor_preset_apply(sup: &mut ResonanceSuppressorSettings, preset_idx: usize) {
    let saved_channels = sup.channel_participation.clone();
    let mut next = match preset_idx {
        // 1: Vocal Harshness
        1 => ResonanceSuppressorSettings {
            mode: SuppressorMode::Soft,
            quality: SuppressorQuality::Normal,
            oversampling: LimOversampling::X2,
            depth: 4.5,
            sharpness: 5.5,
            selectivity: 4.5,
            attack_ms: 4.0,
            release_ms: 70.0,
            bands: vec![
                SuppressorBand::new(1, EqFilterType::Hpf, 200.0, 0.0, 1.5),
                SuppressorBand::new(2, EqFilterType::Bell, 3_200.0, 8.0, 1.2),
                SuppressorBand::new(3, EqFilterType::HighShelf, 6_500.0, 4.5, 0.9),
            ],
            ..ResonanceSuppressorSettings::default()
        },
        // 2: De-Esser Clean
        2 => ResonanceSuppressorSettings {
            mode: SuppressorMode::Hard,
            quality: SuppressorQuality::Normal,
            oversampling: LimOversampling::X2,
            depth: 5.5,
            sharpness: 6.0,
            selectivity: 5.0,
            attack_ms: 0.8,
            release_ms: 35.0,
            bands: vec![
                SuppressorBand::new(1, EqFilterType::Hpf, 3_800.0, 0.0, 2.2),
                SuppressorBand::new(2, EqFilterType::Bell, 6_800.0, 10.0, 1.4),
            ],
            ..ResonanceSuppressorSettings::default()
        },
        // 3: Harsh Cymbals / OH
        3 => ResonanceSuppressorSettings {
            mode: SuppressorMode::Soft,
            quality: SuppressorQuality::High,
            oversampling: LimOversampling::X2,
            depth: 4.0,
            sharpness: 6.8,
            selectivity: 5.2,
            attack_ms: 2.0,
            release_ms: 60.0,
            bands: vec![
                SuppressorBand::new(1, EqFilterType::Hpf, 1_500.0, 0.0, 1.2),
                SuppressorBand::new(2, EqFilterType::HighShelf, 5_000.0, 7.5, 0.8),
            ],
            ..ResonanceSuppressorSettings::default()
        },
        // 4: Mud & Boxiness
        4 => ResonanceSuppressorSettings {
            mode: SuppressorMode::Soft,
            quality: SuppressorQuality::High,
            oversampling: LimOversampling::Off,
            depth: 4.2,
            sharpness: 3.5,
            selectivity: 4.0,
            attack_ms: 12.0,
            release_ms: 140.0,
            bands: vec![
                SuppressorBand::new(1, EqFilterType::Bell, 320.0, 8.5, 1.0),
                SuppressorBand::new(2, EqFilterType::Lpf, 1_400.0, 0.0, 1.4),
            ],
            ..ResonanceSuppressorSettings::default()
        },
        // 5: Full Mix Tame
        5 => ResonanceSuppressorSettings {
            mode: SuppressorMode::Soft,
            quality: SuppressorQuality::Normal,
            oversampling: LimOversampling::X2,
            depth: 2.6,
            sharpness: 4.5,
            selectivity: 6.0,
            attack_ms: 6.0,
            release_ms: 95.0,
            bands: vec![
                SuppressorBand::new(1, EqFilterType::Hpf, 110.0, 0.0, 1.2),
                SuppressorBand::new(2, EqFilterType::HighShelf, 3_500.0, 4.0, 0.8),
            ],
            ..ResonanceSuppressorSettings::default()
        },
        // 6: Side Clarity
        6 => ResonanceSuppressorSettings {
            mode: SuppressorMode::Soft,
            quality: SuppressorQuality::Normal,
            oversampling: LimOversampling::X2,
            depth: 4.0,
            sharpness: 5.0,
            selectivity: 4.5,
            attack_ms: 5.0,
            release_ms: 90.0,
            link_mode: SuppressorLinkMode::MidSide,
            ms_balance: 0.75,
            bands: vec![SuppressorBand::new(1, EqFilterType::Hpf, 220.0, 0.0, 1.3)],
            ..ResonanceSuppressorSettings::default()
        },
        // 0: Default
        _ => ResonanceSuppressorSettings::default(),
    };
    next.channel_participation = saved_channels;
    next.normalize();
    *sup = next;
}

fn pick_free_suppressor_frequency(bands: &[SuppressorBand]) -> f32 {
    for candidate in [
        2_500.0_f32,
        600.0,
        5_500.0,
        220.0,
        8_500.0,
        1_100.0,
        12_000.0,
        90.0,
    ] {
        if bands
            .iter()
            .all(|b| (b.freq_hz / candidate).log2().abs() > 0.35)
        {
            return candidate;
        }
    }
    2_500.0
}

#[inline]
fn clamp_suppressor_freq_preserving_outermost(
    sup: &ResonanceSuppressorSettings,
    idx: usize,
    raw_freq: f32,
) -> f32 {
    let mut freq = raw_freq.clamp(20.0, 20_000.0);
    let band_count = sup.bands.len();
    if band_count >= 2 && idx < band_count {
        match sup.bands[idx].filter_type {
            EqFilterType::Hpf => {
                let next_f = sup.bands[1].freq_hz;
                freq = freq.min((next_f * 0.96).max(20.0));
            }
            EqFilterType::Lpf => {
                let prev_f = sup.bands[band_count - 2].freq_hz;
                freq = freq.max((prev_f * 1.04).min(20_000.0));
            }
            _ => {
                if sup.bands[0].filter_type == EqFilterType::Hpf {
                    freq = freq.max((sup.bands[0].freq_hz * 1.04).min(20_000.0));
                }
                if sup.bands[band_count - 1].filter_type == EqFilterType::Lpf {
                    freq = freq.min((sup.bands[band_count - 1].freq_hz * 0.96).max(20.0));
                }
            }
        }
    }
    freq.clamp(20.0, 20_000.0)
}

#[inline]
fn suppressor_sens_to_y(sens_db: f32, rect: Rect) -> f32 {
    let clamped = sens_db.clamp(-24.0, 24.0);
    let t = (clamped + 24.0) / 48.0;
    rect.bottom() - (0.10 + t * 0.80) * rect.height()
}

#[inline]
fn y_to_suppressor_sens(y: f32, rect: Rect) -> f32 {
    let norm = (((rect.bottom() - y) / rect.height().max(1.0) - 0.10) / 0.80).clamp(0.0, 1.0);
    (-24.0 + norm * 48.0).clamp(-24.0, 24.0)
}

#[inline]
fn suppressor_cut_to_y(cut_db: f32, rect: Rect) -> f32 {
    let t = (cut_db.clamp(0.0, 30.0) / 30.0).clamp(0.0, 1.0);
    rect.top() + 2.0 + t * (rect.height() * 0.72)
}

fn find_nearest_suppressor_band_handle(
    bands: &[SuppressorBand],
    rect: Rect,
    pointer: Pos2,
    radius: f32,
) -> Option<u64> {
    let mut best: Option<(u64, f32)> = None;
    for band in bands {
        let y = if band.filter_type.uses_gain() {
            suppressor_sens_to_y(band.sensitivity_db, rect)
        } else {
            suppressor_sens_to_y(0.0, rect)
        };
        let pos = Pos2::new(freq_to_x(band.freq_hz, rect), y);
        let dist = pointer.distance(pos);
        if dist <= radius && best.is_none_or(|(_, d)| dist < d) {
            best = Some((band.id, dist));
        }
    }
    best.map(|(id, _)| id)
}

fn show_resonance_suppressor_window(
    ctx: &egui::Context,
    target: EqWindowTarget,
    title_label: &str,
    channel_count_hint: usize,
    slot: &mut CueInsertSlot,
    state: &mut CueInsertUiState,
) -> bool {
    let CueInsertEffect::ResonanceSuppressor(sup) = &mut slot.effect else {
        return false;
    };
    sup.normalize();

    let defaults = ResonanceSuppressorSettings::default();
    let mut open = true;
    let mut changed = false;

    let win_resp = egui::Window::new(format!("Resonance Suppressor — {title_label}"))
        .id(egui::Id::new(("parametric_eq_window", target)))
        .open(&mut open)
        .interactable(true)
        .resizable(true)
        .collapsible(false)
        .default_size(Vec2::new(820.0, 560.0))
        .min_size(Vec2::new(680.0, 470.0))
        .show(ctx, |ui| {
            ui.interact(
                ui.max_rect(),
                ui.id().with("suppressor_window_bg_blocker"),
                Sense::click_and_drag(),
            );

            // Top bar: Presets, Soft/Hard, Delta, Bypass, Reset, Live FFT, + Add Band
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("suppressor_preset_combo")
                    .selected_text("Presets")
                    .width(98.0)
                    .show_ui(ui, |ui| {
                        for (idx, name) in [
                            (0usize, "Default"),
                            (1, "Vocal Harshness"),
                            (2, "De-Esser Clean"),
                            (3, "Harsh Cymbals / OH"),
                            (4, "Mud & Boxiness"),
                            (5, "Full Mix Tame"),
                            (6, "Side Clarity"),
                        ] {
                            if ui.selectable_label(false, name).clicked() {
                                suppressor_preset_apply(sup, idx);
                                state.selected_suppressor_band = sup.bands.first().map(|b| b.id);
                                changed = true;
                            }
                        }
                    });

                for m in SuppressorMode::ALL {
                    let active = sup.mode == m;
                    let fill = if active { Theme::accent() } else { Theme::button_bg() };
                    let txt = if active {
                        Theme::contrasting_text_color(fill)
                    } else {
                        Theme::text()
                    };
                    if ui
                        .add(egui::Button::new(egui::RichText::new(m.label()).color(txt)).fill(fill))
                        .on_hover_text(if m == SuppressorMode::Soft {
                            "Soft: gentle, transparent suppression curve"
                        } else {
                            "Hard: steeper surgical suppression on narrow spikes"
                        })
                        .clicked()
                    {
                        sup.mode = m;
                        changed = true;
                    }
                }

                let delta_bg = if sup.delta {
                    Theme::accent2()
                } else {
                    Theme::button_bg()
                };
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("Delta").color(if sup.delta {
                            Theme::contrasting_text_color(delta_bg)
                        } else {
                            Theme::text()
                        }))
                        .fill(delta_bg),
                    )
                    .on_hover_text("Audition only the removed resonances (time-aligned difference)")
                    .clicked()
                {
                    sup.delta = !sup.delta;
                    changed = true;
                }

                let byp_bg = if slot.bypass {
                    Theme::warning_text()
                } else {
                    Theme::button_bg()
                };
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(if slot.bypass { "Bypassed" } else { "Bypass" })
                                .color(if slot.bypass {
                                    Theme::contrasting_text_color(byp_bg)
                                } else {
                                    Theme::text()
                                }),
                        )
                        .fill(byp_bg),
                    )
                    .clicked()
                {
                    slot.bypass = !slot.bypass;
                    changed = true;
                }

                if ui.button("Reset").clicked() {
                    *sup = ResonanceSuppressorSettings::default();
                    state.selected_suppressor_band = None;
                    state.dragging_suppressor_band = None;
                    changed = true;
                }

                let fft_bg = if state.suppressor_live_fft {
                    Theme::accent()
                } else {
                    Theme::button_bg()
                };
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("Live FFT").color(if state.suppressor_live_fft {
                                Theme::contrasting_text_color(fft_bg)
                            } else {
                                Theme::text()
                            }),
                        )
                        .fill(fft_bg),
                    )
                    .on_hover_text("Show incoming FFT spectrum and real-time suppression trace")
                    .clicked()
                {
                    state.suppressor_live_fft = !state.suppressor_live_fft;
                }

                let can_add = sup.bands.len() < crate::cue::MAX_SUPPRESSOR_BANDS;
                if ui
                    .add_enabled(can_add, egui::Button::new("+ Add Band").small())
                    .on_hover_text("Add a frequency weighting node (or double-click graph)")
                    .clicked()
                {
                    let new_freq = pick_free_suppressor_frequency(&sup.bands);
                    let new_id = sup.next_band_id();
                    sup.bands.push(SuppressorBand::new(
                        new_id,
                        EqFilterType::Bell,
                        new_freq,
                        0.0,
                        1.0,
                    ));
                    sup.normalize();
                    state.selected_suppressor_band = Some(new_id);
                    changed = true;
                }
            });

            ui.add_space(2.0);
            // Fixed-height selected weighting band row so selection changes never resize the window.
            let strip_h = (ui.spacing().interact_size.y + 10.0).max(30.0);
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), strip_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_size(Vec2::new(ui.available_width(), strip_h));
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.spacing_mut().button_padding = Vec2::new(6.0, 2.0);
                    let idx_opt = state
                        .selected_suppressor_band
                        .and_then(|sid| sup.bands.iter().position(|b| b.id == sid))
                        .or_else(|| (!sup.bands.is_empty()).then_some(0));
                    if let Some(idx) = idx_opt {
                        let bid = sup.bands[idx].id;
                        state.selected_suppressor_band = Some(bid);
                        ui.label(
                            egui::RichText::new(format!("Band #{}", idx + 1))
                                .strong()
                                .color(Theme::text()),
                        );
                        if ui.checkbox(&mut sup.bands[idx].enabled, "On").changed() {
                            changed = true;
                        }
                        ui.separator();

                        let can_hpf = sup.can_band_be_hpf(idx);
                        let can_lpf = sup.can_band_be_lpf(idx);
                        for filter_type in [
                            EqFilterType::Hpf,
                            EqFilterType::LowShelf,
                            EqFilterType::Bell,
                            EqFilterType::HighShelf,
                            EqFilterType::Lpf,
                        ] {
                            let allowed = match filter_type {
                                EqFilterType::Hpf => can_hpf,
                                EqFilterType::Lpf => can_lpf,
                                _ => true,
                            };
                            let active = sup.bands[idx].filter_type == filter_type;
                            let text = match filter_type {
                                EqFilterType::Hpf => "LowCut",
                                EqFilterType::Lpf => "HighCut",
                                EqFilterType::LowShelf => "LoSh",
                                EqFilterType::HighShelf => "HiSh",
                                _ => filter_type.label(),
                            };
                            let btn = egui::Button::new(text).fill(if active {
                                Theme::accent()
                            } else {
                                Theme::button_bg()
                            });
                            let resp = ui.add_enabled(allowed, btn);
                            let resp = match filter_type {
                                EqFilterType::Hpf if !allowed => resp.on_disabled_hover_text(
                                    "Low Cut is available only on the lowest-frequency band",
                                ),
                                EqFilterType::Lpf if !allowed => resp.on_disabled_hover_text(
                                    "High Cut is available only on the highest-frequency band",
                                ),
                                _ => resp,
                            };
                            if resp.clicked() {
                                sup.bands[idx].filter_type = filter_type;
                                if !filter_type.uses_gain() {
                                    sup.bands[idx].sensitivity_db = 0.0;
                                }
                                sup.normalize();
                                changed = true;
                            }
                        }

                        ui.separator();
                        ui.label("Freq:");
                        let mut freq = sup.bands[idx].freq_hz;
                        if ui
                            .add(
                                egui::DragValue::new(&mut freq)
                                    .range(20.0..=20_000.0)
                                    .speed(1.0)
                                    .suffix(" Hz")
                                    .max_decimals(0),
                            )
                            .changed()
                        {
                            sup.bands[idx].freq_hz =
                                clamp_suppressor_freq_preserving_outermost(sup, idx, freq);
                            sup.normalize();
                            changed = true;
                        }
                        let uses_gain = sup.bands[idx].filter_type.uses_gain();
                        ui.label("Sens:");
                        if ui
                            .add_enabled(
                                uses_gain,
                                egui::DragValue::new(&mut sup.bands[idx].sensitivity_db)
                                    .range(
                                        crate::cue::MIN_SUPPRESSOR_SENSITIVITY_DB
                                            ..=crate::cue::MAX_SUPPRESSOR_SENSITIVITY_DB,
                                    )
                                    .speed(0.1)
                                    .suffix(" dB")
                                    .max_decimals(1),
                            )
                            .changed()
                        {
                            sup.normalize();
                            changed = true;
                        }
                        ui.label("Q:");
                        if ui
                            .add(
                                egui::DragValue::new(&mut sup.bands[idx].q)
                                    .range(
                                        crate::cue::MIN_SUPPRESSOR_BAND_Q
                                            ..=crate::cue::MAX_SUPPRESSOR_BAND_Q,
                                    )
                                    .speed(0.02)
                                    .max_decimals(2),
                            )
                            .changed()
                        {
                            sup.normalize();
                            changed = true;
                        }
                        if ui.button("Del").clicked() {
                            sup.bands.retain(|b| b.id != bid);
                            sup.normalize();
                            state.selected_suppressor_band = sup.bands.first().map(|b| b.id);
                            changed = true;
                        }
                    } else {
                        ui.label(
                            egui::RichText::new(
                                "Double-click graph or '+ Add Band' to weight sensitivity (right-click node to delete).",
                            )
                            .small()
                            .color(Theme::text_dim()),
                        );
                    }
                },
            );

            ui.add_space(4.0);

            // Tier 1: Live FFT + Real-Time Suppression Curve + Interactive Weighting Graph + IN/GR/OUT Meters
            let canvas_height = 200.0_f32;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let meter_reserve = 116.0_f32;
                let graph_w = (ui.available_width() - meter_reserve).max(240.0);
                let (rect, response) = ui.allocate_exact_size(
                    Vec2::new(graph_w, canvas_height),
                    Sense::click_and_drag(),
                );
                changed |= interact_and_draw_suppressor_display(ui, rect, &response, sup, state);

                let meter_h = (canvas_height - 18.0).max(80.0);
                draw_level_meter_bar(ui, "IN", state.dynamics.input_peak_db, false, meter_h);
                draw_level_meter_bar(ui, "GR", state.dynamics.gr_db, true, meter_h);
                draw_level_meter_bar(ui, "OUT", state.dynamics.output_peak_db, false, meter_h);
            });

            ui.add_space(6.0);

            // Tier 2: Compact Framed 2-Column Controls
            ui.columns(2, |cols| {
                for col in cols.iter_mut() {
                    col.spacing_mut().slider_width = 86.0;
                }

                // Column 1: Detection & Response
                cols[0].group(|ui| {
                    ui.label(
                        egui::RichText::new("Detection & Response")
                            .small()
                            .strong()
                            .color(Theme::text()),
                    );
                    changed |= dynamics_param_slider(
                        ui,
                        "Depth",
                        &mut sup.depth,
                        0.0..=10.0,
                        defaults.depth,
                        "",
                        false,
                    );
                    changed |= dynamics_param_slider(
                        ui,
                        "Sharpness",
                        &mut sup.sharpness,
                        0.0..=10.0,
                        defaults.sharpness,
                        "",
                        false,
                    );
                    changed |= dynamics_param_slider(
                        ui,
                        "Selectivity",
                        &mut sup.selectivity,
                        0.0..=10.0,
                        defaults.selectivity,
                        "",
                        false,
                    );
                    changed |= dynamics_param_slider(
                        ui,
                        "Attack",
                        &mut sup.attack_ms,
                        0.1..=200.0,
                        defaults.attack_ms,
                        " ms",
                        true,
                    );
                    changed |= dynamics_param_slider(
                        ui,
                        "Release",
                        &mut sup.release_ms,
                        5.0..=1_000.0,
                        defaults.release_ms,
                        " ms",
                        true,
                    );
                });

                // Column 2: Quality, Routing & Output
                cols[1].group(|ui| {
                    ui.label(
                        egui::RichText::new("Quality, Routing & Output")
                            .small()
                            .strong()
                            .color(Theme::text()),
                    );
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Quality").small().color(Theme::text_dim()));
                        egui::ComboBox::from_id_salt("suppressor_quality_combo")
                            .selected_text(sup.quality.label())
                            .width(96.0)
                            .show_ui(ui, |ui| {
                                for q in SuppressorQuality::ALL {
                                    if ui.selectable_label(sup.quality == q, q.label()).clicked() {
                                        sup.quality = q;
                                        changed = true;
                                    }
                                }
                            });
                        ui.label(egui::RichText::new("OS").small().color(Theme::text_dim()));
                        for os in LimOversampling::ALL {
                            let active = sup.oversampling == os;
                            let fill = if active { Theme::accent() } else { Theme::button_bg() };
                            let txt = if active {
                                Theme::contrasting_text_color(fill)
                            } else {
                                Theme::text()
                            };
                            if ui
                                .add(
                                    egui::Button::new(egui::RichText::new(os.label()).small().color(txt))
                                        .fill(fill),
                                )
                                .on_hover_text("STFT temporal overlap factor (1x=50%, 2x=75%, 4x=87.5%)")
                                .clicked()
                            {
                                sup.oversampling = os;
                                changed = true;
                            }
                        }
                    });

                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Link").small().color(Theme::text_dim()));
                        for link in SuppressorLinkMode::ALL {
                            let active = sup.link_mode == link;
                            let fill = if active { Theme::accent() } else { Theme::button_bg() };
                            let txt = if active {
                                Theme::contrasting_text_color(fill)
                            } else {
                                Theme::text()
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(link.label()).small().color(txt),
                                    )
                                    .fill(fill),
                                )
                                .clicked()
                            {
                                sup.link_mode = link;
                                changed = true;
                            }
                        }
                    });

                    // Always render M/S Balance row (disabled outside Mid/Side) so window height stays fixed.
                    let ms_enabled = sup.link_mode == SuppressorLinkMode::MidSide;
                    ui.add_enabled_ui(ms_enabled, |ui| {
                        let mut bal_pct = sup.ms_balance * 100.0;
                        if dynamics_param_slider(
                            ui,
                            "M/S Bal",
                            &mut bal_pct,
                            -100.0..=100.0,
                            defaults.ms_balance * 100.0,
                            "%",
                            false,
                        ) {
                            sup.ms_balance = (bal_pct / 100.0).clamp(-1.0, 1.0);
                            changed = true;
                        }
                    });

                    changed |= dynamics_param_slider(
                        ui,
                        "Trim",
                        &mut sup.trim_db,
                        -24.0..=24.0,
                        defaults.trim_db,
                        " dB",
                        false,
                    );
                    let mut mix_pct = sup.mix * 100.0;
                    if dynamics_param_slider(
                        ui,
                        "Mix",
                        &mut mix_pct,
                        0.0..=100.0,
                        defaults.mix * 100.0,
                        "%",
                        false,
                    ) {
                        sup.mix = (mix_pct / 100.0).clamp(0.0, 1.0);
                        changed = true;
                    }

                    let ch_total = channel_count_hint
                        .max(sup.channel_participation.len())
                        .clamp(1, crate::cue::MAX_SPATIAL_PARTICIPATION_CHANNELS);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Channels").small().color(Theme::text_dim()));
                        if ui
                            .small_button("All")
                            .on_hover_text("Enable Resonance Suppressor on every channel")
                            .clicked()
                        {
                            sup.channel_participation.clear();
                            changed = true;
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        for ch in 0..ch_total {
                            let active = sup.channel_weight(ch) > 0.5;
                            let bg = if active { Theme::accent() } else { Theme::button_bg() };
                            let txt_col = if active {
                                Theme::contrasting_text_color(bg)
                            } else {
                                Theme::text_dim()
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(format!("Ch {}", ch + 1))
                                            .small()
                                            .color(txt_col),
                                    )
                                    .fill(bg),
                                )
                                .clicked()
                            {
                                if sup.channel_participation.len() <= ch {
                                    sup.channel_participation.resize(ch + 1, 1.0);
                                }
                                sup.channel_participation[ch] = if active { 0.0 } else { 1.0 };
                                changed = true;
                            }
                        }
                    });
                });
            });
            sup.normalize();
        });

    if !open {
        state.open_eq_window = None;
        state.dynamics.reset();
        state.dragging_suppressor_band = None;
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), None::<Rect>));
    } else {
        let win_rect = win_resp.as_ref().map(|r| r.response.rect);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), win_rect));
    }

    changed
}

fn interact_and_draw_suppressor_display(
    ui: &egui::Ui,
    rect: Rect,
    response: &egui::Response,
    sup: &mut ResonanceSuppressorSettings,
    state: &mut CueInsertUiState,
) -> bool {
    let mut changed = false;
    let handle_radius = 20.0_f32;

    if response.drag_started() {
        if let Some(pointer) = response.interact_pointer_pos() {
            if let Some(hit_id) =
                find_nearest_suppressor_band_handle(&sup.bands, rect, pointer, handle_radius)
            {
                state.dragging_suppressor_band = Some(hit_id);
                state.selected_suppressor_band = Some(hit_id);
            }
        }
    }

    if response.dragged() {
        if let (Some(band_id), Some(pointer)) = (
            state.dragging_suppressor_band,
            response.interact_pointer_pos(),
        ) {
            if let Some(idx) = sup.bands.iter().position(|b| b.id == band_id) {
                let raw_freq = x_to_freq(pointer.x, rect);
                sup.bands[idx].freq_hz =
                    clamp_suppressor_freq_preserving_outermost(sup, idx, raw_freq);
                sup.bands[idx].enabled = true;
                let ftype = sup.bands[idx].filter_type;
                if ftype.uses_gain() {
                    sup.bands[idx].sensitivity_db = y_to_suppressor_sens(pointer.y, rect);
                } else {
                    let delta_y = ui.input(|i| i.pointer.delta().y);
                    let q_factor = (1.0 - delta_y * 0.01).clamp(0.85, 1.15);
                    sup.bands[idx].q = (sup.bands[idx].q * q_factor).clamp(
                        crate::cue::MIN_SUPPRESSOR_BAND_Q,
                        crate::cue::MAX_SUPPRESSOR_BAND_Q,
                    );
                }
                sup.normalize();
                changed = true;
            }
        }
    }

    if response.drag_stopped() {
        state.dragging_suppressor_band = None;
    }

    if response.clicked() {
        if let Some(pointer) = response.interact_pointer_pos() {
            if let Some(hit_id) =
                find_nearest_suppressor_band_handle(&sup.bands, rect, pointer, handle_radius)
            {
                state.selected_suppressor_band = Some(hit_id);
            }
        }
    }

    if response.double_clicked() && sup.bands.len() < crate::cue::MAX_SUPPRESSOR_BANDS {
        if let Some(pointer) = response.interact_pointer_pos() {
            let new_freq = x_to_freq(pointer.x, rect);
            let new_sens = y_to_suppressor_sens(pointer.y, rect);
            let new_id = sup.next_band_id();
            sup.bands.push(SuppressorBand::new(
                new_id,
                EqFilterType::Bell,
                new_freq,
                new_sens,
                1.0,
            ));
            sup.normalize();
            state.selected_suppressor_band = Some(new_id);
            changed = true;
        }
    }

    if response.secondary_clicked() {
        if let Some(pointer) = response.interact_pointer_pos() {
            if let Some(hit_id) =
                find_nearest_suppressor_band_handle(&sup.bands, rect, pointer, handle_radius)
            {
                sup.bands.retain(|b| b.id != hit_id);
                sup.normalize();
                if state.selected_suppressor_band == Some(hit_id) {
                    state.selected_suppressor_band = sup.bands.first().map(|b| b.id);
                }
                changed = true;
            }
        }
    }

    if response.hovered() {
        let scroll_y = ui.input(|i| i.raw_scroll_delta.y);
        if scroll_y.abs() > 0.1 {
            let pointer = response.hover_pos();
            let target_id = pointer
                .and_then(|p| {
                    find_nearest_suppressor_band_handle(&sup.bands, rect, p, handle_radius)
                })
                .or(state.selected_suppressor_band);
            if let Some(tid) = target_id {
                if let Some(band) = sup.bands.iter_mut().find(|b| b.id == tid) {
                    let step = if scroll_y > 0.0 { 1.1 } else { 1.0 / 1.1 };
                    band.q = (band.q * step).clamp(
                        crate::cue::MIN_SUPPRESSOR_BAND_Q,
                        crate::cue::MAX_SUPPRESSOR_BAND_Q,
                    );
                    sup.normalize();
                    state.selected_suppressor_band = Some(tid);
                    changed = true;
                }
            }
        }
    }

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, Theme::bg_dark());

    let grid_color = Color32::from_rgba_unmultiplied(128, 136, 150, 38);
    let zero_color = Color32::from_rgba_unmultiplied(180, 190, 210, 90);
    let label_color = Theme::text_dim();

    for (freq, label) in [
        (20.0, "20"),
        (50.0, "50"),
        (100.0, "100"),
        (200.0, "200"),
        (500.0, "500"),
        (1_000.0, "1k"),
        (2_000.0, "2k"),
        (5_000.0, "5k"),
        (10_000.0, "10k"),
        (20_000.0, "20k"),
    ] {
        let x = freq_to_x(freq, rect);
        painter.line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            Stroke::new(1.0_f32, grid_color),
        );
        if freq > 20.0 && freq < 20_000.0 {
            painter.text(
                Pos2::new(x + 2.0, rect.bottom() - 4.0),
                egui::Align2::LEFT_BOTTOM,
                label,
                egui::FontId::proportional(10.0),
                label_color,
            );
        }
    }
    for sens in [-18.0_f32, -12.0, -6.0, 0.0, 6.0, 12.0, 18.0] {
        let y = suppressor_sens_to_y(sens, rect);
        let stroke = if sens == 0.0 {
            Stroke::new(1.2_f32, zero_color)
        } else {
            Stroke::new(1.0_f32, grid_color)
        };
        painter.line_segment(
            [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
            stroke,
        );
        if sens != 0.0 {
            painter.text(
                Pos2::new(rect.left() + 4.0, y - 2.0),
                egui::Align2::LEFT_BOTTOM,
                format!("{sens:+.0}"),
                egui::FontId::proportional(10.0),
                label_color,
            );
        }
    }

    // 1. Live incoming FFT silhouette rising gently from bottom (-90 .. 0 dBFS)
    if state.suppressor_live_fft
        && state.dynamics.suppressor_input_bins.len() == SUPPRESSOR_SPECTRUM_BINS
    {
        let mut fft_pts = Vec::with_capacity(SUPPRESSOR_SPECTRUM_BINS);
        for (b, &db) in state.dynamics.suppressor_input_bins.iter().enumerate() {
            let (_, center_hz, _) = rta_bin_band_hz(b, SUPPRESSOR_SPECTRUM_BINS);
            let x = freq_to_x(center_hz, rect);
            let norm = ((db - RTA_MIN_DB) / (RTA_MAX_DB - RTA_MIN_DB)).clamp(0.0, 1.0);
            let y = rect.bottom() - norm * (rect.height() * 0.85);
            fft_pts.push(Pos2::new(x, y));
        }
        let fft_fill = Color32::from_rgba_unmultiplied(150, 165, 185, 30);
        for w in fft_pts.windows(2) {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    w[0],
                    w[1],
                    Pos2::new(w[1].x, rect.bottom()),
                    Pos2::new(w[0].x, rect.bottom()),
                ],
                fft_fill,
                Stroke::NONE,
            ));
        }
        painter.add(egui::Shape::line(
            fft_pts,
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(170, 185, 205, 95)),
        ));

        // 2. Real-time surgical suppression trace hanging down from top edge (0 -> -30 dB)
        let sup_col = Color32::from_rgb(76, 195, 255);
        let sup_fill = Color32::from_rgba_unmultiplied(76, 195, 255, 64);
        let mut red_pts = Vec::with_capacity(SUPPRESSOR_SPECTRUM_BINS);
        for (b, &red_db) in state.dynamics.suppressor_reduction_db.iter().enumerate() {
            let (_, center_hz, _) = rta_bin_band_hz(b, SUPPRESSOR_SPECTRUM_BINS);
            let x = freq_to_x(center_hz, rect);
            let y = suppressor_cut_to_y(red_db, rect);
            red_pts.push(Pos2::new(x, y));
        }
        let top_y = rect.top() + 2.0;
        for w in red_pts.windows(2) {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(w[0].x, top_y),
                    Pos2::new(w[1].x, top_y),
                    w[1],
                    w[0],
                ],
                sup_fill,
                Stroke::NONE,
            ));
        }
        painter.add(egui::Shape::line(red_pts, Stroke::new(1.8_f32, sup_col)));
    }

    // 3. Frequency weighting curve (accent) centered around 0 dB
    let curve_col = Theme::accent();
    let curve_fill =
        Color32::from_rgba_unmultiplied(curve_col.r(), curve_col.g(), curve_col.b(), 26);
    let steps = 128usize;
    let mut curve_pts = Vec::with_capacity(steps + 1);
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let freq = 20.0 * (20_000.0_f32 / 20.0).powf(t);
        let x = freq_to_x(freq, rect);
        let db = sup.weighting_db_at(freq);
        curve_pts.push(Pos2::new(x, suppressor_sens_to_y(db, rect)));
    }
    let zero_y = suppressor_sens_to_y(0.0, rect);
    for w in curve_pts.windows(2) {
        painter.add(egui::Shape::convex_polygon(
            vec![
                w[0],
                w[1],
                Pos2::new(w[1].x, zero_y),
                Pos2::new(w[0].x, zero_y),
            ],
            curve_fill,
            Stroke::NONE,
        ));
    }
    painter.add(egui::Shape::line(
        curve_pts,
        Stroke::new(2.0_f32, curve_col),
    ));

    // 4. Weighting node handles
    let hover_pos = response.hover_pos();
    for (idx, band) in sup.bands.iter().enumerate() {
        let hy = if band.filter_type.uses_gain() {
            suppressor_sens_to_y(band.sensitivity_db, rect)
        } else {
            zero_y
        };
        let center = Pos2::new(freq_to_x(band.freq_hz, rect), hy);
        let is_sel = state.selected_suppressor_band == Some(band.id);
        let is_hov = hover_pos.is_some_and(|p| p.distance(center) <= handle_radius);
        let fill = if band.enabled {
            curve_col
        } else {
            Theme::button_bg()
        };
        if is_sel || is_hov {
            painter.circle_stroke(
                center,
                10.5,
                Stroke::new(1.4_f32, Color32::from_white_alpha(190)),
            );
        }
        painter.circle_filled(center, if is_sel { 8.5 } else { 7.5 }, fill);
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            format!("{}", idx + 1),
            egui::FontId::proportional(9.5),
            Theme::contrasting_text_color(fill),
        );
    }

    if sup.delta {
        painter.text(
            Pos2::new(rect.right() - 8.0, rect.top() + 8.0),
            egui::Align2::RIGHT_TOP,
            "DELTA",
            egui::FontId::proportional(Theme::scaled_font_size(10.0)),
            Theme::accent2(),
        );
    }

    painter.rect_stroke(
        rect,
        6.0,
        Stroke::new(1.0_f32, Theme::border()),
        egui::StrokeKind::Inside,
    );

    changed
}

#[inline]
fn delay_ms_to_x(ms: f32, rect: Rect) -> f32 {
    let norm = ((ms.clamp(crate::cue::MIN_DELAY_MS, crate::cue::MAX_DELAY_MS)
        - crate::cue::MIN_DELAY_MS)
        / (crate::cue::MAX_DELAY_MS - crate::cue::MIN_DELAY_MS))
        .clamp(0.0, 1.0)
        .sqrt();
    rect.left() + 10.0 + norm * (rect.width() - 20.0).max(1.0)
}

#[inline]
fn x_to_delay_ms(x: f32, rect: Rect) -> f32 {
    let w = (rect.width() - 20.0).max(1.0);
    let t = ((x - (rect.left() + 10.0)) / w).clamp(0.0, 1.0);
    (crate::cue::MIN_DELAY_MS + t * t * (crate::cue::MAX_DELAY_MS - crate::cue::MIN_DELAY_MS))
        .clamp(crate::cue::MIN_DELAY_MS, crate::cue::MAX_DELAY_MS)
}

#[inline]
fn feedback_to_y(fb: f32, rect: Rect) -> f32 {
    let pad = 12.0_f32;
    let h = (rect.height() - 2.0 * pad).max(1.0);
    let t = (fb.clamp(0.0, 0.98) / 0.98).clamp(0.0, 1.0);
    rect.bottom() - pad - t * h
}

#[inline]
fn y_to_feedback(y: f32, rect: Rect) -> f32 {
    let pad = 12.0_f32;
    let h = (rect.height() - 2.0 * pad).max(1.0);
    let t = ((rect.bottom() - pad - y) / h).clamp(0.0, 1.0);
    (t * 0.98).clamp(0.0, 0.98)
}

#[inline]
fn delay_filter_db_to_y(db: f32, rect: Rect) -> f32 {
    let norm = ((db.clamp(-24.0, 6.0) + 24.0) / 30.0).clamp(0.0, 1.0);
    rect.bottom() - 4.0 - norm * (rect.height() - 8.0).max(1.0)
}

fn nearest_division_for_ms(bpm: f32, target_ms: f32) -> crate::cue::DelayNoteDivision {
    let beat_ms = 60_000.0 / bpm.clamp(20.0, 300.0);
    let mut best = crate::cue::DelayNoteDivision::Quarter;
    let mut best_dist = f32::MAX;
    for div in crate::cue::DelayNoteDivision::ALL {
        let div_ms =
            (beat_ms * div.beats()).clamp(crate::cue::MIN_DELAY_MS, crate::cue::MAX_DELAY_MS);
        let d = (div_ms - target_ms).abs();
        if d < best_dist {
            best_dist = d;
            best = div;
        }
    }
    best
}

fn biquad_magnitude_db(coeffs: [f64; 5], sr: f64, freq_hz: f64) -> f32 {
    let w = std::f64::consts::TAU * freq_hz.clamp(10.0, 0.48 * sr) / sr;
    let (sin_w, cos_w) = w.sin_cos();
    let (sin_2w, cos_2w) = (2.0 * w).sin_cos();
    let [b0, b1, b2, a1, a2] = coeffs;
    let num_re = b0 + b1 * cos_w + b2 * cos_2w;
    let num_im = -b1 * sin_w - b2 * sin_2w;
    let den_re = 1.0 + a1 * cos_w + a2 * cos_2w;
    let den_im = -a1 * sin_w - a2 * sin_2w;
    let mag_sq =
        (num_re * num_re + num_im * num_im) / (den_re * den_re + den_im * den_im).max(1e-30);
    (10.0 * mag_sq.max(1e-24).log10()) as f32
}

fn interact_and_draw_delay_display(
    ui: &mut egui::Ui,
    rect: Rect,
    response: &egui::Response,
    delay: &mut crate::cue::DelaySettings,
    bypassed: bool,
    dragging_handle: &mut Option<DelayDragHandle>,
) -> (bool, bool) {
    let mut changed = false;
    let tap_rect = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.top() + 140.0));
    let filter_rect = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + 144.0), rect.max);

    let handle_positions = |d: &crate::cue::DelaySettings| -> (Pos2, Option<Pos2>, Pos2, Pos2) {
        let p_ms = d.effective_primary_ms();
        let p_pos = Pos2::new(
            delay_ms_to_x(p_ms, tap_rect),
            feedback_to_y(d.feedback, tap_rect),
        );
        let s_pos = if d.link_channels {
            None
        } else {
            let s_ms = d.effective_secondary_ms();
            Some(Pos2::new(
                delay_ms_to_x(s_ms, tap_rect),
                feedback_to_y(d.feedback, tap_rect)
                    .clamp(tap_rect.top() + 12.0, tap_rect.bottom() - 12.0),
            ))
        };
        let hpf_pos = Pos2::new(
            freq_to_x(d.hpf_hz, filter_rect),
            delay_filter_db_to_y(-3.0, filter_rect),
        );
        let lpf_pos = Pos2::new(
            freq_to_x(d.lpf_hz, filter_rect),
            delay_filter_db_to_y(-3.0, filter_rect),
        );
        (p_pos, s_pos, hpf_pos, lpf_pos)
    };

    let hit_test = |pos: Pos2, d: &crate::cue::DelaySettings| -> Option<DelayDragHandle> {
        const R: f32 = 20.0;
        let (p_pos, s_pos, hpf_pos, lpf_pos) = handle_positions(d);
        if let Some(sp) = s_pos {
            if sp.distance(pos) <= R {
                return Some(DelayDragHandle::SecondaryTap);
            }
        }
        if p_pos.distance(pos) <= R {
            return Some(DelayDragHandle::PrimaryTap);
        }
        if hpf_pos.distance(pos) <= R {
            return Some(DelayDragHandle::Hpf);
        }
        if lpf_pos.distance(pos) <= R {
            return Some(DelayDragHandle::Lpf);
        }
        None
    };

    let pointer_pos = response
        .interact_pointer_pos()
        .or_else(|| response.hover_pos());
    let hovered = if dragging_handle.is_none() {
        pointer_pos.and_then(|p| hit_test(p, delay))
    } else {
        *dragging_handle
    };

    if response.double_clicked() {
        if let Some(pos) = pointer_pos {
            match hit_test(pos, delay) {
                Some(DelayDragHandle::PrimaryTap) => {
                    delay.delay_ms = 360.0;
                    delay.division = crate::cue::DelayNoteDivision::Quarter;
                    delay.feedback = 0.35;
                    changed = true;
                }
                Some(DelayDragHandle::SecondaryTap) => {
                    delay.secondary_delay_ms = 240.0;
                    delay.secondary_division = crate::cue::DelayNoteDivision::EighthDotted;
                    delay.feedback = 0.35;
                    changed = true;
                }
                Some(DelayDragHandle::Hpf) => {
                    delay.hpf_hz = 120.0;
                    changed = true;
                }
                Some(DelayDragHandle::Lpf) => {
                    delay.lpf_hz = 6_500.0;
                    changed = true;
                }
                None => {}
            }
        }
    }

    if response.drag_started() {
        *dragging_handle = pointer_pos.and_then(|p| hit_test(p, delay));
    }
    if response.dragged() {
        if let (Some(handle), Some(pos)) = (*dragging_handle, pointer_pos) {
            match handle {
                DelayDragHandle::PrimaryTap => {
                    let ms = x_to_delay_ms(pos.x, tap_rect);
                    match delay.time_mode {
                        crate::cue::DelayTimeMode::Ms => delay.delay_ms = ms,
                        crate::cue::DelayTimeMode::BpmSync => {
                            delay.division = nearest_division_for_ms(delay.bpm, ms);
                        }
                    }
                    delay.feedback = y_to_feedback(pos.y, tap_rect);
                    changed = true;
                }
                DelayDragHandle::SecondaryTap => {
                    let ms = x_to_delay_ms(pos.x, tap_rect);
                    match delay.time_mode {
                        crate::cue::DelayTimeMode::Ms => delay.secondary_delay_ms = ms,
                        crate::cue::DelayTimeMode::BpmSync => {
                            delay.secondary_division = nearest_division_for_ms(delay.bpm, ms);
                        }
                    }
                    delay.feedback = y_to_feedback(pos.y, tap_rect);
                    changed = true;
                }
                DelayDragHandle::Hpf => {
                    let freq = x_to_freq(pos.x, filter_rect);
                    delay.hpf_hz = freq.clamp(20.0, (delay.lpf_hz * 0.9).min(2_000.0));
                    changed = true;
                }
                DelayDragHandle::Lpf => {
                    let freq = x_to_freq(pos.x, filter_rect);
                    delay.lpf_hz = freq.clamp((delay.hpf_hz / 0.9).max(200.0), 20_000.0);
                    changed = true;
                }
            }
        }
    }
    if response.drag_stopped() {
        *dragging_handle = None;
    }

    delay.normalize();

    if dragging_handle.is_some() || hovered.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, Theme::bg_dark());

    // Time grid in top echo pane
    let grid_col = Color32::from_rgba_unmultiplied(128, 136, 150, 36);
    let label_col = Theme::text_dim();
    for (ms, label) in [
        (50.0, "50ms"),
        (250.0, "250"),
        (500.0, "500"),
        (1_000.0, "1s"),
        (2_000.0, "2s"),
        (3_000.0, "3s"),
        (4_000.0, "4s"),
    ] {
        let x = delay_ms_to_x(ms, tap_rect);
        painter.line_segment(
            [
                Pos2::new(x, tap_rect.top()),
                Pos2::new(x, tap_rect.bottom()),
            ],
            Stroke::new(1.0_f32, grid_col),
        );
        painter.text(
            Pos2::new(x + 2.0, tap_rect.top() + 3.0),
            egui::Align2::LEFT_TOP,
            label,
            egui::FontId::proportional(9.5),
            label_col,
        );
    }

    // Draw echoing tap decay bars
    let p_ms = delay.effective_primary_ms();
    let s_ms = delay.effective_secondary_ms() + delay.spread_ms;
    let bar_base_y = tap_rect.bottom() - 4.0;
    let max_bar_h = (tap_rect.height() - 18.0).max(20.0);
    let bar_primary_col = if bypassed {
        Theme::text_dim()
    } else {
        Theme::accent()
    };
    let bar_sec_col = if bypassed {
        Theme::text_dim()
    } else {
        Theme::accent2()
    };

    for k in 1..=14usize {
        let amp = if k == 1 {
            1.0_f32
        } else {
            delay.feedback.powi((k - 1) as i32)
        };
        if amp < 0.015 {
            break;
        }
        let h = (amp * max_bar_h).max(2.0);
        let t_a = p_ms * k as f32;
        if t_a <= crate::cue::MAX_DELAY_MS {
            let x = delay_ms_to_x(t_a, tap_rect);
            let alpha = ((0.30 + 0.65 * amp) * 255.0) as u8;
            let col = Color32::from_rgba_unmultiplied(
                bar_primary_col.r(),
                bar_primary_col.g(),
                bar_primary_col.b(),
                alpha,
            );
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(x - 2.0, bar_base_y - h),
                    Pos2::new(x + 2.0, bar_base_y),
                ),
                1.5,
                col,
            );
        }

        if !delay.link_channels || delay.spread_ms > 1.0 {
            let t_b = if delay.link_channels {
                (p_ms + delay.spread_ms) * k as f32
            } else {
                s_ms * k as f32
            };
            if t_b <= crate::cue::MAX_DELAY_MS {
                let x = delay_ms_to_x(t_b, tap_rect);
                let alpha = ((0.25 + 0.55 * amp) * 255.0) as u8;
                let col = Color32::from_rgba_unmultiplied(
                    bar_sec_col.r(),
                    bar_sec_col.g(),
                    bar_sec_col.b(),
                    alpha,
                );
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(x - 1.5, bar_base_y - h * 0.92),
                        Pos2::new(x + 1.5, bar_base_y),
                    ),
                    1.5,
                    col,
                );
            }
        }
    }

    // Divider line between Echo Timeline & Feedback Filter pane
    painter.line_segment(
        [
            Pos2::new(rect.left() + 4.0, tap_rect.bottom() + 2.0),
            Pos2::new(rect.right() - 4.0, tap_rect.bottom() + 2.0),
        ],
        Stroke::new(1.0_f32, Theme::border()),
    );

    // Feedback Filter frequency curve in lower pane
    let sr = 48_000.0_f64;
    let hpf_c = crate::cue::biquad_coefficients_f64(
        EqFilterType::Hpf,
        sr,
        f64::from(delay.hpf_hz),
        0.0,
        std::f64::consts::FRAC_1_SQRT_2,
    );
    let lpf_c = crate::cue::biquad_coefficients_f64(
        EqFilterType::Lpf,
        sr,
        f64::from(delay.lpf_hz),
        0.0,
        std::f64::consts::FRAC_1_SQRT_2,
    );
    let zero_y = delay_filter_db_to_y(0.0, filter_rect);
    let bottom_y = filter_rect.bottom() - 3.0;
    painter.line_segment(
        [
            Pos2::new(filter_rect.left(), zero_y),
            Pos2::new(filter_rect.right(), zero_y),
        ],
        Stroke::new(1.0_f32, grid_col),
    );
    for (f, lbl) in [(100.0, "100"), (1_000.0, "1k"), (10_000.0, "10k")] {
        let fx = freq_to_x(f, filter_rect);
        painter.text(
            Pos2::new(fx + 2.0, filter_rect.bottom() - 2.0),
            egui::Align2::LEFT_BOTTOM,
            lbl,
            egui::FontId::proportional(9.0),
            label_col,
        );
    }

    let steps = 140usize;
    let mut filter_pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let x = filter_rect.left() + (i as f32 / steps as f32) * filter_rect.width();
        let f = x_to_freq(x, filter_rect);
        let db = (biquad_magnitude_db(hpf_c, sr, f64::from(f))
            + biquad_magnitude_db(lpf_c, sr, f64::from(f)))
        .clamp(-24.0, 6.0);
        filter_pts.push(Pos2::new(x, delay_filter_db_to_y(db, filter_rect)));
    }
    let fill_col = Color32::from_rgba_unmultiplied(
        bar_primary_col.r(),
        bar_primary_col.g(),
        bar_primary_col.b(),
        if bypassed { 18 } else { 32 },
    );
    for pair in filter_pts.windows(2) {
        let p0 = pair[0];
        let p1 = pair[1];
        painter.add(egui::Shape::convex_polygon(
            vec![p0, p1, Pos2::new(p1.x, bottom_y), Pos2::new(p0.x, bottom_y)],
            fill_col,
            Stroke::NONE,
        ));
    }
    painter.add(egui::Shape::line(
        filter_pts,
        Stroke::new(1.6_f32, bar_primary_col),
    ));

    // Draw draggable handles
    let (p_pos, s_pos, hpf_pos, lpf_pos) = handle_positions(delay);
    let active_h = (*dragging_handle).or(hovered);

    let draw_knob = |pos: Pos2, col: Color32, is_active: bool, text: &str| {
        let r = if is_active { 9.0 } else { 7.0 };
        painter.circle_filled(pos, r, col);
        if is_active {
            painter.circle_stroke(pos, r + 2.0, Stroke::new(1.2_f32, Theme::text()));
        }
        painter.text(
            pos,
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(8.5),
            Theme::contrasting_text_color(col),
        );
    };

    draw_knob(
        p_pos,
        bar_primary_col,
        active_h == Some(DelayDragHandle::PrimaryTap),
        "A",
    );
    if let Some(sp) = s_pos {
        draw_knob(
            sp,
            bar_sec_col,
            active_h == Some(DelayDragHandle::SecondaryTap),
            "B",
        );
    }
    draw_knob(
        hpf_pos,
        Theme::meter_yellow(),
        active_h == Some(DelayDragHandle::Hpf),
        "H",
    );
    draw_knob(
        lpf_pos,
        Theme::meter_yellow(),
        active_h == Some(DelayDragHandle::Lpf),
        "L",
    );

    if let Some(h) = active_h {
        let badge = match h {
            DelayDragHandle::PrimaryTap => format!(
                "Delay A: {:.0} ms · Feedback: {:.0}%",
                delay.effective_primary_ms(),
                delay.feedback * 100.0
            ),
            DelayDragHandle::SecondaryTap => format!(
                "Delay B: {:.0} ms · Feedback: {:.0}%",
                delay.effective_secondary_ms(),
                delay.feedback * 100.0
            ),
            DelayDragHandle::Hpf => format!("Feedback HPF: {:.0} Hz", delay.hpf_hz),
            DelayDragHandle::Lpf => format!("Feedback LPF: {:.0} Hz", delay.lpf_hz),
        };
        painter.text(
            Pos2::new(rect.left() + 8.0, tap_rect.bottom() - 16.0),
            egui::Align2::LEFT_TOP,
            badge,
            egui::FontId::proportional(10.0),
            Theme::text(),
        );
    }

    painter.rect_stroke(
        rect,
        6.0,
        Stroke::new(1.0_f32, Theme::border()),
        egui::StrokeKind::Inside,
    );

    (changed, changed)
}

fn dynamics_param_slider(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    default_val: f32,
    suffix: &str,
    logarithmic: bool,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        // Reserve fixed padding/DragValue sizing so live Theme button_padding
        // and extreme values like `20000 Hz` or `4000.0 ms` never widen columns.
        ui.spacing_mut().button_padding = Vec2::new(4.0, 2.0);
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().interact_size.x = 68.0;
        let lbl_resp = ui.add_sized(
            [74.0, 20.0],
            egui::Label::new(egui::RichText::new(label).color(Theme::text_dim()))
                .sense(Sense::click()),
        );
        let max_decimals = if suffix.trim() == "Hz" && *range.end() >= 500.0 {
            0
        } else if *range.end() >= 50.0 {
            1
        } else {
            2
        };
        let mut slider = egui::Slider::new(value, range)
            .suffix(suffix)
            .max_decimals(max_decimals);
        if logarithmic {
            slider = slider.logarithmic(true);
        }
        let mut slider_resp = ui.add(slider);
        changed |= slider_resp.changed();

        // egui's slider rail uses Sense::drag(), so slider_resp.double_clicked() only fires on
        // the numeric DragValue; check double-click explicitly on the rail rect.
        let rail_w = ui.spacing().slider_width.min(slider_resp.rect.width());
        let mut rail_hit_rect = Rect::from_min_size(
            slider_resp.rect.min,
            Vec2::new(rail_w, slider_resp.rect.height()),
        )
        .expand2(Vec2::new(0.0, 4.0));
        rail_hit_rect.min.x -= 4.0;
        rail_hit_rect.max.x += (ui.spacing().item_spacing.x * 0.35).min(2.0);

        let rail_double_clicked = slider_resp.enabled()
            && ui.rect_contains_pointer(rail_hit_rect)
            && ui.input(|i| {
                i.pointer
                    .button_double_clicked(egui::PointerButton::Primary)
                    && i.pointer
                        .interact_pos()
                        .is_some_and(|p| rail_hit_rect.contains(p))
            });

        if rail_double_clicked || lbl_resp.double_clicked() {
            *value = default_val;
            slider_resp.mark_changed();
            changed = true;
        }

        let tip = format!("Double-click slider or label to reset ({default_val:.1}{suffix})");
        slider_resp.on_hover_text(tip.clone());
        lbl_resp.on_hover_text(tip);
    });
    changed
}

#[inline]
fn dyn_db_to_pos(in_db: f32, out_db: f32, rect: Rect) -> Pos2 {
    let nx = ((in_db + 60.0) / 60.0).clamp(0.0, 1.0);
    let ny = ((out_db + 60.0) / 60.0).clamp(0.0, 1.0);
    Pos2::new(
        rect.left() + nx * rect.width(),
        rect.bottom() - ny * rect.height(),
    )
}

#[inline]
fn dyn_x_to_db(x: f32, rect: Rect) -> f32 {
    let t = ((x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
    -60.0 + t * 60.0
}

#[inline]
fn dyn_y_to_db(y: f32, rect: Rect) -> f32 {
    let t = ((rect.bottom() - y) / rect.height().max(1.0)).clamp(0.0, 1.0);
    -60.0 + t * 60.0
}

#[inline]
fn eval_comp_display_db(c: &CompressorSettings, in_db: f32) -> f32 {
    let eff_knee = (c.knee_db + c.style.knee_bonus_db()).clamp(0.0, 30.0);
    let gr = CompressorSettings::static_gain_reduction_with_range_db(
        in_db,
        c.threshold_db,
        c.ratio,
        eff_knee,
        c.range_db,
    );
    let wet_out = in_db + gr + c.effective_makeup_db();
    (in_db * (1.0 - c.mix) + wet_out * c.mix).clamp(-60.0, 0.0)
}

fn interact_and_draw_dynamics_curve(
    ui: &mut egui::Ui,
    rect: Rect,
    response: &egui::Response,
    effect: &mut CueInsertEffect,
    dragging_handle: &mut Option<DynamicsDragHandle>,
) -> (bool, bool) {
    let mut changed = false;
    let pointer_pos = response
        .interact_pointer_pos()
        .or_else(|| response.hover_pos());

    let comp_handles = |c: &CompressorSettings| -> [(DynamicsDragHandle, Pos2); 4] {
        let eff_knee = (c.knee_db + c.style.knee_bonus_db()).clamp(0.0, 30.0);
        let thr_pos = dyn_db_to_pos(
            c.threshold_db,
            eval_comp_display_db(c, c.threshold_db),
            rect,
        );
        let r_min = (c.threshold_db + 2.0).min(-2.0);
        let x_ratio = (c.threshold_db + eff_knee * 0.5 + 14.0).clamp(r_min, -1.0);
        let ratio_pos = dyn_db_to_pos(x_ratio, eval_comp_display_db(c, x_ratio), rect);
        let x_makeup = (c.threshold_db - eff_knee * 0.5 - 10.0).clamp(-55.0, -4.0);
        let makeup_pos = dyn_db_to_pos(x_makeup, eval_comp_display_db(c, x_makeup), rect);
        let x_knee = (c.threshold_db - eff_knee * 0.5).clamp(-58.0, -2.0);
        let knee_pos = dyn_db_to_pos(x_knee, eval_comp_display_db(c, x_knee), rect);
        [
            (DynamicsDragHandle::CompThreshold, thr_pos),
            (DynamicsDragHandle::CompRatio, ratio_pos),
            (DynamicsDragHandle::CompMakeup, makeup_pos),
            (DynamicsDragHandle::CompKnee, knee_pos),
        ]
    };

    let lim_handles = |l: &LimiterSettings| -> (Pos2, Pos2, f32) {
        let ramp_end = (l.ceiling_db - l.input_gain_db).clamp(-56.0, -4.0);
        let drive_x = ((-58.0 + ramp_end) * 0.5).clamp(-54.0, -8.0);
        let drive_pos = dyn_db_to_pos(drive_x, (drive_x + l.input_gain_db).min(l.ceiling_db), rect);
        let ceil_x = (ramp_end * 0.5).clamp(-48.0, -4.0);
        let ceil_pos = dyn_db_to_pos(ceil_x, l.ceiling_db, rect);
        let cy = dyn_db_to_pos(0.0, l.ceiling_db, rect).y;
        (ceil_pos, drive_pos, cy)
    };

    let hit_test = |pos: Pos2, eff: &CueInsertEffect| -> Option<DynamicsDragHandle> {
        const R: f32 = 20.0;
        match eff {
            CueInsertEffect::Compressor(c) => {
                let hs = comp_handles(c);
                for &(h, p) in &hs {
                    if p.distance(pos) <= R {
                        return Some(h);
                    }
                }
                let thr_x = dyn_db_to_pos(c.threshold_db, 0.0, rect).x;
                if (pos.x - thr_x).abs() <= 11.0 {
                    return Some(DynamicsDragHandle::CompThreshold);
                }
                None
            }
            CueInsertEffect::Limiter(l) => {
                let (ceil_pos, drive_pos, cy) = lim_handles(l);
                if ceil_pos.distance(pos) <= R {
                    return Some(DynamicsDragHandle::LimCeiling);
                }
                if drive_pos.distance(pos) <= R {
                    return Some(DynamicsDragHandle::LimDrive {
                        start_drive_db: l.input_gain_db,
                        start_x_db: dyn_x_to_db(pos.x, rect),
                    });
                }
                if (pos.y - cy).abs() <= 11.0 {
                    return Some(DynamicsDragHandle::LimCeiling);
                }
                let in_db = dyn_x_to_db(pos.x, rect);
                let curve_y =
                    dyn_db_to_pos(in_db, (in_db + l.input_gain_db).min(l.ceiling_db), rect).y;
                if (pos.y - curve_y).abs() <= 12.0 {
                    return Some(DynamicsDragHandle::LimDrive {
                        start_drive_db: l.input_gain_db,
                        start_x_db: in_db,
                    });
                }
                None
            }
            CueInsertEffect::ParametricEq(_)
            | CueInsertEffect::Delay(_)
            | CueInsertEffect::Reverb(_)
            | CueInsertEffect::ResonanceSuppressor(_) => None,
        }
    };

    let hovered_handle = if dragging_handle.is_none() {
        pointer_pos.and_then(|p| hit_test(p, effect))
    } else {
        *dragging_handle
    };

    // Double-click handle on curve resets that parameter to default.
    if response.double_clicked() {
        if let Some(h) = hovered_handle {
            match (&mut *effect, h) {
                (CueInsertEffect::Compressor(c), DynamicsDragHandle::CompThreshold) => {
                    c.threshold_db = CompressorSettings::default().threshold_db;
                    changed = true;
                }
                (CueInsertEffect::Compressor(c), DynamicsDragHandle::CompRatio) => {
                    c.ratio = CompressorSettings::default().ratio;
                    changed = true;
                }
                (CueInsertEffect::Compressor(c), DynamicsDragHandle::CompMakeup) => {
                    c.makeup_db = CompressorSettings::default().makeup_db;
                    changed = true;
                }
                (CueInsertEffect::Compressor(c), DynamicsDragHandle::CompKnee) => {
                    c.knee_db = CompressorSettings::default().knee_db;
                    changed = true;
                }
                (CueInsertEffect::Limiter(l), DynamicsDragHandle::LimCeiling) => {
                    l.ceiling_db = LimiterSettings::default().ceiling_db;
                    changed = true;
                }
                (CueInsertEffect::Limiter(l), DynamicsDragHandle::LimDrive { .. }) => {
                    l.input_gain_db = LimiterSettings::default().input_gain_db;
                    changed = true;
                }
                _ => {}
            }
        }
    }

    if response.drag_started() {
        *dragging_handle = pointer_pos.and_then(|p| hit_test(p, effect));
    }

    if response.dragged() {
        if let (Some(handle), Some(pos)) = (*dragging_handle, pointer_pos) {
            match (&mut *effect, handle) {
                (CueInsertEffect::Compressor(c), DynamicsDragHandle::CompThreshold) => {
                    c.threshold_db = dyn_x_to_db(pos.x, rect).clamp(-60.0, 0.0);
                    changed = true;
                }
                (CueInsertEffect::Compressor(c), DynamicsDragHandle::CompKnee) => {
                    let cur_x = dyn_x_to_db(pos.x, rect);
                    c.knee_db = (2.0 * (c.threshold_db - cur_x)).clamp(0.0, 24.0);
                    changed = true;
                }
                (CueInsertEffect::Compressor(c), DynamicsDragHandle::CompRatio) => {
                    let eff_knee = (c.knee_db + c.style.knee_bonus_db()).clamp(0.0, 30.0);
                    let r_min = (c.threshold_db + 2.0).min(-2.0);
                    let x_r = (c.threshold_db + eff_knee * 0.5 + 14.0).clamp(r_min, -1.0);
                    let y_db = dyn_y_to_db(pos.y, rect);
                    let mix = c.mix.max(0.05);
                    let y_wet = (y_db - x_r * (1.0 - mix)) / mix;
                    let dx = (x_r - c.threshold_db).max(2.0);
                    let slope =
                        ((y_wet - c.effective_makeup_db() - c.threshold_db) / dx).clamp(0.05, 1.0);
                    c.ratio = (1.0 / slope).clamp(1.0, 20.0);
                    changed = true;
                }
                (CueInsertEffect::Compressor(c), DynamicsDragHandle::CompMakeup) => {
                    let eff_knee = (c.knee_db + c.style.knee_bonus_db()).clamp(0.0, 30.0);
                    let x_m = (c.threshold_db - eff_knee * 0.5 - 10.0).clamp(-55.0, -4.0);
                    let y_db = dyn_y_to_db(pos.y, rect);
                    let mix = c.mix.max(0.05);
                    let y_wet = (y_db - x_m * (1.0 - mix)) / mix;
                    let gr_m = CompressorSettings::static_gain_reduction_db(
                        x_m,
                        c.threshold_db,
                        c.ratio,
                        eff_knee,
                    );
                    let auto_m = if c.auto_makeup {
                        CompressorSettings::auto_makeup_db(c.threshold_db, c.ratio)
                    } else {
                        0.0
                    };
                    c.makeup_db = (y_wet - x_m - gr_m - auto_m).clamp(-12.0, 24.0);
                    changed = true;
                }
                (CueInsertEffect::Limiter(l), DynamicsDragHandle::LimCeiling) => {
                    l.ceiling_db = dyn_y_to_db(pos.y, rect).clamp(-24.0, 0.0);
                    changed = true;
                }
                (
                    CueInsertEffect::Limiter(l),
                    DynamicsDragHandle::LimDrive {
                        start_drive_db,
                        start_x_db,
                    },
                ) => {
                    let cur_x = dyn_x_to_db(pos.x, rect);
                    l.input_gain_db = (start_drive_db + (start_x_db - cur_x)).clamp(-12.0, 24.0);
                    changed = true;
                }
                _ => {}
            }
        }
    }

    if response.drag_stopped() {
        *dragging_handle = None;
    }

    // Mouse-wheel adjusts Knee on Compressor graph hover.
    if response.hovered() {
        if let CueInsertEffect::Compressor(c) = effect {
            let wheel_y = ui.input(|i| i.smooth_scroll_delta.y);
            if wheel_y.abs() > 0.01 {
                c.knee_db = (c.knee_db + wheel_y * 0.08).clamp(0.0, 24.0);
                changed = true;
            }
        }
    }

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, Theme::bg_dark());
    let grid_stroke = Stroke::new(1.0_f32, Theme::border().gamma_multiply(0.45));
    for db in [-48.0_f32, -36.0, -24.0, -12.0] {
        let t = (db + 60.0) / 60.0;
        let x = rect.left() + t * rect.width();
        let y = rect.bottom() - t * rect.height();
        painter.line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            grid_stroke,
        );
        painter.line_segment(
            [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
            grid_stroke,
        );
    }
    painter.line_segment(
        [rect.left_bottom(), rect.right_top()],
        Stroke::new(1.0_f32, Theme::text_dim().gamma_multiply(0.4)),
    );

    let mut pts = Vec::with_capacity(61);
    for step in 0..=60 {
        let in_db = -60.0 + step as f32;
        let out_db = match &*effect {
            CueInsertEffect::Compressor(c) => eval_comp_display_db(c, in_db),
            CueInsertEffect::Limiter(l) => (in_db + l.input_gain_db).min(l.ceiling_db),
            CueInsertEffect::ParametricEq(_)
            | CueInsertEffect::Delay(_)
            | CueInsertEffect::Reverb(_)
            | CueInsertEffect::ResonanceSuppressor(_) => in_db,
        }
        .clamp(-60.0, 0.0);
        pts.push(dyn_db_to_pos(in_db, out_db, rect));
    }
    painter.add(egui::Shape::line(
        pts,
        Stroke::new(2.0_f32, Theme::accent()),
    ));

    match &*effect {
        CueInsertEffect::Compressor(c) => {
            let thr_x = dyn_db_to_pos(c.threshold_db, 0.0, rect).x;
            painter.line_segment(
                [
                    Pos2::new(thr_x, rect.top()),
                    Pos2::new(thr_x, rect.bottom()),
                ],
                Stroke::new(1.0_f32, Theme::accent2().gamma_multiply(0.55)),
            );
            for (handle, pos) in comp_handles(c) {
                let active = (*dragging_handle).or(hovered_handle) == Some(handle);
                let (fill, radius) = match handle {
                    DynamicsDragHandle::CompThreshold => {
                        (Theme::accent2(), if active { 9.0 } else { 7.0 })
                    }
                    DynamicsDragHandle::CompRatio => {
                        (Theme::accent(), if active { 8.5 } else { 6.5 })
                    }
                    DynamicsDragHandle::CompMakeup => {
                        (Theme::meter_green(), if active { 8.5 } else { 6.5 })
                    }
                    DynamicsDragHandle::CompKnee => {
                        (Theme::meter_yellow(), if active { 8.0 } else { 6.0 })
                    }
                    _ => (Theme::accent(), 6.5),
                };
                painter.circle_filled(pos, radius, fill);
                if active {
                    painter.circle_stroke(pos, radius + 2.0, Stroke::new(1.2_f32, Theme::text()));
                }
            }
        }
        CueInsertEffect::Limiter(l) => {
            let (ceil_pos, drive_pos, cy) = lim_handles(l);
            painter.line_segment(
                [Pos2::new(rect.left(), cy), Pos2::new(rect.right(), cy)],
                Stroke::new(1.5_f32, Theme::accent2()),
            );
            let ceil_active = matches!(
                (*dragging_handle).or(hovered_handle),
                Some(DynamicsDragHandle::LimCeiling)
            );
            let ceil_r = if ceil_active { 8.5 } else { 6.5 };
            painter.circle_filled(ceil_pos, ceil_r, Theme::accent2());
            if ceil_active {
                painter.circle_stroke(ceil_pos, ceil_r + 2.0, Stroke::new(1.2_f32, Theme::text()));
            }
            let drv_active = matches!(
                (*dragging_handle).or(hovered_handle),
                Some(DynamicsDragHandle::LimDrive { .. })
            );
            let drv_r = if drv_active { 8.5 } else { 6.5 };
            painter.circle_filled(drive_pos, drv_r, Theme::accent());
            if drv_active {
                painter.circle_stroke(drive_pos, drv_r + 2.0, Stroke::new(1.2_f32, Theme::text()));
            }
        }
        CueInsertEffect::ParametricEq(_)
        | CueInsertEffect::Delay(_)
        | CueInsertEffect::Reverb(_)
        | CueInsertEffect::ResonanceSuppressor(_) => {}
    }

    if let Some(h) = (*dragging_handle).or(hovered_handle) {
        let badge = match (&*effect, h) {
            (CueInsertEffect::Compressor(c), DynamicsDragHandle::CompThreshold) => {
                format!("Threshold: {:.1} dB (drag X, wheel = Knee)", c.threshold_db)
            }
            (CueInsertEffect::Compressor(c), DynamicsDragHandle::CompRatio) => {
                format!("Ratio: {:.1}:1 (drag Y)", c.ratio)
            }
            (CueInsertEffect::Compressor(c), DynamicsDragHandle::CompMakeup) => {
                format!("Makeup: {:+.1} dB (drag Y)", c.makeup_db)
            }
            (CueInsertEffect::Compressor(c), DynamicsDragHandle::CompKnee) => {
                format!("Knee: {:.1} dB (drag X)", c.knee_db)
            }
            (CueInsertEffect::Limiter(l), DynamicsDragHandle::LimCeiling) => {
                format!("Ceiling: {:.1} dB (drag Y)", l.ceiling_db)
            }
            (CueInsertEffect::Limiter(l), DynamicsDragHandle::LimDrive { .. }) => {
                format!("Drive: {:+.1} dB (drag X)", l.input_gain_db)
            }
            _ => String::new(),
        };
        if !badge.is_empty() {
            let badge_pos = Pos2::new(rect.left() + 6.0, rect.top() + 6.0);
            painter.text(
                badge_pos,
                egui::Align2::LEFT_TOP,
                badge,
                egui::FontId::proportional(Theme::scaled_font_size(10.0)),
                Theme::text(),
            );
        }
    }

    painter.rect_stroke(
        rect,
        6.0,
        Stroke::new(1.0_f32, Theme::border()),
        egui::StrokeKind::Inside,
    );

    (changed, changed)
}

fn draw_dynamics_meters_trio(
    ui: &mut egui::Ui,
    meters: &DynamicsVisualState,
    height: f32,
    show_true_peak: bool,
) {
    let meter_h = (height - 18.0).max(80.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        draw_level_meter_bar(ui, "IN", meters.input_peak_db, false, meter_h);
        draw_level_meter_bar(ui, "GR", meters.gr_db, true, meter_h);
        draw_level_meter_bar(ui, "OUT", meters.output_peak_db, false, meter_h);
        if show_true_peak {
            draw_level_meter_bar(ui, "TP", meters.out_tp_db, false, meter_h);
        }
    });
}

fn draw_level_meter_bar(
    ui: &mut egui::Ui,
    label: &str,
    db: f32,
    is_gain_reduction: bool,
    height: f32,
) {
    ui.allocate_ui_with_layout(
        Vec2::new(22.0, height + 18.0),
        egui::Layout::top_down(egui::Align::Center),
        |ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(14.0, height), Sense::hover());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 3.0, Theme::bg_dark());
            if is_gain_reduction {
                let norm = ((-db).clamp(0.0, 30.0) / 30.0).clamp(0.0, 1.0);
                if norm > 0.005 {
                    let fill_h = (rect.height() * norm).max(2.0);
                    let fill =
                        Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.min.y + fill_h));
                    painter.rect_filled(fill, 3.0, Theme::accent2());
                }
            } else {
                let norm = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
                if norm > 0.005 {
                    let fill_h = (rect.height() * norm).max(2.0);
                    let fill =
                        Rect::from_min_max(Pos2::new(rect.min.x, rect.max.y - fill_h), rect.max);
                    let col = if db >= -1.0 {
                        Theme::meter_red()
                    } else if db >= -9.0 {
                        Theme::meter_yellow()
                    } else {
                        Theme::meter_green()
                    };
                    painter.rect_filled(fill, 3.0, col);
                }
            }
            painter.rect_stroke(
                rect,
                3.0,
                Stroke::new(1.0_f32, Theme::border()),
                egui::StrokeKind::Inside,
            );
            ui.label(egui::RichText::new(label).small().color(Theme::text_dim()));
        },
    );
}

fn freq_to_x(freq_hz: f32, rect: Rect) -> f32 {
    let min_l = ParametricEqSettings::MIN_FREQ_HZ.ln();
    let max_l = ParametricEqSettings::MAX_FREQ_HZ.ln();
    let t = ((freq_hz.clamp(20.0, 20_000.0).ln() - min_l) / (max_l - min_l)).clamp(0.0, 1.0);
    rect.left() + t * rect.width()
}

fn x_to_freq(x: f32, rect: Rect) -> f32 {
    let min_l = ParametricEqSettings::MIN_FREQ_HZ.ln();
    let max_l = ParametricEqSettings::MAX_FREQ_HZ.ln();
    let t = ((x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
    (min_l + t * (max_l - min_l)).exp()
}

fn db_to_y(db: f32, rect: Rect) -> f32 {
    let norm = ((db.clamp(-24.0, 24.0) + 24.0) / 48.0).clamp(0.0, 1.0);
    rect.bottom() - norm * rect.height()
}

fn y_to_db(y: f32, rect: Rect) -> f32 {
    let norm = ((rect.bottom() - y) / rect.height().max(1.0)).clamp(0.0, 1.0);
    -24.0 + norm * 48.0
}

fn pick_free_frequency(eq: &ParametricEqSettings) -> f32 {
    let candidates = [
        1_000.0_f32,
        250.0,
        4_000.0,
        120.0,
        8_000.0,
        500.0,
        2_000.0,
        60.0,
        12_000.0,
    ];
    for &freq in &candidates {
        let clamped = clamp_interior_against_edge_filters(eq, None, freq);
        if eq
            .bands
            .iter()
            .all(|b| (b.freq_hz / clamped).max(clamped / b.freq_hz) > 1.15)
        {
            return clamped;
        }
    }
    clamp_interior_against_edge_filters(eq, None, 1_000.0)
}

fn clamp_interior_against_edge_filters(
    eq: &ParametricEqSettings,
    skip_idx: Option<usize>,
    freq: f32,
) -> f32 {
    let mut min_f = 20.0_f32;
    let mut max_f = 20_000.0_f32;
    if let Some(first) = eq.bands.first() {
        if skip_idx != Some(0) && first.filter_type == EqFilterType::Hpf {
            min_f = min_f.max((first.freq_hz * 1.02).min(19_900.0));
        }
    }
    if let Some(last) = eq.bands.last() {
        let last_idx = eq.bands.len().saturating_sub(1);
        if skip_idx != Some(last_idx) && last.filter_type == EqFilterType::Lpf {
            max_f = max_f.min((last.freq_hz / 1.02).max(21.0));
        }
    }
    if min_f > max_f {
        return (min_f + max_f) * 0.5;
    }
    freq.clamp(min_f, max_f)
}

fn clamp_freq_preserving_outermost(eq: &ParametricEqSettings, idx: usize, raw_freq: f32) -> f32 {
    let len = eq.bands.len();
    let Some(band) = eq.bands.get(idx) else {
        return raw_freq.clamp(20.0, 20_000.0);
    };
    if band.filter_type == EqFilterType::Hpf && len >= 2 {
        let ceiling = (eq.bands[1].freq_hz / 1.02).clamp(20.0, 20_000.0);
        return raw_freq.clamp(20.0, ceiling);
    }
    if band.filter_type == EqFilterType::Lpf && len >= 2 {
        let floor = (eq.bands[len - 2].freq_hz * 1.02).clamp(20.0, 20_000.0);
        return raw_freq.clamp(floor, 20_000.0);
    }
    clamp_interior_against_edge_filters(eq, Some(idx), raw_freq)
}

fn find_nearest_band_handle(
    eq: &ParametricEqSettings,
    rect: Rect,
    pointer: Pos2,
    radius: f32,
) -> Option<u64> {
    let mut best: Option<(u64, f32)> = None;
    for band in &eq.bands {
        let hx = freq_to_x(band.freq_hz, rect);
        let hy = if band.filter_type.uses_gain() {
            db_to_y(band.gain_db, rect)
        } else {
            db_to_y(0.0, rect)
        };
        let dist = pointer.distance(Pos2::new(hx, hy));
        if dist <= radius && best.is_none_or(|(_, d)| dist < d) {
            best = Some((band.id, dist));
        }
    }
    best.map(|(id, _)| id)
}

fn draw_eq_grid(painter: &egui::Painter, rect: Rect) {
    let grid_color = Color32::from_rgba_unmultiplied(128, 136, 150, 38);
    let zero_color = Color32::from_rgba_unmultiplied(180, 190, 210, 90);
    let label_color = Theme::text_dim();

    for (freq, label) in [
        (20.0, "20"),
        (50.0, "50"),
        (100.0, "100"),
        (200.0, "200"),
        (500.0, "500"),
        (1_000.0, "1k"),
        (2_000.0, "2k"),
        (5_000.0, "5k"),
        (10_000.0, "10k"),
        (20_000.0, "20k"),
    ] {
        let x = freq_to_x(freq, rect);
        painter.line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            Stroke::new(1.0_f32, grid_color),
        );
        if freq > 20.0 && freq < 20_000.0 {
            painter.text(
                Pos2::new(x + 2.0, rect.bottom() - 4.0),
                egui::Align2::LEFT_BOTTOM,
                label,
                egui::FontId::proportional(10.0),
                label_color,
            );
        }
    }

    for db in [-18.0, -12.0, -6.0, 0.0, 6.0, 12.0, 18.0] {
        let y = db_to_y(db, rect);
        let stroke = if db == 0.0 {
            Stroke::new(1.2_f32, zero_color)
        } else {
            Stroke::new(1.0_f32, grid_color)
        };
        painter.line_segment(
            [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
            stroke,
        );
        if db != 0.0 {
            painter.text(
                Pos2::new(rect.left() + 4.0, y - 2.0),
                egui::Align2::LEFT_BOTTOM,
                format!("{db:+.0}"),
                egui::FontId::proportional(10.0),
                label_color,
            );
        }
    }
}

fn rta_db_to_y(db: f32, rect: Rect) -> f32 {
    let norm = ((db - RTA_MIN_DB) / (RTA_MAX_DB - RTA_MIN_DB)).clamp(0.0, 1.0);
    rect.bottom() - norm * (rect.height() - 2.0)
}

fn draw_rta_spectrum(painter: &egui::Painter, rect: Rect, rta: &RtaVisualState) {
    if !rta.enabled && !rta.has_visible_activity() {
        return;
    }

    let bg = Theme::bg_dark();
    if rta.enabled {
        let scale_color = Theme::text_dim();
        let subtle =
            Color32::from_rgba_unmultiplied(scale_color.r(), scale_color.g(), scale_color.b(), 125);
        for db in [0.0_f32, -24.0, -48.0, -72.0] {
            let y = rta_db_to_y(db, rect);
            painter.text(
                Pos2::new(rect.right() - 4.0, y),
                egui::Align2::RIGHT_CENTER,
                format!("{db:.0} dBFS"),
                egui::FontId::proportional(9.5),
                subtle,
            );
        }
    }

    if !rta.has_visible_activity() {
        return;
    }

    let body_base = Theme::contrast_safe_graphic_color(Color32::from_rgb(96, 178, 228), bg);
    let body_fill =
        Color32::from_rgba_unmultiplied(body_base.r(), body_base.g(), body_base.b(), 30);
    let body_line =
        Color32::from_rgba_unmultiplied(body_base.r(), body_base.g(), body_base.b(), 118);

    let peak_base = Theme::contrast_safe_graphic_color(Theme::meter_yellow(), bg);
    let peak_line =
        Color32::from_rgba_unmultiplied(peak_base.r(), peak_base.g(), peak_base.b(), 215);

    let count = rta.display_bins_db.len();
    if count < 2 {
        return;
    }

    let mut body_pts = Vec::with_capacity(count + 2);
    let mut peak_pts = Vec::with_capacity(count + 2);

    for i in 0..count {
        let (_, center_hz, _) = rta_bin_band_hz(i, count);
        let x = freq_to_x(center_hz, rect);
        let body_y = rta_db_to_y(rta.display_bins_db[i], rect);
        let peak_y = rta_db_to_y(rta.peak_bins_db[i], rect);
        if i == 0 {
            body_pts.push(Pos2::new(rect.left(), body_y));
            peak_pts.push(Pos2::new(rect.left(), peak_y));
        }
        body_pts.push(Pos2::new(x, body_y));
        peak_pts.push(Pos2::new(x, peak_y));
        if i + 1 == count {
            body_pts.push(Pos2::new(rect.right(), body_y));
            peak_pts.push(Pos2::new(rect.right(), peak_y));
        }
    }

    let bottom = rect.bottom();
    for pair in body_pts.windows(2) {
        let p0 = pair[0];
        let p1 = pair[1];
        if p0.y < bottom - 0.5 || p1.y < bottom - 0.5 {
            let poly = vec![p0, p1, Pos2::new(p1.x, bottom), Pos2::new(p0.x, bottom)];
            painter.add(egui::Shape::convex_polygon(poly, body_fill, Stroke::NONE));
        }
    }

    painter.add(egui::Shape::line(body_pts, Stroke::new(1.1_f32, body_line)));

    // Thin peak-hold trace drawn over the live RTA spectrum.
    painter.add(egui::Shape::line(peak_pts, Stroke::new(1.0_f32, peak_line)));
}

fn draw_eq_curves(
    painter: &egui::Painter,
    rect: Rect,
    eq: &ParametricEqSettings,
    selected_band_id: Option<u64>,
    bypassed: bool,
) {
    let sample_rate = 48_000.0_f64;
    let steps = 220_usize;
    let zero_y = db_to_y(0.0, rect);
    let mut curve_pts = Vec::with_capacity(steps + 1);
    let mut selected_pts = Vec::new();
    let selected_band = selected_band_id.and_then(|id| eq.bands.iter().find(|b| b.id == id));

    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = rect.left() + t * rect.width();
        let freq = x_to_freq(x, rect);
        let db = eq.magnitude_db_at(sample_rate, f64::from(freq));
        curve_pts.push(Pos2::new(x, db_to_y(db, rect)));

        if let Some(band) = selected_band {
            let single = ParametricEqSettings {
                bands: vec![band.clone()],
                invert_polarity: false,
            };
            let s_db = single.magnitude_db_at(sample_rate, f64::from(freq));
            selected_pts.push(Pos2::new(x, db_to_y(s_db, rect)));
        }
    }

    let curve_color = if bypassed {
        Theme::text_dim()
    } else {
        Theme::accent()
    };
    let fill_color = Color32::from_rgba_unmultiplied(
        curve_color.r(),
        curve_color.g(),
        curve_color.b(),
        if bypassed { 24 } else { 44 },
    );

    for pair in curve_pts.windows(2) {
        let p0 = pair[0];
        let p1 = pair[1];
        let poly = vec![p0, p1, Pos2::new(p1.x, zero_y), Pos2::new(p0.x, zero_y)];
        painter.add(egui::Shape::convex_polygon(poly, fill_color, Stroke::NONE));
    }

    if selected_pts.len() >= 2 && !bypassed {
        let sel_color = Theme::accent2();
        painter.add(egui::Shape::line(
            selected_pts,
            Stroke::new(
                1.2_f32,
                Color32::from_rgba_unmultiplied(sel_color.r(), sel_color.g(), sel_color.b(), 150),
            ),
        ));
    }

    if curve_pts.len() >= 2 {
        painter.add(egui::Shape::line(
            curve_pts,
            Stroke::new(2.0_f32, curve_color),
        ));
    }
}

fn draw_band_handles(
    painter: &egui::Painter,
    rect: Rect,
    eq: &ParametricEqSettings,
    selected_band_id: Option<u64>,
    bypassed: bool,
) {
    for (idx, band) in eq.bands.iter().enumerate() {
        let hx = freq_to_x(band.freq_hz, rect);
        let hy = if band.filter_type.uses_gain() {
            db_to_y(band.gain_db, rect)
        } else {
            db_to_y(0.0, rect)
        };
        let center = Pos2::new(hx, hy);
        let is_selected = selected_band_id == Some(band.id);
        let fill = if bypassed || !band.enabled {
            Theme::bg_panel()
        } else if is_selected {
            Theme::accent2()
        } else {
            Theme::accent()
        };
        let radius = if is_selected { 9.0 } else { 7.0 };
        painter.circle_filled(center, radius, fill);
        painter.circle_stroke(
            center,
            radius,
            Stroke::new(
                if is_selected { 2.0_f32 } else { 1.2_f32 },
                if is_selected {
                    Theme::text()
                } else {
                    Theme::bg_dark()
                },
            ),
        );
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            format!("{}", idx + 1),
            egui::FontId::proportional(9.5),
            Theme::contrasting_text_color(fill),
        );
    }
}

fn clamp_decay_interior_against_edge_filters(
    reverb: &crate::cue::ReverbSettings,
    skip_idx: Option<usize>,
    freq: f32,
) -> f32 {
    let mut min_f = 20.0_f32;
    let mut max_f = 20_000.0_f32;
    if let Some(first) = reverb.decay_nodes.first() {
        if skip_idx != Some(0) && first.filter_type == EqFilterType::Hpf {
            min_f = min_f.max((first.freq_hz * 1.02).min(19_900.0));
        }
    }
    if let Some(last) = reverb.decay_nodes.last() {
        let last_idx = reverb.decay_nodes.len().saturating_sub(1);
        if skip_idx != Some(last_idx) && last.filter_type == EqFilterType::Lpf {
            max_f = max_f.min((last.freq_hz / 1.02).max(21.0));
        }
    }
    if min_f > max_f {
        return (min_f + max_f) * 0.5;
    }
    freq.clamp(min_f, max_f)
}

fn clamp_decay_freq_preserving_outermost(
    reverb: &crate::cue::ReverbSettings,
    idx: usize,
    raw_freq: f32,
) -> f32 {
    let len = reverb.decay_nodes.len();
    let Some(node) = reverb.decay_nodes.get(idx) else {
        return raw_freq.clamp(20.0, 20_000.0);
    };
    if node.filter_type == EqFilterType::Hpf && len >= 2 {
        let ceiling = (reverb.decay_nodes[1].freq_hz / 1.02).clamp(20.0, 20_000.0);
        return raw_freq.clamp(20.0, ceiling);
    }
    if node.filter_type == EqFilterType::Lpf && len >= 2 {
        let floor = (reverb.decay_nodes[len - 2].freq_hz * 1.02).clamp(20.0, 20_000.0);
        return raw_freq.clamp(floor, 20_000.0);
    }
    clamp_decay_interior_against_edge_filters(reverb, Some(idx), raw_freq)
}

fn find_nearest_decay_node_handle(
    nodes: &[crate::cue::ReverbDecayNode],
    rect: Rect,
    pointer: Pos2,
    radius: f32,
) -> Option<u64> {
    let mut best: Option<(u64, f32)> = None;
    for node in nodes {
        let hy = decay_rate_to_y(
            if node.filter_type.uses_gain() {
                node.rate
            } else {
                1.0
            },
            rect,
        );
        let center = Pos2::new(freq_to_x(node.freq_hz, rect), hy);
        let dist = pointer.distance(center);
        if dist <= radius && best.is_none_or(|(_, d)| dist < d) {
            best = Some((node.id, dist));
        }
    }
    best.map(|(id, _)| id)
}

fn pick_free_decay_frequency(nodes: &[crate::cue::ReverbDecayNode]) -> f32 {
    for &freq in &[
        1_000.0_f32,
        250.0,
        4_000.0,
        120.0,
        8_000.0,
        500.0,
        2_000.0,
        63.0,
        12_000.0,
    ] {
        if nodes
            .iter()
            .all(|n| (n.freq_hz / freq).max(freq / n.freq_hz) > 1.15)
        {
            return freq;
        }
    }
    1_000.0
}

fn show_eq_band_inspector_row(
    ui: &mut egui::Ui,
    eq: &mut ParametricEqSettings,
    selected_band_id: &mut Option<u64>,
    empty_hint: &str,
    compact: bool,
) -> bool {
    let mut changed = false;
    let selected_idx = selected_band_id
        .and_then(|sid| eq.bands.iter().position(|b| b.id == sid))
        .or_else(|| (!eq.bands.is_empty()).then_some(0));

    let Some(idx) = selected_idx else {
        ui.label(
            egui::RichText::new(empty_hint)
                .small()
                .color(Theme::text_dim()),
        );
        return false;
    };

    let band_id = eq.bands[idx].id;
    *selected_band_id = Some(band_id);
    let can_hpf = eq.can_band_be_hpf(idx);
    let can_lpf = eq.can_band_be_lpf(idx);

    let render_inner = |ui: &mut egui::Ui| {
        ui.label(
            egui::RichText::new(format!("Band #{}", idx + 1))
                .strong()
                .color(Theme::text()),
        );
        if ui.checkbox(&mut eq.bands[idx].enabled, "On").changed() {
            changed = true;
        }

        ui.separator();

        for filter_type in [
            EqFilterType::Hpf,
            EqFilterType::LowShelf,
            EqFilterType::Bell,
            EqFilterType::HighShelf,
            EqFilterType::Lpf,
        ] {
            let allowed = match filter_type {
                EqFilterType::Hpf => can_hpf,
                EqFilterType::Lpf => can_lpf,
                _ => true,
            };
            let active = eq.bands[idx].filter_type == filter_type;
            let text = if compact {
                match filter_type {
                    EqFilterType::LowShelf => "LoSh",
                    EqFilterType::HighShelf => "HiSh",
                    _ => filter_type.label(),
                }
            } else {
                filter_type.label()
            };
            let btn = egui::Button::new(text).fill(if active {
                Theme::accent()
            } else {
                Theme::button_bg()
            });
            let resp = ui.add_enabled(allowed, btn);
            let resp = match filter_type {
                EqFilterType::Hpf if !allowed => resp.on_disabled_hover_text(
                    "HPF доступен только для крайней левой (самой низкочастотной) точки",
                ),
                EqFilterType::Lpf if !allowed => resp.on_disabled_hover_text(
                    "LPF доступен только для крайней правой (самой высокочастотной) точки",
                ),
                _ => resp,
            };
            if resp.clicked() {
                eq.bands[idx].filter_type = filter_type;
                if !filter_type.uses_gain() {
                    eq.bands[idx].gain_db = 0.0;
                }
                eq.normalize();
                changed = true;
            }
        }

        ui.separator();

        ui.label("Freq:");
        let mut freq = eq.bands[idx].freq_hz;
        if ui
            .add(
                egui::DragValue::new(&mut freq)
                    .range(20.0..=20_000.0)
                    .speed(1.0)
                    .suffix(" Hz")
                    .max_decimals(if compact { 0 } else { 1 }),
            )
            .changed()
        {
            eq.bands[idx].freq_hz = clamp_freq_preserving_outermost(eq, idx, freq);
            eq.normalize();
            changed = true;
        }

        let uses_gain = eq.bands[idx].filter_type.uses_gain();
        ui.label("Gain:");
        let mut gain = eq.bands[idx].gain_db;
        if ui
            .add_enabled(
                uses_gain,
                egui::DragValue::new(&mut gain)
                    .range(ParametricEqSettings::MIN_GAIN_DB..=ParametricEqSettings::MAX_GAIN_DB)
                    .speed(0.1)
                    .suffix(" dB")
                    .max_decimals(1),
            )
            .changed()
        {
            eq.bands[idx].gain_db = gain;
            changed = true;
        }

        ui.label("Q:");
        if ui
            .add(
                egui::DragValue::new(&mut eq.bands[idx].q)
                    .range(ParametricEqSettings::MIN_Q..=ParametricEqSettings::MAX_Q)
                    .speed(0.02)
                    .max_decimals(2),
            )
            .changed()
        {
            changed = true;
        }

        if ui
            .button(if compact { "Del" } else { "Delete Band" })
            .clicked()
        {
            eq.bands.retain(|b| b.id != band_id);
            eq.normalize();
            *selected_band_id = eq.bands.first().map(|b| b.id);
            changed = true;
        }
    };

    if compact {
        ui.horizontal(render_inner);
    } else {
        ui.horizontal_wrapped(render_inner);
    }

    changed
}

#[cfg(test)]
mod dynamics_window_stability_tests {
    use super::*;
    use crate::cue::{
        CompressorSettings, DelaySettings, LimiterSettings, ReverbDecayNode, ReverbSettings,
    };
    use uuid::Uuid;

    fn run_window_and_measure_sizes(mut slot: CueInsertSlot) -> Vec<Vec2> {
        let ctx = egui::Context::default();
        let target = EqWindowTarget::Cue {
            cue_id: Uuid::new_v4(),
            slot_id: slot.id,
        };
        let mut ui_state = CueInsertUiState {
            open_eq_window: Some(target),
            ..Default::default()
        };
        let mut sizes = Vec::new();
        for frame in 0..10 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                events: vec![egui::Event::PointerMoved(Pos2::new(
                    220.0 + (frame as f32) * 12.0,
                    220.0 + (frame as f32) * 8.0,
                ))],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                if matches!(slot.effect, CueInsertEffect::Delay(_)) {
                    show_delay_effect_window(
                        ctx,
                        target,
                        "Test",
                        true,
                        2,
                        &mut slot,
                        &mut ui_state,
                    );
                } else if matches!(slot.effect, CueInsertEffect::Reverb(_)) {
                    show_reverb_effect_window(
                        ctx,
                        target,
                        "Test",
                        true,
                        2,
                        &mut slot,
                        &mut ui_state,
                    );
                } else {
                    show_dynamics_effect_window(ctx, target, "Test", &mut slot, &mut ui_state);
                }
            });
            let win_id = egui::Id::new(("dynamics_window", target));
            let area_id = if matches!(
                slot.effect,
                CueInsertEffect::Delay(_) | CueInsertEffect::Reverb(_)
            ) {
                egui::Id::new(("parametric_eq_window", target))
            } else {
                win_id
            };
            let size = ctx
                .memory(|mem| mem.area_rect(area_id))
                .map(|r| r.size())
                .unwrap_or(Vec2::ZERO);
            sizes.push(size);
        }
        sizes
    }

    #[test]
    fn compressor_limiter_and_delay_windows_do_not_grow_across_mouse_moves() {
        let mut reverb_with_eq = ReverbSettings::default();
        reverb_with_eq
            .post_eq
            .bands
            .push(EqBand::new(1, EqFilterType::Hpf, 100.0, 0.0, 0.707));
        reverb_with_eq
            .post_eq
            .bands
            .push(EqBand::new(2, EqFilterType::Bell, 1_500.0, -3.5, 1.2));
        let effects = [
            CueInsertEffect::Compressor(CompressorSettings::default()),
            CueInsertEffect::Limiter(LimiterSettings::default()),
            CueInsertEffect::Delay(DelaySettings::default()),
            CueInsertEffect::Reverb(reverb_with_eq),
        ];
        for effect in effects {
            let sizes = run_window_and_measure_sizes(CueInsertSlot {
                id: 1,
                bypass: false,
                effect,
            });
            let baseline = sizes[3];
            for (idx, size) in sizes.iter().enumerate().skip(4) {
                assert!(
                    (size.x - baseline.x).abs() < 0.5 && (size.y - baseline.y).abs() < 0.5,
                    "Window grew on frame {idx}: baseline={baseline:?}, current={size:?}, all={sizes:?}"
                );
            }
        }

        // Sweep Delay Feedback / HPF / LPF values across extremes (mirroring visual plot drags)
        // using live Glass Theme button_padding so DragValue width never grows the window.
        let ctx = egui::Context::default();
        ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(6.0, 4.0);
            style.spacing.button_padding = egui::vec2(13.0, 8.0);
        });
        let target = EqWindowTarget::Cue {
            cue_id: Uuid::new_v4(),
            slot_id: 2,
        };
        let mut slot = CueInsertSlot {
            id: 2,
            bypass: false,
            effect: CueInsertEffect::Delay(DelaySettings::default()),
        };
        let mut ui_state = CueInsertUiState {
            open_eq_window: Some(target),
            ..Default::default()
        };
        let mut delay_sizes = Vec::new();
        for (idx, &(ms, fb, hpf, lpf)) in [
            (360.0_f32, 0.10_f32, 20.0_f32, 6_500.0_f32),
            (4_000.0, 0.98, 2_000.0, 20_000.0),
            (3_987.654, 0.35, 120.0, 200.0),
            (5.125, 0.95, 1_850.321, 19_876.543),
            (2_500.75, 0.50, 440.0, 12_345.67),
            (4_000.0, 0.98, 1_999.9, 20_000.0),
        ]
        .iter()
        .enumerate()
        {
            if let CueInsertEffect::Delay(ref mut d) = slot.effect {
                d.delay_ms = ms;
                d.feedback = fb;
                d.hpf_hz = hpf;
                d.lpf_hz = lpf;
            }
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                events: vec![egui::Event::PointerMoved(Pos2::new(
                    220.0 + (idx as f32) * 14.0,
                    220.0,
                ))],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                show_delay_effect_window(ctx, target, "Test", true, 2, &mut slot, &mut ui_state);
            });
            let area_id = egui::Id::new(("parametric_eq_window", target));
            delay_sizes.push(
                ctx.memory(|m| m.area_rect(area_id))
                    .map(|r| r.size())
                    .unwrap_or(Vec2::ZERO),
            );
        }
        let base_delay = delay_sizes[1];
        for (idx, sz) in delay_sizes.iter().enumerate().skip(2) {
            assert!(
                (sz.x - base_delay.x).abs() < 0.5 && (sz.y - base_delay.y).abs() < 0.5,
                "Delay window grew during HPF/LPF/Feedback sweep at step {idx}: base={base_delay:?}, cur={sz:?}"
            );
        }
    }

    #[test]
    fn compressor_threshold_across_full_range_never_panics() {
        let ctx = egui::Context::default();
        let target = EqWindowTarget::Cue {
            cue_id: Uuid::new_v4(),
            slot_id: 1,
        };
        for thr in [-60.0_f32, -24.0, -6.0, -3.0, -1.0, 0.0] {
            let mut slot = CueInsertSlot {
                id: 1,
                bypass: false,
                effect: CueInsertEffect::Compressor(CompressorSettings {
                    threshold_db: thr,
                    knee_db: 24.0,
                    ..CompressorSettings::default()
                }),
            };
            let mut ui_state = CueInsertUiState {
                open_eq_window: Some(target),
                ..Default::default()
            };
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                show_dynamics_effect_window(ctx, target, "Test", &mut slot, &mut ui_state);
            });
        }
    }

    #[test]
    fn reverb_window_does_not_resize_across_mode_or_selection_changes() {
        let ctx = egui::Context::default();
        // Match live Glass Theme spacing/button_padding to verify empty vs populated strip alignment.
        ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(6.0, 4.0);
            style.spacing.button_padding = egui::vec2(13.0, 8.0);
        });
        let target = EqWindowTarget::Cue {
            cue_id: Uuid::new_v4(),
            slot_id: 3,
        };
        let mut slot = CueInsertSlot {
            id: 3,
            bypass: false,
            effect: CueInsertEffect::Reverb(ReverbSettings::default()),
        };
        let mut ui_state = CueInsertUiState {
            open_eq_window: Some(target),
            ..Default::default()
        };
        let area_id = egui::Id::new(("parametric_eq_window", target));

        // Step through empty DecayRate, populated DecayRate (with Hpf/Bell/Lpf), empty PostEq, populated PostEq
        let mut recorded_sizes = Vec::new();
        for step in 0..8 {
            match step {
                0..=1 => {
                    ui_state.reverb_curve_mode = ReverbCurveEditMode::DecayRate;
                    ui_state.selected_reverb_node = None;
                }
                2..=3 => {
                    if let CueInsertEffect::Reverb(ref mut rev) = slot.effect {
                        if rev.decay_nodes.is_empty() {
                            rev.decay_nodes.push(ReverbDecayNode::with_filter(
                                1,
                                EqFilterType::Hpf,
                                120.0,
                                1.0,
                                1.4,
                            ));
                            rev.decay_nodes.push(ReverbDecayNode::with_filter(
                                2,
                                EqFilterType::Bell,
                                500.0,
                                1.5,
                                1.2,
                            ));
                            rev.decay_nodes.push(ReverbDecayNode::with_filter(
                                3,
                                EqFilterType::Lpf,
                                19_500.0,
                                1.0,
                                2.0,
                            ));
                            rev.normalize();
                        }
                    }
                    ui_state.reverb_curve_mode = ReverbCurveEditMode::DecayRate;
                    ui_state.selected_reverb_node = Some(ReverbDragHandle::DecayNode(2));
                }
                4..=5 => {
                    ui_state.reverb_curve_mode = ReverbCurveEditMode::PostEq;
                    ui_state.selected_band_id = None;
                }
                _ => {
                    if let CueInsertEffect::Reverb(ref mut rev) = slot.effect {
                        if rev.post_eq.bands.is_empty() {
                            rev.post_eq.bands.push(EqBand::new(
                                1,
                                EqFilterType::Hpf,
                                100.0,
                                0.0,
                                0.707,
                            ));
                            rev.post_eq.bands.push(EqBand::new(
                                2,
                                EqFilterType::Bell,
                                19_850.0,
                                -12.5,
                                4.5,
                            ));
                            rev.post_eq.normalize();
                        }
                    }
                    ui_state.reverb_curve_mode = ReverbCurveEditMode::PostEq;
                    ui_state.selected_band_id = Some(2);
                }
            }

            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                show_reverb_effect_window(ctx, target, "Test", true, 2, &mut slot, &mut ui_state);
            });
            recorded_sizes.push(
                ctx.memory(|m| m.area_rect(area_id))
                    .map(|r| r.size())
                    .unwrap_or(Vec2::ZERO),
            );
        }

        let baseline = recorded_sizes[1];
        for (idx, sz) in recorded_sizes.iter().enumerate().skip(2) {
            assert!(
                (sz.x - baseline.x).abs() < 0.5 && (sz.y - baseline.y).abs() < 0.5,
                "Reverb window resized across curve mode/selection at step {idx}: baseline={baseline:?}, current={sz:?}"
            );
        }
    }

    #[test]
    fn insert_chain_cards_stay_vertically_aligned() {
        let ctx = egui::Context::default();
        let cue_id = Uuid::new_v4();
        let mut inserts = vec![
            CueInsertSlot {
                id: 1,
                bypass: false,
                effect: CueInsertEffect::ParametricEq(ParametricEqSettings::default()),
            },
            CueInsertSlot {
                id: 2,
                bypass: false,
                effect: CueInsertEffect::Compressor(CompressorSettings::default()),
            },
            CueInsertSlot {
                id: 3,
                bypass: false,
                effect: CueInsertEffect::Delay(DelaySettings::default()),
            },
            CueInsertSlot {
                id: 4,
                bypass: false,
                effect: CueInsertEffect::Reverb(ReverbSettings::default()),
            },
        ];
        let mut ui_state = CueInsertUiState::default();
        let mut panel_heights = Vec::new();
        for _ in 0..4 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let resp = ui.vertical(|ui| {
                            show_insert_slots_strip(
                                ui,
                                &mut inserts,
                                EqWindowTarget::Cue { cue_id, slot_id: 0 },
                                &mut ui_state,
                            );
                        });
                        panel_heights.push(resp.response.rect.height());
                    });
                },
            );
        }
        assert!(
            panel_heights.last().copied().unwrap_or(0.0) <= 50.0,
            "Insert chain should stay on one flat 40px row without downward stepping: heights={panel_heights:?}"
        );
    }

    #[test]
    fn insert_chain_wraps_overflowing_effects_and_uses_plain_effect_names() {
        let ctx = egui::Context::default();
        let cue_id = Uuid::new_v4();
        let mut inserts = vec![
            CueInsertSlot {
                id: 1,
                bypass: true,
                effect: CueInsertEffect::ParametricEq(ParametricEqSettings::default()),
            },
            CueInsertSlot {
                id: 2,
                bypass: true,
                effect: CueInsertEffect::Compressor(CompressorSettings::default()),
            },
            CueInsertSlot {
                id: 3,
                bypass: false,
                effect: CueInsertEffect::Limiter(LimiterSettings::default()),
            },
            CueInsertSlot {
                id: 4,
                bypass: true,
                effect: CueInsertEffect::Delay(DelaySettings::default()),
            },
            CueInsertSlot {
                id: 5,
                bypass: false,
                effect: CueInsertEffect::Reverb(ReverbSettings::default()),
            },
            CueInsertSlot {
                id: 6,
                bypass: false,
                effect: CueInsertEffect::ParametricEq(ParametricEqSettings::default()),
            },
        ];
        let mut ui_state = CueInsertUiState::default();
        let mut wrapped_height = 0.0_f32;
        let mut last_output = None;
        for _ in 0..3 {
            let full_output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(520.0, 400.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let resp = ui.vertical(|ui| {
                            show_insert_slots_strip(
                                ui,
                                &mut inserts,
                                EqWindowTarget::Cue { cue_id, slot_id: 0 },
                                &mut ui_state,
                            );
                        });
                        wrapped_height = resp.response.rect.height();
                    });
                },
            );
            last_output = Some(full_output);
        }

        assert!(
            wrapped_height > 75.0,
            "Overflowing Insert strip should wrap to multiple rows instead of staying on one clipped row: height={wrapped_height}"
        );

        let mut texts = Vec::new();
        if let Some(output) = last_output {
            for clipped in output.shapes {
                if let egui::epaint::Shape::Text(text_shape) = clipped.shape {
                    texts.push(text_shape.galley.job.text.clone());
                }
            }
        }
        for label in ["Parametric EQ", "Compressor", "Limiter", "Delay", "Reverb"] {
            assert!(
                texts.iter().any(|t| t == label),
                "Expected plain effect label '{label}' in rendered texts: {texts:?}"
            );
        }
        assert!(
            texts.iter().all(|t| !t.contains("[BYPASS]")
                && !t.contains(":1")
                && !t.contains("dB)")
                && !t.contains("ms ·")),
            "Insert slot labels should omit parameter summaries and [BYPASS]: {texts:?}"
        );
    }

    #[test]
    fn suppressor_window_does_not_resize_across_mode_or_selection_changes() {
        let ctx = egui::Context::default();
        ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(6.0, 4.0);
            style.spacing.button_padding = egui::vec2(6.0, 3.0);
        });
        let cue_id = Uuid::new_v4();
        let target = EqWindowTarget::Cue { cue_id, slot_id: 1 };
        let mut slot = CueInsertSlot {
            id: 1,
            bypass: false,
            effect: CueInsertEffect::ResonanceSuppressor(ResonanceSuppressorSettings {
                bands: vec![
                    SuppressorBand::new(1, EqFilterType::Hpf, 140.0, 0.0, 1.4),
                    SuppressorBand::new(2, EqFilterType::Bell, 3_000.0, 8.0, 1.5),
                ],
                ..Default::default()
            }),
        };
        let mut ui_state = CueInsertUiState {
            open_eq_window: Some(target),
            selected_suppressor_band: None,
            ..Default::default()
        };

        let read_size = |ctx: &egui::Context| -> Vec2 {
            ctx.data(|d| d.get_temp::<Option<Rect>>(egui::Id::new("parametric_eq_window_rect")))
                .flatten()
                .map(|r| r.size())
                .unwrap_or(Vec2::ZERO)
        };

        for _ in 0..4 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                show_resonance_suppressor_window(ctx, target, "Sup", 2, &mut slot, &mut ui_state);
            });
        }
        let baseline = read_size(&ctx);
        assert!(baseline.x > 650.0 && baseline.y > 440.0);

        for idx in 0..4 {
            match idx {
                0 => {
                    ui_state.selected_suppressor_band = Some(2);
                }
                1 => {
                    if let CueInsertEffect::ResonanceSuppressor(sup) = &mut slot.effect {
                        sup.link_mode = SuppressorLinkMode::MidSide;
                        sup.mode = SuppressorMode::Hard;
                    }
                }
                2 => {
                    ui_state.selected_suppressor_band = None;
                }
                _ => {
                    if let CueInsertEffect::ResonanceSuppressor(sup) = &mut slot.effect {
                        sup.link_mode = SuppressorLinkMode::PerChannel;
                    }
                }
            }
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        events: vec![egui::Event::PointerMoved(Pos2::new(
                            300.0 + idx as f32 * 40.0,
                            300.0,
                        ))],
                        ..Default::default()
                    },
                    |ctx| {
                        show_resonance_suppressor_window(
                            ctx,
                            target,
                            "Sup",
                            2,
                            &mut slot,
                            &mut ui_state,
                        );
                    },
                );
            }
            let sz = read_size(&ctx);
            assert!(
                (sz.x - baseline.x).abs() < 0.5 && (sz.y - baseline.y).abs() < 0.5,
                "Resonance Suppressor window resized at step {idx}: baseline={baseline:?}, current={sz:?}"
            );
        }
    }
}
