// src/ui/inspector.rs — вкладки нижней панели: Inspector, Timing & Triggers,
// Playback, I/O Routing и MIDI

use crate::audio::engine::AudioEngine;
use crate::cue::{
    shared_stereo_output_destinations, ContinueMode, Cue, CueColor, CueType, FadeCurve, GroupMode,
    MidiMessageKind, OscCueArg,
};
use crate::midi::input::MidiOutputManager;
use crate::ui::theme::Theme;
use egui::*;
use rfd::FileDialog;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub struct Inspector;

fn display_path_for_inspector(path: &Path) -> String {
    let display = path.to_string_lossy();
    if let Some(unc_path) = display.strip_prefix(r"\\?\UNC\") {
        normalize_display_separators(&format!(r"\\{unc_path}"), true)
    } else if let Some(normal_path) = display.strip_prefix(r"\\?\") {
        normalize_display_separators(normal_path, false)
    } else {
        normalize_display_separators(&display, display.starts_with(r"\\"))
    }
}

fn normalize_display_separators(path: &str, preserve_unc_prefix: bool) -> String {
    let mut normalized = String::with_capacity(path.len());
    let mut previous_was_separator = false;

    for character in path.chars() {
        if character == '\\' {
            let is_unc_prefix = preserve_unc_prefix && normalized.len() < 2;
            if previous_was_separator && !is_unc_prefix {
                continue;
            }
            previous_was_separator = true;
        } else {
            previous_was_separator = false;
        }
        normalized.push(character);
    }

    normalized
}

fn inspector_notes_editor_size(
    available_width: f32,
    available_height: f32,
    preferred_size: Vec2,
) -> Vec2 {
    const COLUMN_GAP: f32 = 6.0;
    const MIN_WIDTH: f32 = 120.0;
    const MIN_HEIGHT: f32 = 48.0;

    let max_width = (available_width - COLUMN_GAP).max(1.0);
    let max_height = available_height.max(1.0);
    let min_width = MIN_WIDTH.min(max_width);
    let min_height = MIN_HEIGHT.min(max_height);

    Vec2::new(
        preferred_size.x.clamp(min_width, max_width),
        preferred_size.y.clamp(min_height, max_height),
    )
}

pub(crate) fn show_bounded_notes_editor(
    ui: &mut Ui,
    scroll_id: impl std::hash::Hash,
    notes: &mut String,
    outer_size: Vec2,
    hint_text: &str,
) -> Rect {
    let margin = Theme::text_edit_margin();
    let margin_x = f32::from(margin.left + margin.right);
    let margin_y = f32::from(margin.top + margin.bottom);
    let inner_w = (outer_size.x - margin_x).max(1.0);
    let inner_h = (outer_size.y - margin_y).max(1.0);

    egui::Frame::NONE
        .fill(ui.visuals().extreme_bg_color)
        .inner_margin(margin)
        .corner_radius(ui.visuals().widgets.inactive.corner_radius)
        .show(ui, |ui| {
            ui.set_min_size(vec2(inner_w, inner_h));
            ui.set_max_size(vec2(inner_w, inner_h));
            egui::ScrollArea::vertical()
                .id_salt(scroll_id)
                .auto_shrink([false, false])
                .min_scrolled_height(0.0)
                .min_scrolled_width(0.0)
                .max_width(inner_w)
                .max_height(inner_h)
                .show(ui, |ui| {
                    let text_w = ui.available_width().max(1.0);
                    ui.add_sized(
                        vec2(text_w, inner_h),
                        TextEdit::multiline(notes)
                            .frame(false)
                            .desired_width(text_w)
                            .desired_rows(1)
                            .hint_text(hint_text),
                    );
                });
        })
        .response
        .rect
}

fn show_resizable_inspector_notes(ui: &mut Ui, cue_id: Uuid, notes: &mut String) {
    const RESIZE_GRIP_SIZE: f32 = 14.0;

    let default_size = vec2(490.0, 70.0);
    let size_id = Id::new(("inspector_notes_editor_size", cue_id));
    let resize_id = Id::new(("inspector_notes_editor_resize", cue_id));
    let drag_start_id = resize_id.with("start");
    let preferred_size = ui
        .ctx()
        .data(|data| data.get_temp::<Vec2>(size_id))
        .unwrap_or(default_size);
    let available_width = ui.available_width();
    // The Inspector lives inside a vertical ScrollArea. Use the visible clip
    // below this field as the current height limit, but retain the preferred
    // size separately so enlarging the application restores the user's size.
    let available_height = (ui.clip_rect().bottom() - ui.cursor().top()).max(1.0);
    let editor_size =
        inspector_notes_editor_size(available_width, available_height, preferred_size);

    let editor_rect = show_bounded_notes_editor(
        ui,
        ("inspector_notes_scroll", cue_id),
        notes,
        editor_size,
        "Notes for selected event…",
    );

    let handle_rect = Rect::from_min_size(
        editor_rect.right_bottom() - vec2(RESIZE_GRIP_SIZE, RESIZE_GRIP_SIZE),
        vec2(RESIZE_GRIP_SIZE, RESIZE_GRIP_SIZE),
    )
    .intersect(ui.clip_rect());
    let resize_response = ui.interact(handle_rect, resize_id, Sense::drag());

    if resize_response.drag_started() {
        let pointer = ui
            .ctx()
            .pointer_latest_pos()
            .unwrap_or(handle_rect.center());
        ui.ctx()
            .data_mut(|data| data.insert_temp(drag_start_id, (editor_size, pointer)));
    }
    if resize_response.dragged() {
        if let (Some((start_size, start_pointer)), Some(pointer)) = (
            ui.ctx()
                .data(|data| data.get_temp::<(Vec2, Pos2)>(drag_start_id)),
            ui.ctx().pointer_latest_pos(),
        ) {
            let requested_size = start_size + (pointer - start_pointer);
            let resized =
                inspector_notes_editor_size(available_width, available_height, requested_size);
            ui.ctx().data_mut(|data| data.insert_temp(size_id, resized));
        }
        ui.ctx().set_cursor_icon(CursorIcon::ResizeNwSe);
    } else if resize_response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeNwSe);
    }
    if resize_response.drag_stopped() {
        ui.ctx()
            .data_mut(|data| data.remove_temp::<(Vec2, Pos2)>(drag_start_id));
    }

    let grip_color = if resize_response.hovered() || resize_response.dragged() {
        Theme::accent()
    } else {
        Theme::text_dim()
    };
    let painter = ui.painter();
    for offset in [4.0_f32, 8.0, 12.0] {
        painter.line_segment(
            [
                pos2(editor_rect.right() - offset, editor_rect.bottom() - 2.0),
                pos2(editor_rect.right() - 2.0, editor_rect.bottom() - offset),
            ],
            Stroke::new(1.0_f32, grip_color),
        );
    }
}

#[derive(Debug, Clone)]
pub enum InspectorAction {
    SetAudioFile(PathBuf),
    CaptureCueHotkey,
    ClearCueHotkey,
}

