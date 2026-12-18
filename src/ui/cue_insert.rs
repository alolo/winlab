use crate::audio::dsp::rta::{
    rta_bin_band_hz, RtaSpectrumFrame, RTA_BIN_COUNT, RTA_MAX_DB, RTA_MIN_DB,
};
use crate::cue::{
    Cue, CueInsertEffect, CueInsertSlot, CueState, CueType, EqBand, EqFilterType,
    ParametricEqSettings,
};
use crate::ui::theme::Theme;
use egui::{Color32, Pos2, Rect, Sense, Stroke, Vec2};
use std::time::{Duration, Instant};
use uuid::Uuid;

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

#[derive(Debug, Clone, Default)]
pub struct CueInsertUiState {
    pub open_eq_window: Option<(Uuid, u64)>,
    pub selected_band_id: Option<u64>,
    pub dragging_band_id: Option<u64>,
    pub rta: RtaVisualState,
}

impl CueInsertUiState {
    pub fn active_rta_cue_id(&self) -> Option<Uuid> {
        if self.rta.enabled {
            self.open_eq_window.map(|(cue_id, _)| cue_id)
        } else {
            None
        }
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
                egui::RichText::new("Post-Volume / Fade → Insert → I/O Routing")
                    .small()
                    .color(Theme::text_dim()),
            );
        });
        ui.add_space(8.0);

        let mut remove_slot_idx: Option<usize> = None;
        let slot_count = cue.inserts.len();
        egui::ScrollArea::horizontal()
            .id_salt(("cue_insert_chain", cue_id))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (idx, slot) in cue.inserts.iter_mut().enumerate() {
                        let is_open = state.open_eq_window == Some((cue_id, slot.id));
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

                        egui::Frame::new()
                            .fill(bg)
                            .stroke(frame_stroke)
                            .corner_radius(6.0)
                            .inner_margin(egui::Margin::symmetric(8, 6))
                            .show(ui, |ui| {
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
                                    if ui
                                        .add(bypass_btn)
                                        .on_hover_text("Bypass this Insert slot")
                                        .clicked()
                                    {
                                        slot.bypass = !slot.bypass;
                                        changed = true;
                                    }

                                    let summary = match &slot.effect {
                                        CueInsertEffect::ParametricEq(eq) => {
                                            let active_bands =
                                                eq.bands.iter().filter(|b| b.enabled).count();
                                            let mut parts =
                                                format!("{} ({active_bands})", slot.label());
                                            if eq.invert_polarity {
                                                parts.push_str(" · Ø");
                                            }
                                            if slot.bypass {
                                                parts.push_str(" [BYPASS]");
                                            }
                                            parts
                                        }
                                    };
                                    let effect_btn = egui::Button::new(
                                        egui::RichText::new(summary).color(if slot.bypass {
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
                                    if ui
                                        .add(effect_btn)
                                        .on_hover_text("Open Parametric EQ window")
                                        .clicked()
                                    {
                                        state.open_eq_window = Some((cue_id, slot.id));
                                        let CueInsertEffect::ParametricEq(eq) = &slot.effect;
                                        state.selected_band_id = eq.bands.first().map(|b| b.id);
                                    }

                                    if ui
                                        .small_button("×")
                                        .on_hover_text("Remove Insert")
                                        .clicked()
                                    {
                                        remove_slot_idx = Some(idx);
                                    }
                                });
                            });

                        if idx + 1 < slot_count {
                            ui.label(egui::RichText::new("→").color(Theme::text_dim()));
                        }
                    }

                    if !cue.inserts.is_empty() {
                        ui.add_space(4.0);
                    }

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
                                    if ui.button("Parametric EQ").clicked() {
                                        let slot_id = cue.next_insert_slot_id();
                                        cue.inserts.push(CueInsertSlot {
                                            id: slot_id,
                                            bypass: false,
                                            effect: CueInsertEffect::ParametricEq(
                                                ParametricEqSettings::default(),
                                            ),
                                        });
                                        state.open_eq_window = Some((cue_id, slot_id));
                                        state.selected_band_id = None;
                                        changed = true;
                                        ui.close_menu();
                                    }
                                    if ui.button("Parametric EQ (HPF + 3 Bands)").clicked() {
                                        let slot_id = cue.next_insert_slot_id();
                                        let mut eq = ParametricEqSettings {
                                            bands: vec![
                                                EqBand::new(1, EqFilterType::Hpf, 80.0, 0.0, 0.707),
                                                EqBand::new(2, EqFilterType::Bell, 350.0, 0.0, 1.0),
                                                EqBand::new(
                                                    3,
                                                    EqFilterType::Bell,
                                                    2_500.0,
                                                    0.0,
                                                    1.0,
                                                ),
                                            ],
                                            invert_polarity: false,
                                        };
                                        eq.normalize();
                                        cue.inserts.push(CueInsertSlot {
                                            id: slot_id,
                                            bypass: false,
                                            effect: CueInsertEffect::ParametricEq(eq),
                                        });
                                        state.open_eq_window = Some((cue_id, slot_id));
                                        state.selected_band_id = Some(2);
                                        changed = true;
                                        ui.close_menu();
                                    }
                                },
                            )
                        })
                        .inner;
                    add_menu
                        .response
                        .on_hover_text("Add effect to Insert chain");
                });
            });

        if let Some(remove_idx) = remove_slot_idx {
            let removed = cue.inserts.remove(remove_idx);
            if state.open_eq_window == Some((cue_id, removed.id)) {
                state.open_eq_window = None;
                state.selected_band_id = None;
            }
            changed = true;
        }
    });

    changed
}

