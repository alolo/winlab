use crate::cue::{
    next_cue_send_id, Cue, CueSendSlot, CueType, FxReturnBus, SendTap, MAX_LOGICAL_FX_RETURNS,
    SEND_MAX_DB, SEND_MIN_DB,
};
use crate::ui::cue_insert::{
    show_fx_return_insert_slots_compact, CueInsertUiState, EqWindowTarget,
};
use crate::ui::inspector::{db_to_vol, vol_to_db, Inspector};
use crate::ui::theme::Theme;
use egui::{Id, Rect, RichText, Slider, Stroke, Vec2};
use std::collections::HashMap;
use uuid::Uuid;

const MIXER_STRIP_HEIGHT: f32 = 288.0;
const FADER_ROW_SIZE: Vec2 = Vec2::new(116.0, 116.0);
const FADER_HEIGHT: f32 = 116.0;

#[derive(Debug, Clone, Default)]
pub struct FxReturnsUiState {
    pub meters: HashMap<Uuid, f32>,
}

impl FxReturnsUiState {
    pub fn record_peak(&mut self, return_id: Uuid, peak: f32) {
        let peak = if peak.is_finite() {
            peak.clamp(0.0, 2.0)
        } else {
            0.0
        };
        let entry = self.meters.entry(return_id).or_insert(0.0);
        *entry = peak.max(*entry * 0.78);
    }