impl Inspector {
    /// Main event properties: identity and event-specific target/content.
    pub fn show_inspector(
        ui: &mut Ui,
        cue: &mut Cue,
        cue_targets: &[(Uuid, String, Option<std::path::PathBuf>)],
        all_cues: &[(Uuid, String)],
    ) -> Option<InspectorAction> {
        let mut action = None;
        ui.columns(2, |cols| {
                    // Колонка 1: Identity & Color
                    Self::section(&mut cols[0], "Identity", |ui| {
                        Self::field(ui, "Number", |ui| {
                            ui.add(TextEdit::singleline(&mut cue.number).margin(Theme::text_edit_margin()).desired_width(70.0));
                        });
                        Self::field(ui, "Name", |ui| {
                            ui.add(TextEdit::singleline(&mut cue.name).margin(Theme::text_edit_margin()).desired_width(180.0));
                        });
                        Self::field(ui, "Color", |ui| {

                                egui::ComboBox::from_id_salt("inspector_color")
                                .selected_text(cue.color.label())
                                .show_ui(ui, |ui| {
                                    for c in CueColor::ALL {
                                        ui.selectable_value(&mut cue.color, *c, c.label());
                                    }
                                });

                        });
                        Self::field(ui, "Notes", |ui| {
                            show_resizable_inspector_notes(ui, cue.id, &mut cue.notes);
                        });
                    });

                    // Колонка 2: Специфичные настройки типа события (Target / Group / File)
                    Self::section(&mut cols[1], "Event Target / Content", |ui| {
                        let cue_id = cue.id;
                        match &mut cue.cue_type {
                            CueType::Audio => {
                                let file_exists = cue.file_path.is_file();
                                let fname = if cue.file_path.as_os_str().is_empty() {
                                    "No audio file assigned".to_string()
                                } else {
                                    display_path_for_inspector(&cue.file_path)
                                };
                                ui.label(
                                    RichText::new(fname)
                                        .color(if file_exists {
                                            Theme::text_dim()
                                        } else {
                                            Theme::error_text()
                                        })
                                        .size(Theme::scaled_font_size(11.0)),
                                )
                                .on_hover_text(if file_exists {
                                    "Audio file is available"
                                } else {
                                    "Audio file is missing. Locate it or replace it."
                                });
                                ui.horizontal(|ui| {
                                    let button_label = if file_exists {
                                        "Replace File…"
                                    } else {
                                        "Locate File…"
                                    };
                                    if ui.button(button_label).clicked() {
                                        if let Some(path) = FileDialog::new()
                                            .add_filter(
                                                "Audio",
                                                &["wav", "mp3", "flac", "ogg", "aiff", "aif", "m4a"],
                                            )
                                            .pick_file()
                                        {
                                            action = Some(InspectorAction::SetAudioFile(path));
                                        }
                                    }
                                    if !file_exists {
                                        ui.colored_label(
                                            Theme::error_text(),
                                            "Missing media",
                                        );
                                    }
                                });
                                ui.label(
                                    RichText::new(format!(
                                        "Duration: {}",
                                        crate::ui::cue_table::format_duration(cue.duration_secs)
                                    ))
                                    .color(Theme::accent_text())
                                    .monospace(),
                                );
                            }

                            CueType::Play { target_id } => {
                                let mut all_active = false;
                                Self::target_selector(
                                    ui, target_id, &mut all_active, false,
                                    &mut cue.file_path, cue_targets,
                                );
                            }

                            CueType::Pause { target_id, all_active }
                            | CueType::Stop { target_id, all_active } => {
                                Self::target_selector(
                                    ui, target_id, all_active, true,
                                    &mut cue.file_path, cue_targets,
                                );
                            }

                            CueType::Fade {
                                target_id,
                                all_active,
                                fade_in,
                                duration_secs,
                                stop_on_finish,
                                target_volume,
                                fade_curve,
                                custom_fade_points,
                            } => {
                                Self::target_selector(
                                    ui, target_id, all_active, true,
                                    &mut cue.file_path, cue_targets,
                                );
                                ui.add_space(6.0);

                                if ui.available_width() >= 540.0 {
                                    ui.columns(2, |cols| {
                                        Self::show_fade_event_controls(
                                            &mut cols[0],
                                            cue_id,
                                            fade_in,
                                            duration_secs,
                                            stop_on_finish,
                                            target_volume,
                                            fade_curve,
                                        );
                                        Self::show_fade_curve_graph(
                                            &mut cols[1],
                                            *fade_curve,
                                            *fade_in,
                                            custom_fade_points,
                                        );
                                    });
                                } else {
                                    Self::show_fade_event_controls(
                                        ui,
                                        cue_id,
                                        fade_in,
                                        duration_secs,
                                        stop_on_finish,
                                        target_volume,
                                        fade_curve,
                                    );
                                    Self::show_fade_curve_graph(
                                        ui,
                                        *fade_curve,
                                        *fade_in,
                                        custom_fade_points,
                                    );
                                }
                            }

CueType::Group { mode, children, fade_in_secs, fade_out_secs } => {
    ui.horizontal(|ui| {
        ui.label("Mode:");
        Theme::input_scope(ui, |ui| {
            egui::ComboBox::from_id_salt("group_mode")
            .selected_text(mode.label())
            .show_ui(ui, |ui| {
                for m in GroupMode::ALL {
                    ui.selectable_value(mode, m.clone(), m.label());
                }
            });
        });
    });

    match mode {
        GroupMode::Normal => {
            ui.label(RichText::new(
                "Normal: triggers only the first child, then follows \
                 auto-continue/auto-follow chain of children."
            ).color(Theme::text_dim()).size(Theme::scaled_font_size(11.0)));
        }
        GroupMode::Playlist => {
            ui.label(RichText::new(
                "Playlist: plays children sequentially. Each child waits for its pre-wait, playback completion, and post-wait."
            ).color(Theme::text_dim()).size(Theme::scaled_font_size(11.0)));

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Group Fade In:");
                Theme::input_scope(ui, |ui| {
                    ui.add(
                        DragValue::new(fade_in_secs)
                            .range(0.0..=60.0)
                            .speed(0.05)
                            .suffix(" s"),
                    );
                });
            });
            ui.horizontal(|ui| {
                ui.label("Group Fade Out:");
                Theme::input_scope(ui, |ui| {
                    ui.add(
                        DragValue::new(fade_out_secs)
                            .range(0.0..=60.0)
                            .speed(0.05)
                            .suffix(" s"),
                    );
                });
            });
        }
        GroupMode::AllCues => {
            ui.label(RichText::new(
                "All Cues: starts every child simultaneously. Each child observes its own pre-wait; the group completes after all children and their post-waits."
            ).color(Theme::text_dim()).size(Theme::scaled_font_size(11.0)));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Group Fade In:");
                Theme::input_scope(ui, |ui| {
                    ui.add(
                        DragValue::new(fade_in_secs)
                            .range(0.0..=60.0)
                            .speed(0.05)
                            .suffix(" s"),
                    );
                });
            });
            ui.horizontal(|ui| {
                ui.label("Group Fade Out:");
                Theme::input_scope(ui, |ui| {
                    ui.add(
                        DragValue::new(fade_out_secs)
                            .range(0.0..=60.0)
                            .speed(0.05)
                            .suffix(" s"),
                    );
                });
            });
        }
        GroupMode::Timeline => {
            ui.label(RichText::new(
                "Timeline: all children are scheduled from the group's GO time. Each Pre-Wait is an absolute offset; Post-Wait and Auto-Continue/Auto-Follow do not control the timeline. Edit event lengths and timing in the Timeline tab."
            ).color(Theme::text_dim()).size(Theme::scaled_font_size(11.0)));
        }
    }

    ui.add_space(6.0);
    ui.label(RichText::new(format!(
        "Children: {} (drag cues onto the group row in the table to add, or use context menu)",
        children.len()
    )).color(Theme::accent_text()).size(Theme::scaled_font_size(11.0)));

    // Список детей только для справки (без чекбоксов)
    egui::ScrollArea::vertical()
        .id_salt(("group_children_scroll", cue_id))
        .max_height(90.0)
        .show(ui, |ui| {
        for (cid, clabel) in all_cues {
            if *cid == cue_id { continue; }
            if children.contains(cid) {
                ui.label(RichText::new(format!("  • {}", clabel))
                    .color(Theme::text_dim()).size(Theme::scaled_font_size(11.0)));
            }
        }
    });
}

                            CueType::Midi { .. } => {
                                ui.label(
                                    RichText::new("Switch to the '🎹 MIDI' tab to configure MIDI parameters and raw hex code.")
                                        .color(Theme::accent_text())
                                        .size(Theme::scaled_font_size(11.5)),
                                );
                            }

                            CueType::Comment { text } => {
                                ui.label(
                                    RichText::new("Comment cues are passive markers. GO skips them without triggering an event.")
                                        .color(Theme::text_dim())
                                        .size(Theme::scaled_font_size(11.0)),
                                );
                                ui.add_space(6.0);
                                ui.label(RichText::new("Comment text").color(Theme::accent_text()).strong());
                                let comment_width = ui.available_width();
                                Theme::input_scope(ui, |ui| {
                                    ui.add(
                                        TextEdit::multiline(text).margin(Theme::text_edit_margin())
                                            .desired_width(comment_width)
                                            .desired_rows(6)
                                            .hint_text("Write a stage direction, reminder or show note…"),
                                    );
                                });
                            }

                            CueType::Osc { address, args } => {
                                Self::field(ui, "Address", |ui| {
                                    ui.add(
                                        TextEdit::singleline(address).margin(Theme::text_edit_margin())
                                            .hint_text("/show/cue/go")
                                            .desired_width(220.0),
                                    );
                                });
                                ui.add_space(6.0);
                                ui.label(RichText::new("Arguments").color(Theme::accent_text()).strong());
                                let mut remove_index = None;
                                for (index, arg) in args.iter_mut().enumerate() {
                                    ui.push_id(("osc_arg", cue_id, index), |ui| {
                                        ui.horizontal(|ui| {
                                            Theme::input_scope(ui, |ui| {
                                                egui::ComboBox::from_id_salt("osc_arg_type")
                                                .width(86.0)
                                                .selected_text(arg.label())
                                                .show_ui(ui, |ui| {
                                                    if ui.selectable_label(matches!(arg, OscCueArg::Int(_)), "Integer").clicked() {
                                                        *arg = OscCueArg::Int(0);
                                                    }
                                                    if ui.selectable_label(matches!(arg, OscCueArg::Float(_)), "Float").clicked() {
                                                        *arg = OscCueArg::Float(0.0);
                                                    }
                                                    if ui.selectable_label(matches!(arg, OscCueArg::String(_)), "String").clicked() {
                                                        *arg = OscCueArg::String(String::new());
                                                    }
                                                    if ui.selectable_label(matches!(arg, OscCueArg::Bool(_)), "Boolean").clicked() {
                                                        *arg = OscCueArg::Bool(true);
                                                    }
                                                });
                                            });
                                            match arg {
                                                OscCueArg::Int(value) => {
                                                    Theme::input_scope(ui, |ui| {
                                                        ui.add(DragValue::new(value));
                                                    });
                                                }
                                                OscCueArg::Float(value) => {
                                                    Theme::input_scope(ui, |ui| {
                                                        ui.add(DragValue::new(value).speed(0.05));
                                                    });
                                                }
                                                OscCueArg::String(value) => {
                                                    Theme::input_scope(ui, |ui| {
                                                        ui.add(TextEdit::singleline(value).margin(Theme::text_edit_margin()).desired_width(110.0));
                                                    });
                                                }
                                                OscCueArg::Bool(value) => { ui.checkbox(value, "True"); }
                                            }
                                            if ui.small_button("×").clicked() {
                                                remove_index = Some(index);
                                            }
                                        });
                                    });
                                }
                                if let Some(index) = remove_index {
                                    args.remove(index);
                                }
                                ui.horizontal(|ui| {
                                    if ui.button("+ Integer").clicked() { args.push(OscCueArg::Int(0)); }
                                    if ui.button("+ Float").clicked() { args.push(OscCueArg::Float(0.0)); }
                                    if ui.button("+ String").clicked() { args.push(OscCueArg::String(String::new())); }
                                    if ui.button("+ Boolean").clicked() { args.push(OscCueArg::Bool(true)); }
                                });
                                ui.label(
                                    RichText::new("The event sends this OSC message through the configured global send address.")
                                        .color(Theme::text_dim())
                                        .size(Theme::scaled_font_size(10.5)),
                                );
                            }
                        }
                    });
                });

        action
    }

    fn target_selector(
        ui: &mut Ui,
        target_id: &mut Option<Uuid>,
        all_active: &mut bool,
        allow_all_active: bool,
        cue_file_path: &mut std::path::PathBuf,
        cue_targets: &[(Uuid, String, Option<std::path::PathBuf>)],
    ) {
        let selected_label = target_id
            .and_then(|id| cue_targets.iter().find(|(tid, _, _)| *tid == id))
            .map(|(_, label, _)| label.as_str())
            .unwrap_or(if allow_all_active && *all_active {
                "All Active"
            } else {
                "None"
            });

        ui.label(
            RichText::new("Target Cue / Group:")
                .color(Theme::text_dim())
                .size(Theme::scaled_font_size(11.0)),
        );
        Theme::input_scope(ui, |ui| {
            egui::ComboBox::from_id_salt("target_cue_or_group")
                .width(240.0)
                .selected_text(selected_label)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(target_id.is_none() && !*all_active, "None")
                        .clicked()
                    {
                        *target_id = None;
                        *all_active = false;
                        cue_file_path.clear();
                    }
                    if allow_all_active && ui.selectable_label(*all_active, "All Active").clicked()
                    {
                        *target_id = None;
                        *all_active = true;
                        cue_file_path.clear();
                    }
                    for (tid, label, file_path) in cue_targets {
                        if ui
                            .selectable_label(*target_id == Some(*tid), label)
                            .clicked()
                        {
                            *target_id = Some(*tid);
                            *all_active = false;
                            if let Some(path) = file_path {
                                *cue_file_path = path.clone();
                            }
                        }
                    }
                });
        });
    }

    /// Dedicated tab shared by all event types for timing, continuation and time-trigger
    /// settings.
    pub fn show_timing_triggers(
        ui: &mut Ui,
        cue: &mut Cue,
        capturing_hotkey: bool,
    ) -> Option<InspectorAction> {
        let mut action = None;
        ui.columns(2, |cols| {
            Self::section(&mut cols[0], "Timing & Continue", |ui| {
                Self::field(ui, "Pre-Wait", |ui| {
                    ui.add(
                        DragValue::new(&mut cue.pre_wait_secs)
                            .range(0.0..=3600.0)
                            .speed(0.1)
                            .custom_formatter(|value, _| {
                                crate::ui::cue_table::format_timecode(value)
                            })
                            .custom_parser(crate::ui::cue_table::parse_timecode),
                    );
                });
                Self::field(ui, "Post-Wait", |ui| {
                    ui.add(
                        DragValue::new(&mut cue.post_wait_secs)
                            .range(0.0..=3600.0)
                            .speed(0.1)
                            .custom_formatter(|value, _| {
                                crate::ui::cue_table::format_timecode(value)
                            })
                            .custom_parser(crate::ui::cue_table::parse_timecode),
                    );
                });
                Self::field(ui, "Continue", |ui| {
                    egui::ComboBox::from_id_salt("inspector_continue")
                        .selected_text(cue.continue_mode.label())
                        .show_ui(ui, |ui| {
                            for mode in ContinueMode::ALL {
                                ui.selectable_value(
                                    &mut cue.continue_mode,
                                    mode.clone(),
                                    mode.label(),
                                );
                            }
                        });
                });
                Self::field(ui, "Hotkey", |ui| {
                    ui.horizontal(|ui| {
                        let button_label = if capturing_hotkey {
                            "Press a key…"
                        } else {
                            cue.hotkey.as_deref().unwrap_or("Assign…")
                        };
                        if ui.button(button_label).clicked() {
                            action = Some(InspectorAction::CaptureCueHotkey);
                        }
                        if cue.hotkey.is_some() && ui.small_button("Clear").clicked() {
                            action = Some(InspectorAction::ClearCueHotkey);
                        }
                    });
                    if capturing_hotkey {
                        ui.label(
                            RichText::new(
                                "Press a key combination · Esc to cancel · Backspace to clear",
                            )
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(10.5)),
                        );
                    }
                });
            });

            Self::section(&mut cols[1], "Time Triggers", |ui| {
                let is_comment = matches!(&cue.cue_type, CueType::Comment { .. });
                ui.add_enabled_ui(!is_comment, |ui| {
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut cue.time_trigger_enabled, "Daily");
                        ui.label("Local time:");
                        Theme::input_scope(ui, |ui| {
                            ui.add(
                                TextEdit::singleline(&mut cue.time_trigger_time)
                                    .margin(Theme::text_edit_margin_with_padding(2_i8))
                                    .desired_width(86.0)
                                    .hint_text("HH:MM"),
                            );
                        });
                    });
                });
                if is_comment {
                    ui.label(
                        RichText::new("Comment cues cannot be started by a time trigger.")
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(10.5)),
                    );
                } else if chrono::NaiveTime::parse_from_str(&cue.time_trigger_time, "%H:%M")
                    .is_err()
                    && chrono::NaiveTime::parse_from_str(&cue.time_trigger_time, "%H:%M:%S")
                        .is_err()
                {
                    ui.colored_label(
                        Theme::error_text(),
                        "Use 24-hour HH:MM (or HH:MM:SS), e.g. 19:30.",
                    );
                } else {
                    ui.label(
                        RichText::new(if cue.time_trigger_enabled {
                            "Runs once per day using the computer's local clock."
                        } else {
                            "Trigger is disabled."
                        })
                        .color(Theme::text_dim())
                        .size(Theme::scaled_font_size(10.5)),
                    );
                }
            });
        });
        action
    }

    /// Playback controls for audio cues.
    pub fn show_playback(ui: &mut Ui, cue: &mut Cue) -> (bool, bool, bool) {
        let mut volume_changed = false;
        let mut time_pitch_changed = false;
        let mut fade_settings_changed = false;
        let fade_duration_limit = cue.playback_fade_duration_limit_secs();
        if !cue.fade_in_secs.is_finite() || cue.fade_in_secs < 0.0 {
            cue.fade_in_secs = 0.0;
            fade_settings_changed = true;
        } else if cue.fade_in_secs > fade_duration_limit {
            cue.fade_in_secs = fade_duration_limit;
            fade_settings_changed = true;
        }
        if !cue.fade_out_secs.is_finite() || cue.fade_out_secs < 0.0 {
            cue.fade_out_secs = 0.0;
            fade_settings_changed = true;
        } else if cue.fade_out_secs > fade_duration_limit {
            cue.fade_out_secs = fade_duration_limit;
            fade_settings_changed = true;
        }

        // Keep the two related control groups side by side, matching the
        // multi-column layout used by the main Inspector.
        ui.columns(2, |cols| {
            Self::section(&mut cols[0], "Levels & Envelope", |ui| {
                if ui.available_width() >= 540.0 {
                    ui.columns(2, |fade_cols| {
                        Self::show_playback_fade_controls(
                            &mut fade_cols[0],
                            cue,
                            fade_duration_limit,
                            &mut volume_changed,
                            &mut fade_settings_changed,
                        );
                        let curve = cue.fade_curve;
                        fade_settings_changed |= Self::show_fade_curve_graph(
                            &mut fade_cols[1],
                            curve,
                            true,
                            &mut cue.custom_fade_points,
                        );
                    });
                } else {
                    Self::show_playback_fade_controls(
                        ui,
                        cue,
                        fade_duration_limit,
                        &mut volume_changed,
                        &mut fade_settings_changed,
                    );
                    let curve = cue.fade_curve;
                    fade_settings_changed |= Self::show_fade_curve_graph(
                        ui,
                        curve,
                        true,
                        &mut cue.custom_fade_points,
                    );
                }
            });

            Self::section(&mut cols[1], "Time & Pitch", |ui| {
                Self::field(ui, "Playback speed", |ui| {
                    if ui
                        .add(
                            DragValue::new(&mut cue.time_pitch.speed)
                                .range(0.1..=4.0)
                                .speed(0.1)
                                .fixed_decimals(1)
                                .suffix("×"),
                        )
                        .changed()
                    {
                        cue.time_pitch.speed =
                            ((cue.time_pitch.speed * 10.0).round() / 10.0).clamp(0.1, 4.0);
                        time_pitch_changed = true;
                    }
                });
                Self::field(ui, "Speed mode", |ui| {
                    if Theme::contrast_checkbox(
                        ui,
                        &mut cue.time_pitch.preserve_pitch_on_speed_change,
                        "Preserve pitch (time-stretch)",
                    )
                    .on_hover_text(
                        "On: speed changes duration but keeps pitch. Off: pitch follows speed (varispeed).",
                    )
                    .changed()
                    {
                        time_pitch_changed = true;
                    }
                });

                let mut semitones = (cue.time_pitch.pitch_cents / 100.0).trunc() as i32;
                let mut cents = (cue.time_pitch.pitch_cents - semitones as f32 * 100.0) as i32;
                Self::field(ui, "Pitch shift", |ui| {
                    ui.horizontal(|ui| {
                        let semitones_changed = ui
                            .add(
                                DragValue::new(&mut semitones)
                                    .range(-24..=24)
                                    .speed(1)
                                    .suffix(" st"),
                            )
                            .changed();
                        let cents_changed = ui
                            .add(
                                DragValue::new(&mut cents)
                                    .range(-99..=99)
                                    .speed(1)
                                    .suffix(" cents"),
                            )
                            .changed();
                        if semitones_changed || cents_changed {
                            cue.time_pitch.pitch_cents =
                                ((semitones * 100 + cents.clamp(-99, 99)) as f32)
                                    .clamp(-2400.0, 2400.0);
                            time_pitch_changed = true;
                        }
                    });
                });
                Self::field(ui, "Pitch mode", |ui| {
                    if Theme::contrast_checkbox(
                        ui,
                        &mut cue.time_pitch.pitch_shift_changes_speed,
                        "Varispeed: pitch shift also changes duration",
                    )
                    .on_hover_text(
                        "On: pitch shift also changes playback speed and duration. Off: pitch changes without changing duration.",
                    )
                    .changed()
                    {
                        time_pitch_changed = true;
                    }
                });
                ui.label(
                    RichText::new("Speed: 0.1× steps · Pitch: semitones + fine cents. Waveform automation is edited in the Waveform tab.")
                        .color(Theme::text_dim())
                        .size(Theme::scaled_font_size(10.5)),
                );
            });
        });

        (volume_changed, time_pitch_changed, fade_settings_changed)
    }

    fn source_channel_short_name(input_channels: usize, source_index: usize) -> String {
        match input_channels {
            1 => "Mono".to_string(),
            2 => (if source_index == 0 { "L" } else { "R" }).to_string(),
            6 => ["L", "R", "C", "LFE", "Ls", "Rs"]
                .get(source_index)
                .copied()
                .unwrap_or("Ch")
                .to_string(),
            8 => ["L", "R", "C", "LFE", "Ls", "Rs", "Lb", "Rb"]
                .get(source_index)
                .copied()
                .unwrap_or("Ch")
                .to_string(),
            _ => format!("Ch {}", source_index + 1),
        }
    }

    /// Per-track output routing. Each hardware output is a vertical strip with
    /// its own output trim and a checkbox for every source channel, allowing
    /// fan-out and downmixing in one compact horizontal matrix.
    pub fn show_io_routing(ui: &mut Ui, cue: Option<&mut Cue>, audio: &mut AudioEngine) -> bool {
        let Some(cue) = cue else {
            ui.label(
                RichText::new("Select an audio cue to configure its channel routing")
                    .color(Theme::text_dim()),
            );
            return false;
        };
        if !matches!(&cue.cue_type, CueType::Audio) {
            ui.label(
                RichText::new("Select an audio cue to configure its channel routing")
                    .color(Theme::text_dim()),
            );
            return false;
        }
        if cue.audio_channels == 0 {
            ui.label(
                RichText::new("Audio channel count has not been detected for this file yet.")
                    .color(Theme::text_dim()),
            );
            return false;
        }

        let mut changed = false;
        let cue_id = cue.id;
        let playback_engine = audio.playback_engine();
        let global_device = if playback_engine.supports_backend(audio.backend) {
            format!("{} — {}", audio.backend.short_label(), audio.current_device)
        } else {
            "ASIO required".to_string()
        };
        let mut selected_device = cue.io.output_device.clone();
        let mut selected_backend = selected_device.as_ref().map(|_| {
            cue.io
                .output_backend
                .or_else(|| {
                    cue.io
                        .output_device_id
                        .as_deref()
                        .and_then(|id| audio.device_registry.find_by_id(id))
                        .map(|endpoint| endpoint.backend)
                })
                .unwrap_or(audio.backend)
        });
        let mut selected_device_id = cue.io.output_device_id.clone();

        // Migrate older projects that stored only the backend/name pair.
        if selected_device_id.is_none() {
            if let (Some(device_name), Some(backend)) =
                (selected_device.as_deref(), selected_backend)
            {
                selected_device_id = audio.registered_endpoint_id(backend, device_name);
            }
        }

        let selected_route_is_unsupported =
            selected_backend.is_some_and(|backend| !playback_engine.supports_backend(backend));
        let selected_endpoint_label = if selected_route_is_unsupported {
            "Saved route unavailable — Sparse requires ASIO".to_string()
        } else {
            selected_device.as_ref().map_or_else(
                || format!("Global default ({})", global_device),
                |device_name| {
                    selected_device_id
                        .as_deref()
                        .and_then(|id| audio.device_registry.find_by_id(id))
                        .map(|endpoint| endpoint.label())
                        .unwrap_or_else(|| {
                            format!(
                                "{} — {} (not in registry)",
                                selected_backend.unwrap_or(audio.backend).short_label(),
                                device_name
                            )
                        })
                },
            )
        };

        ui.horizontal(|ui| {
            ui.label("Output device");
            Theme::input_scope(ui, |ui| {
                egui::ComboBox::from_id_salt(("cue_output_device", cue_id))
                    .width(350.0)
                    .selected_text(&selected_endpoint_label)
                    .show_ui(ui, |ui| {
                        ui.add_enabled_ui(playback_engine.supports_backend(audio.backend), |ui| {
                            if ui
                                .selectable_label(
                                    selected_device.is_none(),
                                    format!("Global default ({})", global_device),
                                )
                                .clicked()
                            {
                                selected_device = None;
                                selected_backend = None;
                                selected_device_id = None;
                            }
                        });

                        for endpoint in audio.device_registry.endpoints().to_vec() {
                            if !playback_engine.supports_backend(endpoint.backend) {
                                continue;
                            }
                            let selected = selected_device_id.as_deref()
                                == Some(endpoint.id.as_str())
                                || (selected_device_id.is_none()
                                    && selected_device.as_deref()
                                        == Some(endpoint.device_name.as_str())
                                    && selected_backend == Some(endpoint.backend));
                            let label = endpoint.label();
                            ui.add_enabled_ui(endpoint.is_available(), |ui| {
                                let response = ui.selectable_label(selected, label);
                                if response.clicked() {
                                    selected_device = Some(endpoint.device_name.clone());
                                    selected_backend = Some(endpoint.backend);
                                    selected_device_id = Some(endpoint.id.clone());
                                }
                            });
                        }
                    });
            });
        });

        if let Some(endpoint_id) = selected_device_id.as_deref() {
            if let Some(resolved_name) = audio.resolve_registered_endpoint_name(endpoint_id) {
                selected_device = Some(resolved_name);
            }
        } else if selected_backend == Some(audio.backend) {
            if let Some(device_name) = selected_device.as_deref() {
                if let Some(resolved_name) = audio.resolve_output_device_name(device_name) {
                    selected_device = Some(resolved_name);
                }
            }
        }

        if selected_device != cue.io.output_device
            || selected_backend != cue.io.output_backend
            || selected_device_id != cue.io.output_device_id
        {
            let endpoint_available = selected_device.as_deref().is_some_and(|device_name| {
                audio.registered_endpoint_available(
                    selected_backend.unwrap_or(audio.backend),
                    selected_device_id.as_deref(),
                    device_name,
                )
            });
            if endpoint_available && selected_backend == Some(audio.backend) {
                if let Some(device_name) = selected_device.as_deref() {
                    audio.refresh_output_device_info(device_name);
                }
            }
            cue.io.output_device = selected_device;
            cue.io.output_backend = selected_backend;
            cue.io.output_device_id = selected_device_id;
            changed = true;
        }

        if let Some(device_name) = cue.io.output_device.as_deref() {
            let route_backend = cue
                .io
                .output_backend
                .or_else(|| {
                    cue.io
                        .output_device_id
                        .as_deref()
                        .and_then(|id| audio.device_registry.find_by_id(id))
                        .map(|endpoint| endpoint.backend)
                })
                .unwrap_or(audio.backend);
            if !audio.registered_endpoint_available(
                route_backend,
                cue.io.output_device_id.as_deref(),
                device_name,
            ) {
                ui.colored_label(
                    Theme::warning_text(),
                    format!(
                        "{} — {} is currently unavailable. The saved route is retained and will become available when the device reconnects.",
                        route_backend.short_label(),
                        device_name
                    ),
                );
                return changed;
            }
        }

        let route_backend = cue
            .io
            .output_backend
            .or_else(|| {
                cue.io
                    .output_device_id
                    .as_deref()
                    .and_then(|id| audio.device_registry.find_by_id(id))
                    .map(|endpoint| endpoint.backend)
            })
            .unwrap_or(audio.backend);
        let route_device_name = cue
            .io
            .output_device
            .clone()
            .or_else(|| {
                cue.io
                    .output_device_id
                    .as_deref()
                    .and_then(|id| audio.device_registry.find_by_id(id))
                    .filter(|endpoint| endpoint.backend == route_backend)
                    .map(|endpoint| endpoint.device_name.clone())
            })
            .unwrap_or_else(|| audio.current_device.clone());
        let registered_route_id =
            if cue.io.output_device_id.is_none() && cue.io.output_device.is_some() {
                audio.registered_endpoint_id(route_backend, &route_device_name)
            } else {
                None
            };
        let route_endpoint_id = cue
            .io
            .output_device_id
            .clone()
            .or(registered_route_id)
            .or_else(|| {
                cue.io
                    .output_device
                    .is_none()
                    .then(|| audio.current_device_id.clone())
            });
        let output_channels = audio
            .output_channels_for_endpoint(
                route_backend,
                route_endpoint_id.as_deref(),
                Some(&route_device_name),
            )
            .max(1);
        let input_channels = cue.audio_channels;
        let default_route_channels = audio.default_route_channels_for_source_endpoint(
            route_backend,
            route_endpoint_id.as_deref(),
            Some(&route_device_name),
            input_channels,
        );
        let routes_before_endpoint_validation = cue.io.channel_routes.clone();
        cue.io.ensure_channel_routes_with_defaults(
            input_channels,
            output_channels,
            &default_route_channels,
        );
        changed |= cue.io.channel_routes != routes_before_endpoint_validation;
        let output_order = audio.output_channel_display_order_for_endpoint(
            route_backend,
            route_endpoint_id.as_deref(),
            Some(&route_device_name),
        );

        let format = match input_channels {
            1 => "Mono",
            2 => "Stereo",
            6 => "5.1",
            8 => "7.1",
            _ => "Multichannel",
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} · {} source channels · {} hardware outputs",
                    format, input_channels, output_channels
                ))
                .strong()
                .color(Theme::accent_text()),
            );
            ui.label(
                RichText::new("Select one or more source channels for each output.")
                    .color(Theme::text_dim())
                    .size(Theme::scaled_font_size(10.5)),
            );
        });
        ui.add_space(6.0);

        // One horizontal scroll area owns the entire matrix. The master is the
        // first item in that content, so stale nested-scroll offsets cannot leave
        // a large empty region before the faders.
        let mut output_gains_db = cue.io.output_gains_db.clone();
        let routing_matrix_height = (240.0 + input_channels as f32 * 24.0).max(270.0);
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), routing_matrix_height),
            egui::Layout::top_down(egui::Align::Min),
            |matrix_ui| {
                egui::ScrollArea::horizontal()
                    .id_salt((
                        "io_routing_matrix_v5",
                        cue_id,
                        cue.io.output_device.clone(),
                        input_channels,
                        output_channels,
                    ))
                    .auto_shrink([false, false])
                    .show(matrix_ui, |ui| {
                        ui.set_min_height(routing_matrix_height);
                        ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                            // Master is a full-width channel strip like OUT 1/2/... .
                            // Its checkboxes enable/disable individual source channels
                            // before they are routed to hardware outputs.
                            Self::mixer_strip(ui, routing_matrix_height, |ui| {
                                ui.label(RichText::new("MASTER").strong().color(Theme::text()));
                                ui.add_sized(
                                    [108.0, 28.0],
                                    Label::new(
                                        RichText::new("All source channels")
                                            .color(Theme::text_dim())
                                            .size(Theme::scaled_font_size(9.5)),
                                    )
                                    .wrap(),
                                );
                                ui.label(
                                    RichText::new("Cue trim")
                                        .color(Theme::text_dim())
                                        .size(Theme::scaled_font_size(9.5)),
                                );
                                let mut master_db = vol_to_db(cue.volume);
                                let slider_response =
                                    Self::vertical_fader(ui, &mut master_db, -60.0..=6.0, 116.0);
                                let reset_to_zero =
                                    Self::fader_double_clicked(ui, &slider_response);
                                let slider_changed = slider_response.changed() || reset_to_zero;
                                if reset_to_zero {
                                    master_db = 0.0;
                                }
                                if slider_changed {
                                    cue.volume = db_to_vol(master_db);
                                    changed = true;
                                }
                                ui.horizontal(|ui| {
                                    if Self::gain_db_input(
                                        ui,
                                        Id::new(("io_master_gain_db", cue_id)),
                                        &mut master_db,
                                        -60.0,
                                        6.0,
                                        slider_changed,
                                    ) {
                                        cue.volume = db_to_vol(master_db);
                                        changed = true;
                                    }
                                });
                                ui.separator();

                                for (source_index, route) in cue
                                    .io
                                    .channel_routes
                                    .iter_mut()
                                    .enumerate()
                                    .take(input_channels)
                                {
                                    let label = Self::source_channel_short_name(
                                        input_channels,
                                        source_index,
                                    );
                                    let mut active = route.master_enabled;
                                    if ui.checkbox(&mut active, label).changed() {
                                        route.master_enabled = active;
                                        changed = true;
                                    }
                                }
                            });

                            ui.separator();

                            for (logical_index, output_index) in
                                output_order.iter().copied().enumerate()
                            {
                                let Some(output_gain_db) = output_gains_db.get_mut(logical_index)
                                else {
                                    continue;
                                };
                                Self::mixer_strip(ui, routing_matrix_height, |ui| {
                                    ui.label(
                                        RichText::new(format!("OUT {}", logical_index + 1))
                                            .strong()
                                            .color(Theme::text()),
                                    );
                                    ui.add_sized(
                                        [108.0, 28.0],
                                        Label::new(
                                            RichText::new(audio.output_channel_label_for_endpoint(
                                                route_backend,
                                                route_endpoint_id.as_deref(),
                                                Some(&route_device_name),
                                                output_index,
                                            ))
                                            .color(Theme::text_dim())
                                            .size(Theme::scaled_font_size(9.5)),
                                        )
                                        .wrap(),
                                    );
                                    ui.label(
                                        RichText::new("Cue trim")
                                            .color(Theme::text_dim())
                                            .size(Theme::scaled_font_size(9.5)),
                                    );
                                    let slider_response = Self::vertical_fader(
                                        ui,
                                        output_gain_db,
                                        -60.0..=18.0,
                                        116.0,
                                    );
                                    let reset_to_zero =
                                        Self::fader_double_clicked(ui, &slider_response);
                                    let slider_changed = slider_response.changed() || reset_to_zero;
                                    if reset_to_zero {
                                        *output_gain_db = 0.0;
                                    }
                                    changed |= slider_changed;
                                    ui.horizontal(|ui| {
                                        changed |= Self::gain_db_input(
                                            ui,
                                            Id::new(("io_output_gain_db", cue_id, logical_index)),
                                            output_gain_db,
                                            -60.0,
                                            18.0,
                                            slider_changed,
                                        );
                                    });
                                    ui.separator();

                                    for (source_index, route) in cue
                                        .io
                                        .channel_routes
                                        .iter_mut()
                                        .enumerate()
                                        .take(input_channels)
                                    {
                                        let source_name = Self::source_channel_short_name(
                                            input_channels,
                                            source_index,
                                        );
                                        let mut active = route.active
                                            && route.output_channels.contains(&logical_index);
                                        if ui.checkbox(&mut active, source_name).changed() {
                                            if active {
                                                if !route.output_channels.contains(&logical_index) {
                                                    route.output_channels.push(logical_index);
                                                }
                                            } else {
                                                route
                                                    .output_channels
                                                    .retain(|index| *index != logical_index);
                                            }
                                            route.output_channels.sort_unstable();
                                            route.output_channels.dedup();
                                            route.active = !route.output_channels.is_empty();
                                            if let Some(primary) =
                                                route.output_channels.first().copied()
                                            {
                                                route.output_channel = primary;
                                            }
                                            changed = true;
                                        }
                                    }
                                });
                            }
                        });
                    });
            },
        );
        // The faders edit a local copy inside the nested UI closures. Commit
        // it when a value actually changes; the old flag was never set, which
        // meant the edited gains could be discarded every frame.
        if output_gains_db != cue.io.output_gains_db {
            cue.io.output_gains_db = output_gains_db;
            changed = true;
        }

        // Warn when the stereo source is summed into a shared hardware output.
        // This is allowed (for deliberate mono folds), but it often explains an
        // accidental mono patch after editing the routing matrix.
        if input_channels >= 2 {
            if let (Some(left), Some(right)) =
                (cue.io.channel_routes.first(), cue.io.channel_routes.get(1))
            {
                let shared_outputs = shared_stereo_output_destinations(left, right);
                if !shared_outputs.is_empty() {
                    let labels = shared_outputs
                        .iter()
                        .map(|index| {
                            format!(
                                "Output {} ({})",
                                *index + 1,
                                audio.output_channel_label_for_endpoint(
                                    route_backend,
                                    route_endpoint_id.as_deref(),
                                    Some(&route_device_name),
                                    output_order.get(*index).copied().unwrap_or(*index),
                                )
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    ui.colored_label(
                        Theme::warning_text(),
                        format!(
                            "Routing warning: Left and Right are both sent to {}. Their signals are summed on the shared output.",
                            labels
                        ),
                    );
                }
            }
        }

        // Keep legacy L/R fields synchronized for older project versions.
        if let Some(left) = cue.io.channel_routes.first() {
            cue.io.left_enabled = left.active;
            cue.io.left_gain_db = left.gain_db;
        }
        if let Some(right) = cue.io.channel_routes.get(1) {
            cue.io.right_enabled = right.active;
            cue.io.right_gain_db = right.gain_db;
        }

        changed
    }

    /// Dedicated Trim mixer. Its layout intentionally mirrors I/O Routing:
    /// a master strip on the left, followed by one vertical source-trim strip
    /// per input channel in a horizontally scrolling row.
    pub fn show_source_channel_trims(
        ui: &mut Ui,
        cue: Option<&mut Cue>,
        audio: &AudioEngine,
    ) -> bool {
        let Some(cue) = cue else {
            ui.label(
                RichText::new("Select an audio cue to configure source channel trims")
                    .color(Theme::text_dim()),
            );
            return false;
        };
        if !matches!(&cue.cue_type, CueType::Audio) {
            ui.label(
                RichText::new("Select an audio cue to configure source channel trims")
                    .color(Theme::text_dim()),
            );
            return false;
        }
        if cue.audio_channels == 0 {
            ui.label(
                RichText::new("Audio channel count has not been detected for this file yet.")
                    .color(Theme::text_dim()),
            );
            return false;
        }

        let input_channels = cue.audio_channels;
        let route_backend = cue
            .io
            .output_backend
            .or_else(|| {
                cue.io
                    .output_device_id
                    .as_deref()
                    .and_then(|id| audio.device_registry.find_by_id(id))
                    .map(|endpoint| endpoint.backend)
            })
            .unwrap_or(audio.backend);
        let route_device_name = cue
            .io
            .output_device
            .clone()
            .or_else(|| {
                cue.io
                    .output_device_id
                    .as_deref()
                    .and_then(|id| audio.device_registry.find_by_id(id))
                    .filter(|endpoint| endpoint.backend == route_backend)
                    .map(|endpoint| endpoint.device_name.clone())
            })
            .unwrap_or_else(|| audio.current_device.clone());
        let registered_route_id =
            if cue.io.output_device_id.is_none() && cue.io.output_device.is_some() {
                audio.registered_endpoint_id(route_backend, &route_device_name)
            } else {
                None
            };
        let route_endpoint_id = cue
            .io
            .output_device_id
            .clone()
            .or(registered_route_id)
            .or_else(|| {
                cue.io
                    .output_device
                    .is_none()
                    .then(|| audio.current_device_id.clone())
            });
        let output_channels = audio
            .output_channels_for_endpoint(
                route_backend,
                route_endpoint_id.as_deref(),
                Some(&route_device_name),
            )
            .max(1);
        let default_routes = audio.default_route_channels_for_source_endpoint(
            route_backend,
            route_endpoint_id.as_deref(),
            Some(&route_device_name),
            input_channels,
        );
        let previous_routes = cue.io.channel_routes.clone();
        cue.io.ensure_channel_routes_with_defaults(
            input_channels,
            output_channels,
            &default_routes,
        );

        let format = match input_channels {
            1 => "Mono",
            2 => "Stereo",
            6 => "5.1",
            8 => "7.1",
            _ => "Multichannel",
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("{} · {} source channels", format, input_channels))
                    .strong()
                    .color(Theme::accent_text()),
            );
            ui.label(
                RichText::new(
                    "Adjust the master level and each source channel before output routing.",
                )
                .color(Theme::text_dim())
                .size(Theme::scaled_font_size(10.5)),
            );
        });
        ui.add_space(6.0);

        let cue_id = cue.id;
        let mut changed = cue.io.channel_routes != previous_routes;
        let matrix_height = (240.0 + input_channels as f32 * 24.0).max(270.0);
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), matrix_height),
            egui::Layout::top_down(egui::Align::Min),
            |matrix_ui| {
                egui::ScrollArea::horizontal()
                    .id_salt(("source_trim_matrix_v2", cue_id, input_channels))
                    .auto_shrink([false, false])
                    .show(matrix_ui, |ui| {
                        ui.set_min_height(matrix_height);
                        ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                            // Match the I/O Routing master strip exactly: same
                            // card width, vertical fader, readout and channel toggles.
                            Self::mixer_strip(ui, matrix_height, |ui| {
                                ui.label(RichText::new("MASTER").strong().color(Theme::text()));
                                ui.add_sized(
                                    [108.0, 28.0],
                                    Label::new(
                                        RichText::new("All source channels")
                                            .color(Theme::text_dim())
                                            .size(Theme::scaled_font_size(9.5)),
                                    )
                                    .wrap(),
                                );
                                ui.label(
                                    RichText::new("Cue trim")
                                        .color(Theme::text_dim())
                                        .size(Theme::scaled_font_size(9.5)),
                                );
                                let mut master_db = vol_to_db(cue.volume);
                                let slider_response =
                                    Self::vertical_fader(ui, &mut master_db, -60.0..=6.0, 116.0);
                                let reset_to_zero =
                                    Self::fader_double_clicked(ui, &slider_response);
                                let slider_changed = slider_response.changed() || reset_to_zero;
                                if reset_to_zero {
                                    master_db = 0.0;
                                }
                                if slider_changed {
                                    cue.volume = db_to_vol(master_db);
                                    changed = true;
                                }
                                ui.horizontal(|ui| {
                                    if Self::gain_db_input(
                                        ui,
                                        Id::new(("trim_master_gain_db", cue_id)),
                                        &mut master_db,
                                        -60.0,
                                        6.0,
                                        slider_changed,
                                    ) {
                                        cue.volume = db_to_vol(master_db);
                                        changed = true;
                                    }
                                });
                                ui.separator();

                                for (source_index, route) in cue
                                    .io
                                    .channel_routes
                                    .iter_mut()
                                    .enumerate()
                                    .take(input_channels)
                                {
                                    let label = Self::source_channel_short_name(
                                        input_channels,
                                        source_index,
                                    );
                                    let mut master_enabled = route.master_enabled;
                                    if ui.checkbox(&mut master_enabled, label).changed() {
                                        route.master_enabled = master_enabled;
                                        changed = true;
                                    }
                                }
                            });

                            ui.separator();

                            // Each source gets the same vertical-strip treatment
                            // as an OUT strip in I/O Routing, arranged left-to-right.
                            for (source_index, route) in cue
                                .io
                                .channel_routes
                                .iter_mut()
                                .enumerate()
                                .take(input_channels)
                            {
                                let source_label =
                                    Self::source_channel_short_name(input_channels, source_index);
                                Self::mixer_strip(ui, matrix_height, |ui| {
                                    ui.label(
                                        RichText::new(format!("SOURCE {}", source_index + 1))
                                            .strong()
                                            .color(Theme::text()),
                                    );
                                    ui.add_sized(
                                        [108.0, 28.0],
                                        Label::new(
                                            RichText::new(source_label.clone())
                                                .color(Theme::text_dim())
                                                .size(Theme::scaled_font_size(9.5)),
                                        )
                                        .wrap(),
                                    );
                                    ui.label(
                                        RichText::new("Input trim")
                                            .color(Theme::text_dim())
                                            .size(Theme::scaled_font_size(9.5)),
                                    );
                                    let slider_response = Self::vertical_fader(
                                        ui,
                                        &mut route.gain_db,
                                        -60.0..=18.0,
                                        116.0,
                                    );
                                    let reset_to_zero =
                                        Self::fader_double_clicked(ui, &slider_response);
                                    let slider_changed = slider_response.changed() || reset_to_zero;
                                    if reset_to_zero {
                                        route.gain_db = 0.0;
                                    }
                                    changed |= slider_changed;
                                    ui.horizontal(|ui| {
                                        changed |= Self::gain_db_input(
                                            ui,
                                            Id::new(("trim_source_gain_db", cue_id, source_index)),
                                            &mut route.gain_db,
                                            -60.0,
                                            18.0,
                                            slider_changed,
                                        );
                                    });
                                    ui.separator();
                                    let mut active = route.active;
                                    if ui.checkbox(&mut active, "Active").changed() {
                                        route.active = active;
                                        changed = true;
                                    }
                                });
                            }
                        });
                    });
            },
        );

        // Keep the legacy stereo fields synchronized for older project versions.
        if let Some(left) = cue.io.channel_routes.first() {
            cue.io.left_enabled = left.active;
            cue.io.left_gain_db = left.gain_db;
        }
        if let Some(right) = cue.io.channel_routes.get(1) {
            cue.io.right_enabled = right.active;
            cue.io.right_gain_db = right.gain_db;
        }

        changed
    }

    pub fn show_midi(ui: &mut Ui, cue: &mut Cue, midi_out: &mut MidiOutputManager) {
        let CueType::Midi {
            ref mut channel,
            ref mut message,
            ref mut raw_hex,
        } = cue.cue_type
        else {
            return;
        };

        ui.columns(2, |cols| {
            Self::section(&mut cols[0], "MIDI Output & Message Parameters", |ui| {
                // Выбор выходного MIDI-порта
                let port_label = midi_out
                    .current_port
                    .clone()
                    .unwrap_or_else(|| "No MIDI Output Port".to_string());
                Self::field(ui, "MIDI Out", |ui| {
                    egui::ComboBox::from_id_salt("midi_out_port")
                        .width(200.0)
                        .selected_text(port_label)
                        .show_ui(ui, |ui| {
                            for p in &midi_out.port_names.clone() {
                                if ui
                                    .selectable_label(
                                        midi_out.current_port.as_deref() == Some(p.as_str()),
                                        p,
                                    )
                                    .clicked()
                                {
                                    midi_out.refresh_and_connect(Some(p));
                                }
                            }
                        });
                });

                Self::field(ui, "Channel", |ui| {
                    ui.add(DragValue::new(channel).range(1..=16));
                });

                Self::field(ui, "Command", |ui| {
                    egui::ComboBox::from_id_salt("midi_msg_kind")
                        .selected_text(message.label())
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(
                                    matches!(message, MidiMessageKind::NoteOn { .. }),
                                    "Note On",
                                )
                                .clicked()
                            {
                                *message = MidiMessageKind::NoteOn {
                                    note: 60,
                                    velocity: 100,
                                };
                            }
                            if ui
                                .selectable_label(
                                    matches!(message, MidiMessageKind::NoteOff { .. }),
                                    "Note Off",
                                )
                                .clicked()
                            {
                                *message = MidiMessageKind::NoteOff {
                                    note: 60,
                                    velocity: 0,
                                };
                            }
                            if ui
                                .selectable_label(
                                    matches!(message, MidiMessageKind::ControlChange { .. }),
                                    "Control Change (CC)",
                                )
                                .clicked()
                            {
                                *message = MidiMessageKind::ControlChange { cc: 7, value: 100 };
                            }
                            if ui
                                .selectable_label(
                                    matches!(message, MidiMessageKind::ProgramChange { .. }),
                                    "Program Change",
                                )
                                .clicked()
                            {
                                *message = MidiMessageKind::ProgramChange { program: 0 };
                            }
                            if ui
                                .selectable_label(
                                    matches!(message, MidiMessageKind::PitchBend { .. }),
                                    "Pitch Bend",
                                )
                                .clicked()
                            {
                                *message = MidiMessageKind::PitchBend { value: 0 };
                            }
                            if ui
                                .selectable_label(
                                    matches!(message, MidiMessageKind::Raw(_)),
                                    "Raw MIDI Code (Hex)",
                                )
                                .clicked()
                            {
                                if raw_hex.is_empty() {
                                    *raw_hex = "90 3C 7F".to_string();
                                }
                                *message =
                                    MidiMessageKind::Raw(MidiMessageKind::parse_hex(raw_hex));
                            }
                        });
                });

                match message {
                    MidiMessageKind::NoteOn { note, velocity }
                    | MidiMessageKind::NoteOff { note, velocity } => {
                        Self::field(ui, "Note", |ui| {
                            ui.add(DragValue::new(note).range(0..=127));
                        });
                        Self::field(ui, "Velocity", |ui| {
                            ui.add(DragValue::new(velocity).range(0..=127));
                        });
                    }
                    MidiMessageKind::ControlChange { cc, value } => {
                        Self::field(ui, "CC #", |ui| {
                            ui.add(DragValue::new(cc).range(0..=127));
                        });
                        Self::field(ui, "Value", |ui| {
                            ui.add(DragValue::new(value).range(0..=127));
                        });
                    }
                    MidiMessageKind::ProgramChange { program } => {
                        Self::field(ui, "Program", |ui| {
                            ui.add(DragValue::new(program).range(0..=127));
                        });
                    }
                    MidiMessageKind::PitchBend { value } => {
                        Self::field(ui, "Bend", |ui| {
                            ui.add(DragValue::new(value).range(-8192..=8191));
                        });
                    }
                    MidiMessageKind::Raw(_) => {}
                }
            });

            Self::section(&mut cols[1], "Ready MIDI Code (Hex / SysEx)", |ui| {
                ui.label(
                    RichText::new(
                        "Enter raw MIDI bytes in Hex (e.g. 90 3C 7F or F0 7F 7F 06 02 F7):",
                    )
                    .color(Theme::text_dim())
                    .size(Theme::scaled_font_size(11.0)),
                );
                if Theme::input_scope(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(raw_hex)
                            .margin(Theme::text_edit_margin())
                            .font(TextStyle::Monospace)
                            .desired_width(260.0)
                            .desired_rows(2),
                    )
                })
                .inner
                .changed()
                {
                    let parsed = MidiMessageKind::parse_hex(raw_hex);
                    if matches!(message, MidiMessageKind::Raw(_)) {
                        *message = MidiMessageKind::Raw(parsed);
                    }
                }

                let bytes_to_send =
                    if !raw_hex.trim().is_empty() && matches!(message, MidiMessageKind::Raw(_)) {
                        MidiMessageKind::parse_hex(raw_hex)
                    } else {
                        message.to_bytes(*channel)
                    };

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Compiled bytes: {:02X?}", bytes_to_send))
                            .monospace()
                            .size(Theme::scaled_font_size(11.0))
                            .color(Theme::accent_text()),
                    );
                    if ui.button("🎹 Send MIDI Now").clicked() {
                        let _ = midi_out.send_bytes(&bytes_to_send);
                    }
                });
            });
        });
    }

    fn show_playback_fade_controls(
        ui: &mut Ui,
        cue: &mut Cue,
        fade_duration_limit: f64,
        volume_changed: &mut bool,
        fade_settings_changed: &mut bool,
    ) {
        Self::field(ui, "Volume", |ui| {
            let mut db_val = vol_to_db(cue.volume);
            if ui
                .add(
                    DragValue::new(&mut db_val)
                        .range(-60.0..=6.0)
                        .speed(0.1)
                        .suffix(" dB"),
                )
                .changed()
            {
                cue.volume = db_to_vol(db_val);
                *volume_changed = true;
            }
        });

        Self::field(ui, "Fade In", |ui| {
            if ui
                .add(
                    DragValue::new(&mut cue.fade_in_secs)
                        .range(0.0..=fade_duration_limit)
                        .speed(0.05)
                        .suffix(" s"),
                )
                .changed()
            {
                *fade_settings_changed = true;
            }
        });

        Self::field(ui, "Fade Out", |ui| {
            if ui
                .add(
                    DragValue::new(&mut cue.fade_out_secs)
                        .range(0.0..=fade_duration_limit)
                        .speed(0.05)
                        .suffix(" s"),
                )
                .changed()
            {
                *fade_settings_changed = true;
            }
        });

        Self::field(ui, "Fade Curve", |ui| {
            let previous_curve = cue.fade_curve;
            egui::ComboBox::from_id_salt("playback_fade_curve")
                .selected_text(match cue.fade_curve {
                    FadeCurve::Linear => "Linear",
                    FadeCurve::Logarithmic => "Logarithmic",
                    FadeCurve::SCurve => "S-Curve",
                    FadeCurve::Exponential => "Exponential",
                    FadeCurve::Custom => "Custom",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut cue.fade_curve, FadeCurve::Linear, "Linear");
                    ui.selectable_value(&mut cue.fade_curve, FadeCurve::Logarithmic, "Logarithmic");
                    ui.selectable_value(&mut cue.fade_curve, FadeCurve::SCurve, "S-Curve");
                    ui.selectable_value(&mut cue.fade_curve, FadeCurve::Exponential, "Exponential");
                    ui.selectable_value(&mut cue.fade_curve, FadeCurve::Custom, "Custom");
                });
            *fade_settings_changed |= cue.fade_curve != previous_curve;
        });
    }

    fn show_fade_event_controls(
        ui: &mut Ui,
        cue_id: Uuid,
        fade_in: &mut bool,
        duration_secs: &mut f64,
        stop_on_finish: &mut bool,
        target_volume: &mut Option<f32>,
        fade_curve: &mut FadeCurve,
    ) {
        ui.horizontal(|ui| {
            ui.selectable_value(fade_in, true, "↗ Fade In");
            ui.selectable_value(fade_in, false, "↘ Fade Out");
        });
        ui.horizontal(|ui| {
            ui.label("Duration:");
            Theme::input_scope(ui, |ui| {
                ui.add(
                    DragValue::new(duration_secs)
                        .range(0.05..=600.0)
                        .speed(0.1)
                        .fixed_decimals(1)
                        .suffix(" s"),
                );
            });
        });

        let mut clear_target_level = false;
        let mut set_target_level = false;
        ui.horizontal(|ui| {
            ui.label("Target level:");
            if let Some(level) = target_volume.as_mut() {
                let mut db = vol_to_db(*level);
                if Theme::input_scope(ui, |ui| {
                    ui.add(
                        DragValue::new(&mut db)
                            .range(-60.0..=6.0)
                            .speed(0.1)
                            .suffix(" dB"),
                    )
                })
                .inner
                .changed()
                {
                    *level = db_to_vol(db);
                }
                clear_target_level = ui.small_button("Target default").clicked();
            } else {
                let default_label = if *fade_in {
                    "Follow target volume (0 dB if muted)"
                } else {
                    "Silence (0.0 linear)"
                };
                ui.label(
                    RichText::new(default_label)
                        .color(Theme::text_dim())
                        .size(Theme::scaled_font_size(10.5)),
                );
                set_target_level = ui.small_button("Set level").clicked();
            }
        });
        if clear_target_level {
            *target_volume = None;
        } else if set_target_level {
            *target_volume = Some(if *fade_in { 1.0 } else { 0.0 });
        }

        ui.horizontal(|ui| {
            ui.label("Fade curve:");
            Theme::input_scope(ui, |ui| {
                egui::ComboBox::from_id_salt(("cue_fade_curve", cue_id))
                    .selected_text(match fade_curve {
                        FadeCurve::Linear => "Linear",
                        FadeCurve::SCurve => "S-Curve",
                        FadeCurve::Logarithmic => "Logarithmic",
                        FadeCurve::Exponential => "Exponential",
                        FadeCurve::Custom => "Custom",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(fade_curve, FadeCurve::Linear, "Linear");
                        ui.selectable_value(fade_curve, FadeCurve::SCurve, "S-Curve");
                        ui.selectable_value(fade_curve, FadeCurve::Logarithmic, "Logarithmic");
                        ui.selectable_value(fade_curve, FadeCurve::Exponential, "Exponential");
                        ui.selectable_value(fade_curve, FadeCurve::Custom, "Custom");
                    });
            });
        });
        if !*fade_in {
            ui.checkbox(stop_on_finish, "Stop target when fade finishes");
        }
    }

    fn show_fade_curve_graph(
        ui: &mut Ui,
        curve: FadeCurve,
        fade_in: bool,
        custom_points: &mut Vec<[f32; 2]>,
    ) -> bool {
        ui.label(
            RichText::new("PREVIEW")
                .color(Theme::text_dim())
                .size(Theme::scaled_font_size(10.5))
                .strong(),
        );
        if curve == FadeCurve::Custom {
            let mut initialized = false;
            if custom_points.len() < 2 {
                *custom_points = vec![[0.0, 0.0], [1.0, 1.0]];
                initialized = true;
            }
            let width = ui.available_width().clamp(120.0, 320.0);
            let edited = Self::custom_fade_editor(ui, custom_points, fade_in, width);
            initialized || edited
        } else {
            let width = ui.available_width().clamp(120.0, 320.0);
            Self::fade_curve_preview(ui, curve, fade_in, width);
            false
        }
    }

    fn fade_curve_preview(ui: &mut Ui, curve: FadeCurve, fade_in: bool, width: f32) {
        let (rect, _) = ui.allocate_exact_size(vec2(width, 118.0), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3.0, Theme::bg_dark());
        painter.rect_stroke(
            rect,
            3.0,
            Stroke::new(1.0_f32, Theme::border()),
            StrokeKind::Inside,
        );
        for step in 1..4 {
            let t = step as f32 / 4.0;
            let x = rect.left() + rect.width() * t;
            let y = rect.bottom() - rect.height() * t;
            painter.line_segment(
                [pos2(x, rect.top()), pos2(x, rect.bottom())],
                Stroke::new(1.0_f32, Theme::border()),
            );
            painter.line_segment(
                [pos2(rect.left(), y), pos2(rect.right(), y)],
                Stroke::new(1.0_f32, Theme::border()),
            );
        }
        let points: Vec<Pos2> = (0..=48)
            .map(|index| {
                let t = index as f32 / 48.0;
                let progress = curve.apply(t);
                let level = if fade_in { progress } else { 1.0 - progress };
                pos2(
                    rect.left() + t * rect.width(),
                    rect.bottom() - level * rect.height(),
                )
            })
            .collect();
        painter.add(Shape::line(points, Stroke::new(2.0_f32, Theme::accent())));
    }

    fn custom_fade_editor(
        ui: &mut Ui,
        points: &mut Vec<[f32; 2]>,
        fade_in: bool,
        width: f32,
    ) -> bool {
        let mut changed = false;
        ui.add_space(4.0);
        ui.label(
            RichText::new("Draw the fade curve by dragging inside the graph")
                .color(Theme::text_dim())
                .size(Theme::scaled_font_size(11.0)),
        );

        let (rect, response) = ui.allocate_exact_size(vec2(width, 118.0), Sense::drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3.0, Theme::bg_dark());
        painter.rect_stroke(
            rect,
            3.0,
            Stroke::new(1.0_f32, Theme::border()),
            StrokeKind::Inside,
        );

        for step in 1..4 {
            let t = step as f32 / 4.0;
            let x = rect.left() + rect.width() * t;
            let y = rect.bottom() - rect.height() * t;
            painter.line_segment(
                [pos2(x, rect.top()), pos2(x, rect.bottom())],
                Stroke::new(1.0_f32, Theme::border()),
            );
            painter.line_segment(
                [pos2(rect.left(), y), pos2(rect.right(), y)],
                Stroke::new(1.0_f32, Theme::border()),
            );
        }

        if response.dragged() {
            if let Some(pointer) = response.interact_pointer_pos() {
                let x = ((pointer.x - rect.left()) / rect.width()).clamp(0.01, 0.99);
                let displayed_level =
                    (1.0 - (pointer.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
                let y = if fade_in {
                    displayed_level
                } else {
                    1.0 - displayed_level
                };
                let existing_point = points
                    .iter()
                    .find(|point| point[0] > 0.0 && point[0] < 1.0 && (point[0] - x).abs() <= 0.012)
                    .copied();
                let point_changed = points.len() < 2
                    || existing_point
                        .map(|point| (point[0] - x).abs() > 0.0005 || (point[1] - y).abs() > 0.0005)
                        .unwrap_or(true);

                if point_changed {
                    if points.len() < 2 {
                        *points = vec![[0.0, 0.0], [1.0, 1.0]];
                    }
                    points.retain(|point| {
                        point[0] <= 0.0 || point[0] >= 1.0 || (point[0] - x).abs() > 0.012
                    });
                    points.push([x, y]);
                    points.sort_by(|a, b| a[0].total_cmp(&b[0]));
                    points[0] = [0.0, 0.0];
                    if let Some(last) = points.last_mut() {
                        *last = [1.0, 1.0];
                    }
                    ui.ctx().request_repaint();
                    changed = true;
                }
            }
        }

        let curve_points: Vec<Pos2> = points
            .iter()
            .map(|point| {
                pos2(
                    rect.left() + point[0].clamp(0.0, 1.0) * rect.width(),
                    rect.bottom()
                        - (if fade_in { point[1] } else { 1.0 - point[1] }).clamp(0.0, 1.0)
                            * rect.height(),
                )
            })
            .collect();
        if curve_points.len() >= 2 {
            painter.add(Shape::line(
                curve_points,
                Stroke::new(2.0_f32, Theme::accent()),
            ));
        }

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{} control points", points.len()))
                    .color(Theme::text_dim())
                    .size(Theme::scaled_font_size(10.0)),
            );
            if ui.small_button("Reset linear").clicked()
                && !(points.len() == 2 && points[0] == [0.0, 0.0] && points[1] == [1.0, 1.0])
            {
                *points = vec![[0.0, 0.0], [1.0, 1.0]];
                changed = true;
            }
        });
        changed
    }

    fn section(ui: &mut Ui, title: &str, content: impl FnOnce(&mut Ui)) {
        ui.label(
            RichText::new(title)
                .color(Theme::accent_text())
                .size(Theme::scaled_font_size(11.5))
                .strong(),
        );
        ui.indent(title, |ui| {
            content(ui);
        });
    }

    /// A mixer channel card. Fixed inner dimensions keep MASTER, OUT and SOURCE
    /// strips identical in width, height, border and spacing across both tabs.
    pub(crate) fn mixer_strip(ui: &mut Ui, height: f32, contents: impl FnOnce(&mut Ui)) {
        Frame::group(ui.style()).show(ui, |strip_ui| {
            strip_ui.set_min_width(116.0);
            strip_ui.set_max_width(116.0);
            strip_ui.set_min_height((height - 16.0).max(180.0));
            strip_ui.vertical_centered(contents);
        });
    }

    /// A centered vertical fader spanning the full width of the enclosing mixer strip.
    pub(crate) fn vertical_fader(
        ui: &mut Ui,
        value: &mut f32,
        range: std::ops::RangeInclusive<f32>,
        height: f32,
    ) -> Response {
        ui.allocate_ui_with_layout(
            vec2(ui.available_width().max(1.0), height),
            Layout::left_to_right(Align::Center),
            |row_ui| {
                row_ui.spacing_mut().slider_width = height;
                // egui::Slider::vertical() runs ui.vertical() internally (Align::Min),
                // so horizontal centering requires explicit leading space in left_to_right.
                let thickness = row_ui
                    .text_style_height(&TextStyle::Body)
                    .at_least(row_ui.spacing().interact_size.y);
                let left_pad = ((row_ui.available_width() - thickness) * 0.5).max(0.0);
                row_ui.add_space(left_pad);
                row_ui.add(Slider::new(value, range).vertical().show_value(false))
            },
        )
        .inner
    }

    /// Detect a double-click anywhere on the visible fader hit area.
    ///
    /// egui's Slider response only covers the narrow interactive widget itself.
    /// In practice that makes a double-click reset difficult because the thumb
    /// moves between clicks. Expand the hit target horizontally while keeping
    /// the action confined to the fader track (not the dB editor or checkboxes).
    pub(crate) fn fader_double_clicked(ui: &Ui, slider_response: &Response) -> bool {
        if slider_response.double_clicked() {
            return true;
        }

        ui.input(|input| {
            input.pointer.button_double_clicked(PointerButton::Primary)
                && input
                    .pointer
                    .interact_pos()
                    .map(|position| {
                        slider_response
                            .rect
                            .expand2(vec2(12.0, 3.0))
                            .contains(position)
                    })
                    .unwrap_or(false)
        })
    }

    /// Editable dB readout. Click to type a value; Enter or focus loss commits it.
    /// `sync_text` refreshes the edit buffer after the adjacent fader is moved.
    /// When the field is not focused, it also follows external value changes
    /// from other inspector tabs without overwriting text currently being edited.
    pub(crate) fn gain_db_input(
        ui: &mut Ui,
        id: Id,
        value: &mut f32,
        min_db: f32,
        max_db: f32,
        sync_text: bool,
    ) -> bool {
        let text_id = id.with("gain_db_text");
        if sync_text {
            ui.ctx().data_mut(|data| {
                data.insert_temp(text_id, format!("{:+.1}", *value));
            });
        }
        let mut text = ui
            .ctx()
            .data(|data| data.get_temp::<String>(text_id))
            .unwrap_or_else(|| format!("{:+.1}", *value));
        // Centre the editable dB value itself directly beneath the fader;
        // the unit label follows to its right.
        let field_width = 62.0;
        let margin = Theme::text_edit_margin_with_padding(2_i8);
        let text_w = (field_width - f32::from(margin.left + margin.right)).max(24.0);
        let field_outer_margin = 2.0;
        let centered_outer_width = field_width + field_outer_margin * 2.0;
        let left_padding = ((ui.available_width() - centered_outer_width) * 0.5).max(0.0);
        ui.add_space(left_padding);
        let response = Frame::NONE
            .outer_margin(egui::Margin::same(2_i8))
            .show(ui, |ui| {
                Theme::input_scope(ui, |ui| {
                    ui.add_sized(
                        [field_width, 28.0],
                        TextEdit::singleline(&mut text)
                            .margin(margin)
                            .desired_width(text_w)
                            .horizontal_align(Align::Center)
                            .font(FontId::monospace(Theme::scaled_font_size(10.0))),
                    )
                })
            })
            .inner
            .inner;
        ui.label(
            RichText::new("dB")
                .size(Theme::scaled_font_size(10.0))
                .color(Theme::text_dim()),
        );

        let mut changed = false;
        let commit = response.lost_focus()
            || (response.has_focus() && ui.input(|input| input.key_pressed(Key::Enter)));
        if commit {
            let normalized = text.trim().replace(',', ".");
            if let Ok(parsed) = normalized.parse::<f32>() {
                if parsed.is_finite() {
                    let next = parsed.clamp(min_db, max_db);
                    changed = (*value - next).abs() > f32::EPSILON;
                    *value = next;
                }
            }
            text = format!("{:+.1}", *value);
        } else if sync_text || !response.has_focus() {
            // The underlying gain can also change in another tab (for example,
            // Playback). Keep the cached dB editor synchronized whenever the
            // operator is not actively editing it, not only when this fader moves.
            text = format!("{:+.1}", *value);
        }
        ui.ctx().data_mut(|data| data.insert_temp(text_id, text));
        changed
    }

    fn field(ui: &mut Ui, label: &str, content: impl FnOnce(&mut Ui)) {
        ui.horizontal(|ui| {
            ui.add_sized(
                [76.0, 20.0],
                Label::new(
                    RichText::new(label)
                        .color(Theme::text_dim())
                        .size(Theme::scaled_font_size(11.0)),
                ),
            );
            Theme::input_scope(ui, content);
        });
    }
}