pub fn show_parametric_eq_window(
    ctx: &egui::Context,
    cue: Option<&mut Cue>,
    state: &mut CueInsertUiState,
) -> bool {
    let Some((target_cue_id, slot_id)) = state.open_eq_window else {
        state.rta.reset_for_cue(None);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), None::<Rect>));
        return false;
    };
    let Some(cue) = cue.filter(|c| c.id == target_cue_id && matches!(c.cue_type, CueType::Audio))
    else {
        state.open_eq_window = None;
        state.rta.reset_for_cue(None);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), None::<Rect>));
        return false;
    };
    let is_rendering_audio = matches!(
        cue.state,
        CueState::Playing | CueState::FadingIn | CueState::FadingOut
    );
    state
        .rta
        .tick(target_cue_id, is_rendering_audio, Instant::now());
    let cue_title = if cue.number.trim().is_empty() {
        cue.name.clone()
    } else {
        format!("{} · {}", cue.number, cue.name)
    };
    let Some(slot) = cue.inserts.iter_mut().find(|s| s.id == slot_id) else {
        state.open_eq_window = None;
        state.rta.reset_for_cue(None);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), None::<Rect>));
        return false;
    };
    let CueInsertEffect::ParametricEq(eq) = &mut slot.effect;
    eq.normalize();

    let mut open = true;
    let mut changed = false;

    let win_resp = egui::Window::new(format!("Parametric EQ — {cue_title}"))
        .id(egui::Id::new(("parametric_eq_window", target_cue_id, slot_id)))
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
                let pol_btn = egui::Button::new(
                    egui::RichText::new("Ø Polarity")
                        .strong()
                        .color(if eq.invert_polarity {
                            Theme::contrasting_text_color(pol_bg)
                        } else {
                            Theme::text()
                        }),
                )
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
                let byp_text = if slot.bypass {
                    "BYPASSED"
                } else {
                    "Bypass"
                };
                let byp_btn = egui::Button::new(
                    egui::RichText::new(byp_text)
                        .strong()
                        .color(if slot.bypass {
                            Theme::contrasting_text_color(byp_bg)
                        } else {
                            Theme::text()
                        }),
                )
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
                    eq.bands.push(EqBand::new(
                        new_id,
                        EqFilterType::Bell,
                        new_freq,
                        0.0,
                        1.0,
                    ));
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

                ui.separator();

                let rta_bg = if state.rta.enabled {
                    Theme::accent()
                } else {
                    Theme::button_bg()
                };
                let rta_btn = egui::Button::new(
                    egui::RichText::new("RTA")
                        .strong()
                        .color(if state.rta.enabled {
                            Theme::contrasting_text_color(rta_bg)
                        } else {
                            Theme::text()
                        }),
                )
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

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "{} bands · Mix 100%",
                            eq.bands.len()
                        ))
                        .small()
                        .color(Theme::text_dim()),
                    );
                });
            });

            ui.add_space(6.0);

            // Interactive FabFilter-style response plot
            let avail_w = ui.available_width().max(320.0);
            let plot_h = (ui.available_height() - 88.0).clamp(180.0, 380.0);
            let (plot_rect, response) = ui.allocate_exact_size(
                Vec2::new(avail_w, plot_h),
                Sense::click_and_drag(),
            );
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
            draw_rta_spectrum(&painter, plot_rect, &state.rta);
            draw_eq_curves(&painter, plot_rect, eq, state.selected_band_id, slot.bypass);

            // Handle plot interactions: select, drag, double-click add, right-click delete, wheel Q
            let pointer_pos = response.interact_pointer_pos();
            if response.double_clicked() {
                if let Some(pos) = pointer_pos {
                    let mut freq = x_to_freq(pos.x, plot_rect);
                    let gain = y_to_db(pos.y, plot_rect);
                    freq = clamp_interior_against_edge_filters(eq, None, freq);
                    let new_id = eq.next_band_id();
                    eq.bands.push(EqBand::new(
                        new_id,
                        EqFilterType::Bell,
                        freq,
                        gain,
                        1.0,
                    ));
                    eq.normalize();
                    state.selected_band_id = Some(new_id);
                    changed = true;
                }
            }

            if response.drag_started() || response.clicked() {
                if let Some(pos) = pointer_pos {
                    if let Some(hit_id) = find_nearest_band_handle(eq, plot_rect, pos, 14.0) {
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
                        let clamped_freq =
                            clamp_freq_preserving_outermost(eq, idx, raw_freq);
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
                    if let Some(hit_id) = find_nearest_band_handle(eq, plot_rect, pos, 14.0) {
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
                        .and_then(|pos| find_nearest_band_handle(eq, plot_rect, pos, 16.0))
                        .or(state.selected_band_id);
                    if let Some(bid) = target_id {
                        if let Some(band) = eq.bands.iter_mut().find(|b| b.id == bid) {
                            let mult = if scroll_y > 0.0 { 1.08 } else { 1.0 / 1.08 };
                            band.q = (band.q * mult).clamp(
                                ParametricEqSettings::MIN_Q,
                                ParametricEqSettings::MAX_Q,
                            );
                            state.selected_band_id = Some(bid);
                            changed = true;
                        }
                    }
                }
            }

            draw_band_handles(&painter, plot_rect, eq, state.selected_band_id, slot.bypass);

            ui.add_space(6.0);

            // Bottom bar: Selected band controls & HPF/LPF boundary-enforced selector
            let selected_idx = state
                .selected_band_id
                .and_then(|sid| eq.bands.iter().position(|b| b.id == sid))
                .or_else(|| (!eq.bands.is_empty()).then_some(0));

            if let Some(idx) = selected_idx {
                let band_id = eq.bands[idx].id;
                state.selected_band_id = Some(band_id);
                let can_hpf = eq.can_band_be_hpf(idx);
                let can_lpf = eq.can_band_be_lpf(idx);

                ui.horizontal_wrapped(|ui| {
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
                        let btn = egui::Button::new(filter_type.label()).fill(if active {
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
                                .max_decimals(1),
                        )
                        .changed()
                    {
                        eq.bands[idx].freq_hz =
                            clamp_freq_preserving_outermost(eq, idx, freq);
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
                                .range(
                                    ParametricEqSettings::MIN_GAIN_DB
                                        ..=ParametricEqSettings::MAX_GAIN_DB,
                                )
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
                                .range(0.1..=18.0)
                                .speed(0.02)
                                .max_decimals(2),
                        )
                        .changed()
                    {
                        changed = true;
                    }

                    if ui.button("Delete Band").clicked() {
                        eq.bands.retain(|b| b.id != band_id);
                        eq.normalize();
                        state.selected_band_id = eq.bands.first().map(|b| b.id);
                        changed = true;
                    }
                });
            } else {
                ui.label(
                    egui::RichText::new(
                        "Double-click on the frequency graph or click '+ Add Band' to create an EQ band.",
                    )
                    .color(Theme::text_dim()),
                );
            }
        });

    if !open {
        state.open_eq_window = None;
        state.dragging_band_id = None;
        state.rta.reset_for_cue(None);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), None::<Rect>));
    } else {
        let eq_rect = win_resp.as_ref().map(|r| r.response.rect);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("parametric_eq_window_rect"), eq_rect));
    }

    changed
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
        let radius = if is_selected { 8.5 } else { 6.5 };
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