    pub fn decay_idle(&mut self) {
        for v in self.meters.values_mut() {
            *v *= 0.85;
            if *v < 1e-4 {
                *v = 0.0;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CueSendsPanelAction {
    pub changed: bool,
    pub open_fx_returns_tab: bool,
}

pub fn show_cue_sends_panel(
    ui: &mut egui::Ui,
    cue: Option<&mut Cue>,
    inherited_sends: &[(String, CueSendSlot)],
    fx_returns: &[FxReturnBus],
) -> CueSendsPanelAction {
    let mut action = CueSendsPanelAction::default();
    let Some(cue) = cue else {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new("Select an Audio Cue or Group to configure Sends")
                    .color(Theme::text_dim()),
            );
        });
        return action;
    };

    let is_group = matches!(&cue.cue_type, CueType::Group { .. });
    let is_audio = matches!(&cue.cue_type, CueType::Audio);
    if !is_audio && !is_group {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new("Sends are available only for Audio Cues and Groups")
                    .color(Theme::text_dim()),
            );
        });
        return action;
    }

    let heading_text = if is_group {
        format!("Group Send — {} {}", cue.number, cue.name)
    } else {
        format!("Send — {} {}", cue.number, cue.name)
    };

    ui.heading(
        RichText::new(heading_text)
            .strong()
            .color(Theme::accent_text()),
    );
    ui.horizontal(|ui| {
        let add_btn = ui.button("+ Add Send");
        let add_popup_id = ui.make_persistent_id(("cue_add_send_popup", cue.id));
        if add_btn.clicked() {
            if fx_returns.is_empty() {
                action.open_fx_returns_tab = true;
            } else {
                ui.memory_mut(|mem| mem.toggle_popup(add_popup_id));
            }
        }
        egui::popup_below_widget(
            ui,
            add_popup_id,
            &add_btn,
            egui::PopupCloseBehavior::CloseOnClick,
            |ui| {
                ui.set_min_width(180.0);
                for bus in fx_returns {
                    if ui.button(&bus.name).clicked() {
                        let next_id = next_cue_send_id(&cue.sends);
                        cue.sends.push(CueSendSlot::new(next_id, bus.id));
                        action.changed = true;
                        ui.memory_mut(|mem| mem.close_popup());
                    }
                }
            },
        );

        if fx_returns.is_empty() {
            ui.label(
                RichText::new("No FX Return buses yet — click '+ Add Send' to open FX Returns")
                    .small()
                    .color(Theme::text_dim()),
            );
        } else if is_group {
            ui.label(
                RichText::new(
                    "Sends from this Group feed child Audio Cues and return on each Cue's own device & outputs",
                )
                .small()
                .color(Theme::text_dim()),
            );
        }
    });

    if !inherited_sends.is_empty() {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Inherited from Group:")
                    .small()
                    .color(Theme::text_dim()),
            );
            for (group_label, send) in inherited_sends {
                let bus_name = fx_returns
                    .iter()
                    .find(|b| b.id == send.target_return_id)
                    .map(|b| b.name.as_str())
                    .unwrap_or("Missing FX Return");
                let status = if send.enabled {
                    format!("{:.1} dB · {}", send.level_db, send.tap.label())
                } else {
                    "Bypassed".to_string()
                };
                ui.label(
                    RichText::new(format!("[{group_label} -> {bus_name}: {status}]"))
                        .small()
                        .color(Theme::text_dim()),
                );
            }
        });
    }

    ui.add_space(6.0);
    if cue.sends.is_empty() {
        ui.label(
            RichText::new(
                "No Sends configured on this Cue. Click '+ Add Send' to route to an FX Return.",
            )
            .color(Theme::text_dim()),
        );
        return action;
    }

    let cue_id = cue.id;
    let strip_height = MIXER_STRIP_HEIGHT;
    let mut remove_idx: Option<usize> = None;

    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), strip_height + 16.0),
        egui::Layout::top_down(egui::Align::Min),
        |matrix_ui| {
            egui::ScrollArea::horizontal()
                .id_salt(("cue_sends_hscroll", cue_id))
                .auto_shrink([false, false])
                .show(matrix_ui, |ui| {
                    ui.set_min_height(strip_height);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                        for (idx, slot) in cue.sends.iter_mut().enumerate() {
                            let selected_bus_name = fx_returns
                                .iter()
                                .find(|b| b.id == slot.target_return_id)
                                .map(|b| b.name.clone())
                                .unwrap_or_else(|| "Missing Return".to_string());

                            Inspector::mixer_strip(ui, strip_height, |ui| {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(108.0, 24.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |hdr_ui| {
                                        hdr_ui.style_mut().spacing.item_spacing.x = 4.0;
                                        hdr_ui.style_mut().spacing.button_padding =
                                            Vec2::new(4.0, 2.0);
                                        egui::ComboBox::from_id_salt((
                                            "send_target",
                                            cue_id,
                                            slot.id,
                                        ))
                                        .width(76.0)
                                        .truncate()
                                        .selected_text(&selected_bus_name)
                                        .show_ui(
                                            hdr_ui,
                                            |ui| {
                                                for bus in fx_returns {
                                                    if ui
                                                        .selectable_value(
                                                            &mut slot.target_return_id,
                                                            bus.id,
                                                            &bus.name,
                                                        )
                                                        .changed()
                                                    {
                                                        action.changed = true;
                                                    }
                                                }
                                            },
                                        );
                                        if hdr_ui
                                            .small_button("X")
                                            .on_hover_text("Remove Send")
                                            .clicked()
                                        {
                                            remove_idx = Some(idx);
                                        }
                                    },
                                );

                                ui.label(
                                    RichText::new("Send level")
                                        .color(Theme::text_dim())
                                        .size(Theme::scaled_font_size(9.5)),
                                );

                                let slider_response = Inspector::vertical_fader(
                                    ui,
                                    &mut slot.level_db,
                                    SEND_MIN_DB..=SEND_MAX_DB,
                                    FADER_HEIGHT,
                                );
                                let reset_to_zero =
                                    Inspector::fader_double_clicked(ui, &slider_response);
                                let slider_changed = slider_response.changed() || reset_to_zero;
                                if reset_to_zero {
                                    slot.level_db = 0.0;
                                }
                                action.changed |= slider_changed;

                                ui.horizontal(|ui| {
                                    action.changed |= Inspector::gain_db_input(
                                        ui,
                                        Id::new(("cue_send_gain_db", cue_id, slot.id)),
                                        &mut slot.level_db,
                                        SEND_MIN_DB,
                                        SEND_MAX_DB,
                                        slider_changed,
                                    );
                                });

                                ui.separator();

                                if ui.checkbox(&mut slot.enabled, "Active").changed() {
                                    action.changed = true;
                                }

                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    ui.spacing_mut().button_padding = Vec2::new(6.0, 3.0);
                                    let btn_w = 40.0_f32;
                                    let btn_h = 22.0_f32;
                                    let total_w = btn_w * 2.0 + 6.0;
                                    let pad = ((ui.available_width() - total_w) * 0.5).max(0.0);
                                    ui.add_space(pad);
                                    if ui
                                        .add_sized(
                                            [btn_w, btn_h],
                                            egui::Button::new("Post")
                                                .selected(slot.tap == SendTap::PostFader)
                                                .min_size(Vec2::new(btn_w, btn_h)),
                                        )
                                        .on_hover_text("Post-Fader (follows Cue Volume & Fade)")
                                        .clicked()
                                    {
                                        slot.tap = SendTap::PostFader;
                                        action.changed = true;
                                    }
                                    if ui
                                        .add_sized(
                                            [btn_w, btn_h],
                                            egui::Button::new("Pre")
                                                .selected(slot.tap == SendTap::PreFader)
                                                .min_size(Vec2::new(btn_w, btn_h)),
                                        )
                                        .on_hover_text("Pre-Fader (before Cue Volume & Fade)")
                                        .clicked()
                                    {
                                        slot.tap = SendTap::PreFader;
                                        action.changed = true;
                                    }
                                });
                            });
                            ui.add_space(4.0);
                        }
                    });
                });
        },
    );

    if let Some(idx) = remove_idx {
        cue.sends.remove(idx);
        action.changed = true;
    }

    action
}