pub(crate) fn vol_to_db(vol: f32) -> f32 {
    if vol <= 0.001 {
        -60.0
    } else {
        20.0 * vol.log10()
    }
}

pub(crate) fn db_to_vol(db: f32) -> f32 {
    if db <= -60.0 {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

#[cfg(test)]
mod inspector_notes_editor_size_tests {
    use super::inspector_notes_editor_size;
    use egui::Vec2;

    #[test]
    fn notes_editor_defaults_to_the_requested_size_when_space_is_available() {
        let size = inspector_notes_editor_size(600.0, 160.0, Vec2::new(490.0, 70.0));
        assert!((size.x - 490.0).abs() < 0.01);
        assert!((size.y - 70.0).abs() < 0.01);
    }

    #[test]
    fn notes_editor_keeps_six_point_gap_before_timing_column() {
        let size = inspector_notes_editor_size(450.0, 160.0, Vec2::new(490.0, 70.0));
        assert!((size.x - 444.0).abs() < 0.01);
        assert!((size.y - 70.0).abs() < 0.01);
    }

    #[test]
    fn narrow_window_clamps_display_width_without_changing_preferred_height() {
        let size = inspector_notes_editor_size(100.0, 160.0, Vec2::new(490.0, 120.0));
        assert!((size.x - 94.0).abs() < 0.01);
        assert!((size.y - 120.0).abs() < 0.01);
    }

    #[test]
    fn short_window_clamps_display_height_without_collapsing_width() {
        let size = inspector_notes_editor_size(600.0, 42.0, Vec2::new(490.0, 120.0));
        assert!((size.x - 490.0).abs() < 0.01);
        assert!((size.y - 42.0).abs() < 0.01);
    }

    #[test]
    fn manually_resized_notes_keep_the_requested_size_when_space_allows() {
        let size = inspector_notes_editor_size(700.0, 240.0, Vec2::new(560.0, 180.0));
        assert!((size.x - 560.0).abs() < 0.01);
        assert!((size.y - 180.0).abs() < 0.01);
    }

    #[test]
    fn top_bar_bounded_notes_keeps_exact_47px_height() {
        let ctx = egui::Context::default();
        let cue_id = uuid::Uuid::new_v4();
        let mut notes = "Line 1\nLine 2\nLine 3\nLine 4\nLine 5".to_string();
        let width = 320.0_f32;
        let mut measured = Vec2::ZERO;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let resp = crate::ui::theme::Theme::input_scope(ui, |ui| {
                        super::show_bounded_notes_editor(
                            ui,
                            ("top_bar_notes_scroll", cue_id),
                            &mut notes,
                            egui::vec2(width, 47.0),
                            "Notes for selected event…",
                        )
                    });
                    measured = resp.response.rect.size();
                });
            },
        );
        assert!(
            (measured.x - width).abs() < 0.5 && (measured.y - 47.0).abs() < 0.5,
            "Top-bar Notes exceeded 47px reserved slot: measured={measured:?}, expected=({width}, 47.0)"
        );
    }

    #[test]
    fn rendered_notes_editor_stays_within_reserved_slot_with_margin_and_multiline_text() {
        let ctx = egui::Context::default();
        let cue_id = uuid::Uuid::new_v4();
        let mut notes = "Line 1\nLine 2\nLine 3\nLine 4\nLine 5\nLine 6".to_string();
        let slot_w = 420.0_f32;
        let slot_h = 120.0_f32;
        let mut actual_size = Vec2::ZERO;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (slot_rect, _) =
                        ui.allocate_exact_size(egui::vec2(slot_w, slot_h), egui::Sense::hover());
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(slot_rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    crate::ui::theme::Theme::input_scope(&mut child, |ui| {
                        super::show_resizable_inspector_notes(ui, cue_id, &mut notes);
                    });
                    actual_size = child.min_rect().size();
                });
            },
        );
        assert!(
            actual_size.x <= slot_w - 5.9 && actual_size.y <= 70.5,
            "Notes editor exceeded reserved bounds: actual={actual_size:?}, slot=({slot_w}, {slot_h})"
        );
    }

    #[test]
    fn vertical_fader_is_centered_inside_mixer_strip() {
        let ctx = egui::Context::default();
        let mut level_db = 0.0_f32;
        let mut fader_center_x = 0.0_f32;
        let mut strip_center_x = 0.0_f32;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 400.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::Inspector::mixer_strip(ui, 288.0, |ui| {
                        strip_center_x = ui.max_rect().center().x;
                        let resp =
                            super::Inspector::vertical_fader(ui, &mut level_db, -60.0..=6.0, 116.0);
                        fader_center_x = resp.rect.center().x;
                    });
                });
            },
        );
        assert!(
            (fader_center_x - strip_center_x).abs() < 0.5,
            "Vertical fader was not centered in mixer_strip: fader_center_x={fader_center_x}, strip_center_x={strip_center_x}"
        );
    }
}

#[cfg(test)]
mod path_display_tests {
    use super::display_path_for_inspector;
    use std::path::Path;

    #[test]
    fn hides_extended_length_prefix_for_drive_paths() {
        assert_eq!(
            display_path_for_inspector(Path::new(r"\\?\C:\Users\Alexey\audio.wav")),
            r"C:\Users\Alexey\audio.wav"
        );
    }

    #[test]
    fn collapses_repeated_separators_in_display_only() {
        assert_eq!(
            display_path_for_inspector(Path::new(r"\\?\C:\Users\\Alexey\\audio.wav")),
            r"C:\Users\Alexey\audio.wav"
        );
    }

    #[test]
    fn converts_extended_unc_paths_to_normal_unc_display() {
        assert_eq!(
            display_path_for_inspector(Path::new(r"\\?\UNC\server\share\audio.wav")),
            r"\\server\share\audio.wav"
        );
    }
}