#[derive(Debug, Clone, Default)]
pub struct FxReturnsPanelOutcome {
    pub topology_changed: bool,
    pub mix_changed_bus: Option<Uuid>,
    pub inserts_changed_bus: Option<Uuid>,
    pub flush_bus: Option<Uuid>,
}

pub fn show_fx_returns_panel(
    ui: &mut egui::Ui,
    fx_returns: &mut Vec<FxReturnBus>,
    insert_ui: &mut CueInsertUiState,
    returns_ui: &FxReturnsUiState,
) -> FxReturnsPanelOutcome {
    let mut outcome = FxReturnsPanelOutcome::default();

    ui.heading(
        RichText::new("FX Returns")
            .strong()
            .color(Theme::accent_text()),
    );
    ui.horizontal(|ui| {
        let can_add = fx_returns.len() < MAX_LOGICAL_FX_RETURNS;
        if ui
            .add_enabled(can_add, egui::Button::new("+ Add FX Return"))
            .clicked()
        {
            let bus = FxReturnBus::new(format!("FX Return {}", fx_returns.len() + 1));
            fx_returns.push(bus);
            outcome.topology_changed = true;
        }
        ui.label(
            RichText::new(format!(
                "{} / {} buses",
                fx_returns.len(),
                MAX_LOGICAL_FX_RETURNS
            ))
            .small()
            .color(Theme::text_dim()),
        );
        ui.label(
            RichText::new(
                "Each FX Return automatically outputs to the sending Cue's own device and channels",
            )
            .small()
            .color(Theme::text_dim()),
        );
    });

    ui.add_space(6.0);

    if fx_returns.is_empty() {
        ui.label(
            RichText::new(
                "No FX Return buses configured. Click '+ Add FX Return' to create one, then add effects via '+' and route Audio Cue or Group Sends to it.",
            )
            .color(Theme::text_dim()),
        );
        return outcome;
    }

    let fx_strip_height = MIXER_STRIP_HEIGHT;
    let mut remove_idx: Option<usize> = None;

    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), fx_strip_height + 16.0),
        egui::Layout::top_down(egui::Align::Min),
        |matrix_ui| {
            egui::ScrollArea::horizontal()
                .id_salt("fx_returns_hscroll")
                .auto_shrink([false, false])
                .show(matrix_ui, |ui| {
                    ui.set_min_height(fx_strip_height);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                        for (idx, bus) in fx_returns.iter_mut().enumerate() {
                            let peak = returns_ui.meters.get(&bus.id).copied().unwrap_or(0.0);
                            Inspector::mixer_strip(ui, fx_strip_height, |ui| {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(108.0, 24.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |hdr_ui| {
                                        hdr_ui.style_mut().spacing.item_spacing.x = 4.0;
                                        hdr_ui.style_mut().spacing.button_padding =
                                            Vec2::new(4.0, 2.0);
                                        let name_resp = Theme::input_scope(hdr_ui, |ui| {
                                            ui.add(
                                                egui::TextEdit::singleline(&mut bus.name)
                                                    .desired_width(76.0)
                                                    .margin(Theme::text_edit_margin()),
                                            )
                                        });
                                        if name_resp.inner.lost_focus()
                                            && bus.name.trim().is_empty()
                                        {
                                            bus.name = format!("FX Return {}", idx + 1);
                                        }
                                        if hdr_ui
                                            .small_button("X")
                                            .on_hover_text("Delete FX Return bus")
                                            .clicked()
                                        {
                                            remove_idx = Some(idx);
                                        }
                                    },
                                );

                                if show_fx_return_insert_slots_compact(
                                    ui,
                                    &mut bus.inserts,
                                    EqWindowTarget::FxReturn {
                                        bus_id: bus.id,
                                        slot_id: 0,
                                    },
                                    insert_ui,
                                ) {
                                    outcome.inserts_changed_bus = Some(bus.id);
                                }

                                ui.label(
                                    RichText::new("Return")
                                        .color(Theme::text_dim())
                                        .size(Theme::scaled_font_size(9.5)),
                                );

                                let mut return_db = vol_to_db(bus.volume).clamp(-60.0, 12.0);
                                let mut slider_changed = false;
                                ui.allocate_ui_with_layout(
                                    FADER_ROW_SIZE,
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |row_ui| {
                                        row_ui.spacing_mut().slider_width = FADER_HEIGHT;
                                        let fader_w = row_ui
                                            .text_style_height(&egui::TextStyle::Body)
                                            .max(row_ui.spacing().interact_size.y);
                                        let left_pad =
                                            ((row_ui.available_width() - fader_w) * 0.5).max(0.0);
                                        row_ui.add_space(left_pad);

                                        let slider = Slider::new(&mut return_db, -60.0..=12.0)
                                            .vertical()
                                            .show_value(false);
                                        let slider_response = row_ui.add(slider);
                                        let reset_to_zero = Inspector::fader_double_clicked(
                                            row_ui,
                                            &slider_response,
                                        );
                                        slider_changed = slider_response.changed() || reset_to_zero;
                                        if reset_to_zero {
                                            return_db = 0.0;
                                        }
                                        if slider_changed {
                                            bus.volume = db_to_vol(return_db);
                                            outcome.mix_changed_bus = Some(bus.id);
                                        }
                                        row_ui.add_space(8.0);
                                        draw_vertical_meter(row_ui, peak, 100.0);
                                    },
                                );

                                ui.horizontal(|ui| {
                                    if Inspector::gain_db_input(
                                        ui,
                                        Id::new(("fx_return_gain_db", bus.id)),
                                        &mut return_db,
                                        -60.0,
                                        12.0,
                                        slider_changed,
                                    ) {
                                        bus.volume = db_to_vol(return_db);
                                        outcome.mix_changed_bus = Some(bus.id);
                                    }
                                });

                                ui.separator();

                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let pad = ((ui.available_width() - 98.0) * 0.5).max(0.0);
                                    ui.add_space(pad);
                                    if ui.checkbox(&mut bus.muted, "Mute").changed() {
                                        outcome.mix_changed_bus = Some(bus.id);
                                    }
                                    if ui
                                        .small_button("Flush")
                                        .on_hover_text(
                                            "Clear ringing reverb/delay tails and reset FX DSP state immediately (keeps effects)",
                                        )
                                        .clicked()
                                    {
                                        outcome.flush_bus = Some(bus.id);
                                    }
                                });
                            });
                            ui.add_space(4.0);
                        }
                    });
                });
        },
    );

    if let Some(idx) = remove_idx {
        let removed = fx_returns.remove(idx);
        if let Some(EqWindowTarget::FxReturn { bus_id, .. }) = insert_ui.open_eq_window {
            if bus_id == removed.id {
                insert_ui.open_eq_window = None;
                insert_ui.selected_band_id = None;
            }
        }
        outcome.topology_changed = true;
    }

    outcome
}

fn draw_vertical_meter(ui: &mut egui::Ui, peak: f32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(8.0, height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, Theme::bg_dark());
    if peak > 0.001 {
        let db = (20.0 * peak.log10()).clamp(-60.0, 0.0);
        let norm = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        let fill_h = (rect.height() * norm).max(2.0);
        let fill_rect = Rect::from_min_max(egui::pos2(rect.min.x, rect.max.y - fill_h), rect.max);
        let color = if peak >= 0.95 {
            Theme::meter_red()
        } else if peak >= 0.55 {
            Theme::meter_yellow()
        } else {
            Theme::meter_green()
        };
        painter.rect_filled(fill_rect, 2.0, color);
    }
    painter.rect_stroke(
        rect,
        2.0,
        Stroke::new(1.0_f32, Theme::border()),
        egui::StrokeKind::Inside,
    );
}
