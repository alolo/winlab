// src/ui/cue_table.rs
#![allow(float_literal_f32_fallback)]
use crate::config::AppearanceSettings;
use crate::cue::{ContinueMode, Cue, CueColor, CueState, CueType, WaitPhase};
use crate::ui::icons::IconManager;
use crate::ui::theme::Theme;
use egui::*;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

static SLOW_CUE_TABLE_LOG_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditField {
    Number,
    Name,
    PreWait,
    Duration,
    PostWait,
}

/// Returns the cue IDs in the same order in which rows are currently shown.
/// Navigation therefore follows the visible project tree, never cue numbering or
/// the backing flat vector order.
pub fn visible_cue_ids(cues: &[Cue], expanded_groups: &HashSet<Uuid>) -> Vec<Uuid> {
    build_display_order(cues, expanded_groups)
        .into_iter()
        .map(|(index, _)| cues[index].id)
        .collect()
}

/// Visible cue IDs that keyboard navigation may select. Comment rows remain in
/// the table for mouse selection, but are intentionally skipped by navigation.
pub fn visible_navigation_cue_ids(cues: &[Cue], expanded_groups: &HashSet<Uuid>) -> Vec<Uuid> {
    let comment_ids: HashSet<Uuid> = cues
        .iter()
        .filter(|cue| matches!(&cue.cue_type, CueType::Comment { .. }))
        .map(|cue| cue.id)
        .collect();
    visible_cue_ids(cues, expanded_groups)
        .into_iter()
        .filter(|id| !comment_ids.contains(id))
        .collect()
}

fn build_display_order(cues: &[Cue], expanded_groups: &HashSet<Uuid>) -> Vec<(usize, u8)> {
    // Cue IDs are stable and unique in valid projects. Keep the first index for
    // malformed duplicate IDs so lookup behaviour matches the previous `.find()`.
    let index_by_id: HashMap<Uuid, usize> = cues.iter().enumerate().fold(
        HashMap::with_capacity(cues.len()),
        |mut index, (position, cue)| {
            index.entry(cue.id).or_insert(position);
            index
        },
    );

    let child_ids: HashSet<Uuid> = cues
        .iter()
        .filter_map(|cue| match &cue.cue_type {
            CueType::Group { children, .. } => Some(children.iter().copied()),
            _ => None,
        })
        .flatten()
        .collect();

    let mut order = Vec::with_capacity(cues.len());
    let mut visible_visited = HashSet::with_capacity(cues.len());
    let mut structurally_reachable = HashSet::with_capacity(cues.len());

    // First walk all real roots. Structural reachability is tracked separately
    // from visibility: children of a collapsed group are intentionally hidden,
    // not orphaned, and must never be appended by the fallback pass below.
    for (index, cue) in cues.iter().enumerate() {
        if !child_ids.contains(&cue.id) {
            collect_structural_reachability(
                cues,
                &index_by_id,
                cue.id,
                &mut structurally_reachable,
            );
            if visible_visited.insert(cue.id) {
                order.push((index, 0));
                append_group_children(
                    cues,
                    &index_by_id,
                    cue.id,
                    1,
                    expanded_groups,
                    &mut visible_visited,
                    &mut order,
                );
            }
        }
    }

    // Detached malformed components (for example a cycle with no root) remain
    // reachable, but each component gets only one visible fallback root.
    for (index, cue) in cues.iter().enumerate() {
        if !structurally_reachable.contains(&cue.id) {
            collect_structural_reachability(
                cues,
                &index_by_id,
                cue.id,
                &mut structurally_reachable,
            );
            if visible_visited.insert(cue.id) {
                order.push((index, 0));
                append_group_children(
                    cues,
                    &index_by_id,
                    cue.id,
                    1,
                    expanded_groups,
                    &mut visible_visited,
                    &mut order,
                );
            }
        }
    }
    order
}

fn build_sibling_locations(cues: &[Cue]) -> HashMap<Uuid, (Option<Uuid>, usize)> {
    let mut locations = HashMap::new();
    let mut child_ids = HashSet::new();

    for cue in cues {
        if let CueType::Group { children, .. } = &cue.cue_type {
            for (index, child_id) in children.iter().copied().enumerate() {
                child_ids.insert(child_id);
                locations.entry(child_id).or_insert((Some(cue.id), index));
            }
        }
    }

    let mut root_index = 0usize;
    for cue in cues {
        if !child_ids.contains(&cue.id) {
            locations.entry(cue.id).or_insert((None, root_index));
            root_index += 1;
        }
    }
    locations
}

fn collect_structural_reachability(
    cues: &[Cue],
    index_by_id: &HashMap<Uuid, usize>,
    cue_id: Uuid,
    reachable: &mut HashSet<Uuid>,
) {
    if !reachable.insert(cue_id) {
        return;
    }
    if let Some(cue) = index_by_id.get(&cue_id).and_then(|index| cues.get(*index)) {
        if let CueType::Group { children, .. } = &cue.cue_type {
            for child_id in children {
                collect_structural_reachability(cues, index_by_id, *child_id, reachable);
            }
        }
    }
}

fn append_group_children(
    cues: &[Cue],
    index_by_id: &HashMap<Uuid, usize>,
    group_id: Uuid,
    depth: u8,
    expanded_groups: &HashSet<Uuid>,
    visited: &mut HashSet<Uuid>,
    order: &mut Vec<(usize, u8)>,
) {
    if !expanded_groups.contains(&group_id) {
        return;
    }
    let Some(group_index) = index_by_id.get(&group_id).copied() else {
        return;
    };
    let Some(group) = cues.get(group_index) else {
        return;
    };
    let CueType::Group { children, .. } = &group.cue_type else {
        return;
    };
    for child_id in children {
        if !visited.insert(*child_id) {
            continue;
        }
        if let Some(index) = index_by_id.get(child_id).copied() {
            order.push((index, depth));
            append_group_children(
                cues,
                index_by_id,
                *child_id,
                depth.saturating_add(1),
                expanded_groups,
                visited,
                order,
            );
        }
    }
}

/// Fit the saved Cue List proportions to the available viewport width.
/// There are deliberately no per-column minimum or maximum widths: every
/// column participates in the same scale, including Type, Name and File/Target.
fn responsive_column_widths(saved_widths: &[f32; 9], available_width: f32) -> ([f32; 8], f32) {
    let base = [
        saved_widths[0].max(0.0),
        saved_widths[1].max(0.0),
        saved_widths[2].max(0.0),
        saved_widths[3].max(0.0),
        saved_widths[4].max(0.0),
        (saved_widths[5] + saved_widths[7]).max(0.0),
        saved_widths[6].max(0.0),
        saved_widths[8].max(0.0),
    ];
    let base_width = base.iter().sum::<f32>();
    if base_width <= f32::EPSILON {
        return ([0.0; 8], 0.0);
    }

    let scale = available_width.max(0.0) / base_width;
    (base.map(|width| width * scale), scale)
}

/// Resize two neighbouring columns while keeping their combined width.
/// A column can be reduced to zero or take the whole pair; there are no
/// arbitrary pixel minimums or maximums.
fn resize_adjacent_column_widths(current_width: f32, next_width: f32, delta: f32) -> (f32, f32) {
    let current_width = current_width.max(0.0);
    let next_width = next_width.max(0.0);
    let pair_width = current_width + next_width;
    let resized_current = (current_width + delta).max(0.0).min(pair_width);
    (resized_current, pair_width - resized_current)
}

pub struct CueTable;

#[derive(Debug, Clone)]
struct CueDragState {
    source_id: Uuid,
    start_pos: Pos2,
    dragged_ids: Vec<Uuid>,
    active: bool,
}

/// Keep the wait indicator visible only while its countdown is pending.
/// A future start time is still visible as a static duration label; once the
/// deadline has elapsed, the cell falls back to its normal configured value.
fn wait_countdown_is_visible(
    phase: WaitPhase,
    active_phase: WaitPhase,
    wait_started_at: Option<Instant>,
    wait_duration_secs: f64,
    now: Instant,
) -> bool {
    if active_phase != phase || wait_duration_secs <= 0.0 {
        return false;
    }

    match wait_started_at {
        Some(started_at) if now >= started_at => {
            now.duration_since(started_at).as_secs_f64() < wait_duration_secs
        }
        Some(_) | None => true,
    }
}

impl CueTable {
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        ui: &mut Ui,
        icons: &mut IconManager,
        appearance: &AppearanceSettings,
        cues: &mut [Cue],
        output_issues: &HashMap<Uuid, String>,
        selected: &mut Option<Uuid>,
        selected_ids: &mut HashSet<Uuid>,
        selection_anchor: &mut Option<Uuid>,
        editing: &mut Option<(Uuid, EditField, String)>,
        editing_focus_pending: &mut bool,
        column_widths: &mut [f32; 9],
        expanded_groups: &mut HashSet<Uuid>,
        scroll_to_cue: Option<Uuid>,
        interactions_enabled: bool,
    ) -> Option<CueTableAction> {
        let cue_table_started = Instant::now();
        let cue_count = cues.len();
        let mut action = None;

        let cue_names: std::collections::HashMap<Uuid, String> = cues
            .iter()
            .map(|c| {
                let label = if c.number.trim().is_empty() {
                    c.name.clone()
                } else {
                    format!("#{} {}", c.number, c.name)
                };
                (c.id, label)
            })
            .collect();
        let targetable_ids: HashSet<Uuid> = cues
            .iter()
            .filter(|cue| {
                matches!(&cue.cue_type, CueType::Audio | CueType::Group { .. })
                    || !cue.file_path.as_os_str().is_empty()
            })
            .map(|cue| cue.id)
            .collect();

        let row_h = Theme::scaled_event_size(28.0_f32);
        // The 26 px gutter is shared by header and rows: 18 px for the group
        // disclosure slot, 5 px for the color strip, and 3 px breathing room.
        // The old Status column (saved width index 7) is merged into Duration;
        // keeping the 9-value settings array preserves compatibility with older
        // user settings files.
        let display_order = build_display_order(cues, expanded_groups);
        let viewport_rect = ui.available_rect_before_wrap();
        let vertical_scrollbar_width =
            if display_order.len() as f32 * row_h + 28.0 > viewport_rect.height() {
                14.0
            } else {
                0.0
            };
        let available_columns_width =
            (viewport_rect.width() - 26.0 - vertical_scrollbar_width).max(0.0);
        let (display_widths, column_scale) =
            responsive_column_widths(column_widths, available_columns_width);
        let table_width = 26.0 + display_widths.iter().sum::<f32>();
        let sibling_locations = build_sibling_locations(cues);
        let group_child_counts: HashMap<Uuid, usize> = cues
            .iter()
            .filter_map(|cue| {
                if let CueType::Group { children, .. } = &cue.cue_type {
                    Some((cue.id, children.len()))
                } else {
                    None
                }
            })
            .collect();
        let display_ids: Vec<Uuid> = display_order
            .iter()
            .map(|(index, _)| cues[*index].id)
            .collect();

        let header_rect = Rect::from_min_size(viewport_rect.min, vec2(table_width, 28.0));
        let mut row_rects: Vec<Rect> = Vec::with_capacity(display_order.len());
        let mut drop_destination: Option<(Option<Uuid>, usize)> = None;
        let mut drop_line_y: Option<f32> = None;
        let drag_state_id = Id::new("cue_table_drag_state");
        let mut drag_state = if interactions_enabled {
            ui.data(|data| data.get_temp::<Option<CueDragState>>(drag_state_id))
                .flatten()
        } else {
            // A resize drag belongs to the lower panel, never to a cue row.
            // Clear any stale row-drag state as soon as CueTable is gated.
            ui.data_mut(|data| {
                data.insert_temp(drag_state_id, None::<CueDragState>);
            });
            None
        };

        // The columns are fitted to the available Cue List width, so a horizontal
        // scroll area is no longer needed. The vertical list alone scrolls.
        // Keep the actual visible clip rectangle: row hit-testing below has a
        // manual pointer fallback for drag/selection and must never inspect
        // off-screen rows that merely exist in the ScrollArea's virtual content.
        let mut cue_list_clip_rect = Rect::NOTHING;

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(26.0);
            let labels = [
                "Cue",
                "Type",
                "Name",
                "File / Target",
                "Pre-Wait",
                "Duration",
                "Post-Wait",
                "Continue",
            ];
            let saved_indices = [0usize, 1, 2, 3, 4, 5, 6, 8];

            let mut resize_boundaries = Vec::with_capacity(labels.len().saturating_sub(1));
            for (index, label) in labels.iter().enumerate() {
                let label_response = ui.add_sized(
                    [display_widths[index].max(0.0), 22.0],
                    Label::new(
                        RichText::new(*label)
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(11.0)),
                    )
                    .truncate(),
                );
                if index + 1 < labels.len() {
                    resize_boundaries.push((
                        index,
                        label_response.rect.right(),
                        label_response.rect.center().y,
                    ));
                }
            }

            // Register resize handles after all labels so a neighbouring label
            // cannot take pointer priority over a narrow column's divider.
            for (index, boundary_x, center_y) in resize_boundaries {
                const RESIZE_HANDLE_WIDTH: f32 = 10.0;
                let handle_rect = Rect::from_center_size(
                    pos2(boundary_x, center_y),
                    vec2(RESIZE_HANDLE_WIDTH, 22.0),
                );
                let resize_response = ui.interact(
                    handle_rect,
                    Id::new(("cue_column_resize_handle", index)),
                    Sense::drag(),
                );
                let start_id = Id::new(("cue_column_resize_start", index));
                if interactions_enabled && resize_response.drag_started() {
                    let start_x = ui
                        .ctx()
                        .pointer_latest_pos()
                        .map(|position| position.x)
                        .unwrap_or(handle_rect.center().x);
                    let current_width = display_widths[index];
                    let next_width = display_widths[index + 1];
                    ui.data_mut(|data| {
                        data.insert_temp(start_id, (current_width, start_x, next_width));
                    });
                }
                if interactions_enabled && resize_response.dragged() {
                    if let (Some((start_width, start_x, start_next_width)), Some(pointer)) = (
                        ui.data(|data| data.get_temp::<(f32, f32, f32)>(start_id)),
                        ui.ctx().pointer_latest_pos(),
                    ) {
                        let delta = pointer.x - start_x;
                        let (current_width, requested_next) =
                            resize_adjacent_column_widths(start_width, start_next_width, delta);

                        if column_scale > f32::EPSILON {
                            if index == 5 {
                                // Duration combines the legacy Duration + Status slots.
                                column_widths[5] = current_width / column_scale;
                                column_widths[7] = 0.0;
                            } else {
                                column_widths[saved_indices[index]] = current_width / column_scale;
                            }
                            column_widths[saved_indices[index + 1]] = requested_next / column_scale;
                        }
                    }
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                } else if resize_response.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
                if interactions_enabled && resize_response.drag_stopped() {
                    ui.data_mut(|data| {
                        let _ = data.remove_temp::<(f32, f32, f32)>(start_id);
                    });
                }
                ui.painter().line_segment(
                    [
                        pos2(handle_rect.center().x, handle_rect.top() + 3.0),
                        pos2(handle_rect.center().x, handle_rect.bottom() - 3.0),
                    ],
                    Stroke::new(
                        1.5_f32,
                        if resize_response.hovered() || resize_response.dragged() {
                            Theme::accent()
                        } else {
                            Theme::border()
                        },
                    ),
                );
            }
        });
        ui.add(Separator::default().horizontal());

        egui::ScrollArea::vertical()
            .id_salt("cue_table_vertical_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                cue_list_clip_rect = ui.clip_rect();
                ui.set_min_width(table_width);
                let mut completed_group_frames: Vec<Rect> = Vec::new();
                let mut group_frame_stack: Vec<(u8, Rect)> = Vec::new();
                for &(cue_idx, indent) in &display_order {
                    let cue = &mut cues[cue_idx];
                    let is_selected = selected_ids.contains(&cue.id) || *selected == Some(cue.id);
                    let missing_file = matches!(&cue.cue_type, CueType::Audio)
                        && (cue.file_path.as_os_str().is_empty() || !cue.file_path.is_file());
                    let output_issue = output_issues.get(&cue.id);
                    let row_has_issue = missing_file
                        || output_issue.is_some()
                        || matches!(&cue.state, CueState::Error(_));
                    let row_start = ui.cursor().min;
                    let row_rect = Rect::from_min_size(row_start, vec2(table_width, row_h));
                    row_rects.push(row_rect);
                    if scroll_to_cue == Some(cue.id) {
                        // scroll_to_rect normally does nothing when the row is
                        // already visible. Request a viewport-sized rectangle
                        // centered on the cue so navigation consistently places
                        // the selected row in the middle of the list.
                        let viewport_height = ui.clip_rect().height().max(row_h);
                        let centered_request = Rect::from_center_size(
                            row_rect.center(),
                            vec2(row_rect.width(), viewport_height),
                        );
                        ui.scroll_to_rect(centered_request, Some(Align::Center));
                    }

                    // Close frames for groups whose visible subtree has ended.
                    while group_frame_stack
                        .last()
                        .map(|(depth, _)| *depth >= indent)
                        .unwrap_or(false)
                    {
                        if let Some((_, rect)) = group_frame_stack.pop() {
                            completed_group_frames.push(rect);
                        }
                    }
                    for (_, frame_rect) in group_frame_stack.iter_mut() {
                        *frame_rect = frame_rect.union(row_rect);
                    }
                    let is_group_row = matches!(&cue.cue_type, CueType::Group { .. });
                    // Every group gets its own green frame. A collapsed group
                    // naturally closes after its header row; an expanded group
                    // encloses all visible descendants.
                    if is_group_row {
                        group_frame_stack.push((indent, row_rect));
                    }

                    // Base row background, followed by user cue tint and a subtle state overlay.
                    let base_bg = Self::row_bg(cue, cue_idx);
                    ui.painter().rect_filled(row_rect, 0.0_f32, base_bg);

                    if let Some(cue_tint) = cue.color.row_bg_egui() {
                        ui.painter().rect_filled(row_rect, 0.0_f32, cue_tint);
                    }

                    let is_playing = matches!(
                        &cue.state,
                        CueState::Playing | CueState::FadingIn | CueState::FadingOut
                    );
                    let is_paused = cue.state == CueState::Paused;
                    if is_playing {
                        ui.painter().rect_stroke(
                            row_rect.shrink(0.5),
                            0.0_f32,
                            Stroke::new(2.0_f32, Theme::playing_outline()),
                            StrokeKind::Inside,
                        );
                    }
                    if is_paused {
                        ui.painter().rect_stroke(
                            row_rect.shrink(0.5),
                            0.0_f32,
                            Stroke::new(2.0_f32, Theme::pause_outline()),
                            StrokeKind::Inside,
                        );
                    }
                    if is_selected {
                        ui.painter()
                            .rect_filled(row_rect, 0.0_f32, Theme::selected_overlay());
                    }

                    // Start a row drag from any cell, including labels, target,
                    // pre/post-wait, status, and the group disclosure area. This
                    // does not depend on which child widget owns the pointer.
                    // IMPORTANT: ScrollArea keeps all rows in virtual content,
                    // including rows below its visible viewport. Manual pointer
                    // hit-testing must be clipped explicitly or clicks in the
                    // bottom Inspector panel can select invisible Cue List rows.
                    let pointer_pos = interactions_enabled
                        .then(|| {
                            ui.ctx()
                                .pointer_latest_pos()
                                .filter(|position| ui.clip_rect().contains(*position))
                        })
                        .flatten();
                    let click_is_on_row_layer = pointer_pos.is_some_and(|pos| {
                        let blocked_by_floating = ui.ctx().data(|d| {
                            d.get_temp::<Option<Rect>>(egui::Id::new("parametric_eq_window_rect"))
                                .flatten()
                                .is_some_and(|rect| rect.expand(4.0).contains(pos))
                        });
                        !blocked_by_floating
                            && ui
                                .ctx()
                                .layer_id_at(pos)
                                .is_some_and(|layer| layer == ui.layer_id())
                    });
                    let primary_pressed = interactions_enabled
                        && ui.input(|input| input.pointer.button_pressed(PointerButton::Primary));
                    if drag_state.is_none()
                        && primary_pressed
                        && click_is_on_row_layer
                        && pointer_pos
                            .map(|position| row_rect.contains(position))
                            .unwrap_or(false)
                    {
                        drag_state = pointer_pos.map(|start_pos| CueDragState {
                            source_id: cue.id,
                            start_pos,
                            dragged_ids: Vec::new(),
                            active: false,
                        });
                    }
                    if let Some(state) = drag_state.as_mut() {
                        if !state.active
                            && ui.input(|input| input.pointer.button_down(PointerButton::Primary))
                        {
                            if let Some(position) = pointer_pos {
                                if state.start_pos.distance(position) >= 6.0 {
                                    state.dragged_ids = if selected_ids.contains(&state.source_id)
                                        && selected_ids.len() > 1
                                    {
                                        display_ids
                                            .iter()
                                            .filter(|id| selected_ids.contains(*id))
                                            .copied()
                                            .collect()
                                    } else {
                                        *selected = Some(state.source_id);
                                        selected_ids.clear();
                                        selected_ids.insert(state.source_id);
                                        *selection_anchor = Some(state.source_id);
                                        vec![state.source_id]
                                    };
                                    state.active = true;
                                }
                            }
                        }
                    }

                    let active_drag_ids: Vec<Uuid> = drag_state
                        .as_ref()
                        .filter(|state| state.active)
                        .map(|state| state.dragged_ids.clone())
                        .unwrap_or_default();
                    if active_drag_ids.contains(&cue.id) {
                        ui.painter().rect_filled(
                            row_rect,
                            2.0_f32,
                            Color32::from_rgba_unmultiplied(90, 170, 255, 55),
                        );
                        ui.painter().rect_stroke(
                            row_rect,
                            2.0_f32,
                            Stroke::new(2.0_f32, Theme::selection_outline()),
                            StrokeKind::Inside,
                        );
                    }

                    if is_selected {
                        let selected_frame = if row_has_issue || is_paused || is_playing {
                            row_rect.shrink(2.5)
                        } else {
                            row_rect
                        };
                        ui.painter().rect_stroke(
                            selected_frame,
                            2.0_f32,
                            Stroke::new(2.0_f32, Theme::selection_outline()),
                            StrokeKind::Inside,
                        );
                    }

                    if row_has_issue {
                        ui.painter().rect_stroke(
                            row_rect.shrink(0.5),
                            0.0_f32,
                            Stroke::new(2.0_f32, Theme::error_border()),
                            StrokeKind::Inside,
                        );
                    }

                    // Background row interaction spans every visible column. It is
                    // registered before controls so static cells remain draggable.
                    let row_resp = ui.interact(
                        row_rect,
                        Id::new(("cue_row_click", cue.id)),
                        Sense::click_and_drag(),
                    );
                    let row_resp = if row_has_issue {
                        let mut reasons = Vec::new();
                        if missing_file {
                            reasons
                                .push("Audio file is missing or cannot be accessed.".to_string());
                        }
                        if let Some(reason) = output_issue {
                            reasons.push(reason.clone());
                        }
                        if let CueState::Error(message) = &cue.state {
                            if !reasons.iter().any(|reason| reason == message) {
                                reasons.push(message.clone());
                            }
                        }
                        row_resp.on_hover_text(reasons.join("\n"))
                    } else {
                        row_resp
                    };
                    let mut target_cell_rect = Rect::NOTHING;
                    let mut cue_number_rect = Rect::NOTHING;
                    let mut name_cell_rect = Rect::NOTHING;
                    let mut pre_wait_rect = Rect::NOTHING;
                    let mut duration_cell_rect = Rect::NOTHING;
                    let mut post_wait_rect = Rect::NOTHING;
                    let mut continue_cell_rect = Rect::NOTHING;
                    let _resp = ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        // Reserve a real horizontal disclosure slot for every row.
                        // ui.add_space() is vertical in egui, so it cannot align columns.
                        let is_group = matches!(&cue.cue_type, CueType::Group { .. });
                        let (arrow_rect, arrow_response) = ui.allocate_exact_size(
                            vec2(18.0, row_h),
                            if is_group {
                                Sense::click()
                            } else {
                                Sense::hover()
                            },
                        );
                        if is_group {
                            let open = expanded_groups.contains(&cue.id);
                            let center = arrow_rect.center();
                            let points = if open {
                                vec![
                                    pos2(center.x - 5.0, center.y - 2.5),
                                    pos2(center.x + 5.0, center.y - 2.5),
                                    pos2(center.x, center.y + 4.5),
                                ]
                            } else {
                                vec![
                                    pos2(center.x - 2.5, center.y - 5.0),
                                    pos2(center.x - 2.5, center.y + 5.0),
                                    pos2(center.x + 4.5, center.y),
                                ]
                            };
                            ui.painter().add(Shape::convex_polygon(
                                points,
                                Theme::text_dim(),
                                Stroke::NONE,
                            ));
                            if interactions_enabled && arrow_response.clicked() {
                                if open {
                                    expanded_groups.remove(&cue.id);
                                } else {
                                    expanded_groups.insert(cue.id);
                                }
                            }
                        }

                        // Цветная полоска слева
                        let (strip_rect, _) =
                            ui.allocate_exact_size(vec2(5.0, row_h), Sense::hover());
                        ui.painter()
                            .rect_filled(strip_rect, 0.0_f32, cue.color.to_egui());
                        ui.allocate_exact_size(vec2(3.0, row_h), Sense::hover());

                        // Cue number — double-click to edit; an empty value is allowed.
                        let is_editing_number =
                            matches!(editing, Some((id, EditField::Number, _)) if *id == cue.id);
                        if is_editing_number {
                            if let Some((_, _, ref mut buf)) = editing {
                                let response = Theme::input_scope(ui, |ui| {
                                    ui.add_sized(
                                        [display_widths[0], row_h],
                                        TextEdit::singleline(buf)
                                            .margin(Theme::text_edit_margin())
                                            .font(TextStyle::Monospace),
                                    )
                                })
                                .inner;
                                cue_number_rect = response.rect;
                                if *editing_focus_pending {
                                    response.request_focus();
                                    *editing_focus_pending = false;
                                }
                                if response.lost_focus() || ui.input(|i| i.key_pressed(Key::Enter))
                                {
                                    action = Some(CueTableAction::EditConfirm(
                                        cue.id,
                                        EditField::Number,
                                        buf.clone(),
                                    ));
                                }
                                if ui.input(|i| i.key_pressed(Key::Escape)) {
                                    action = Some(CueTableAction::EditCancel);
                                }
                            }
                        } else {
                            let number_label = ui.add_sized(
                                [display_widths[0], row_h],
                                Label::new(
                                    RichText::new(&cue.number)
                                        .color(Theme::accent_text())
                                        .monospace()
                                        .size(Theme::scaled_font_size(12.0)),
                                )
                                .truncate()
                                .selectable(false)
                                .sense(Sense::hover()),
                            );
                            cue_number_rect = number_label.rect;
                        }

                        // Type — render the matching monochrome SVG instead of
                        // an emoji glyph. Playing cues use a dedicated running
                        // note symbol while inactive cues retain their actual cue-type icon.
                        let type_icon_key = if is_playing {
                            "running"
                        } else {
                            cue.cue_type.icon()
                        };
                        let type_icon_color = if is_playing {
                            Theme::text_active()
                        } else {
                            Theme::accessible_text()
                        };
                        let (type_rect, type_response) =
                            ui.allocate_exact_size(vec2(display_widths[1], row_h), Sense::hover());
                        let icon_size = (if is_paused { 12.0_f32 } else { 18.0_f32 })
                            .min((row_h - 4.0).max(10.0));
                        let cue_icon_center = if is_paused {
                            pos2(type_rect.center().x + 9.0, type_rect.center().y)
                        } else {
                            type_rect.center()
                        };
                        if is_paused {
                            if let Some(texture_id) = icons.texture_id_for_color(
                                ui.ctx(),
                                "pause",
                                appearance,
                                Theme::pause_outline(),
                            ) {
                                let pause_rect = Rect::from_center_size(
                                    pos2(type_rect.center().x - 10.0, type_rect.center().y),
                                    Vec2::splat(icon_size),
                                );
                                ui.painter().image(
                                    texture_id,
                                    pause_rect,
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
                        }
                        if let Some(texture_id) = icons.texture_id_for_color(
                            ui.ctx(),
                            type_icon_key,
                            appearance,
                            type_icon_color,
                        ) {
                            let icon_rect =
                                Rect::from_center_size(cue_icon_center, Vec2::splat(icon_size));
                            ui.painter().image(
                                texture_id,
                                icon_rect,
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                        type_response.on_hover_text(if is_paused {
                            format!("{} · Paused", cue.cue_type.label())
                        } else {
                            cue.cue_type.label().to_string()
                        });

                        // Name — двойной клик по имени запускает редактирование
                        let is_editing_name =
                            matches!(editing, Some((id, EditField::Name, _)) if *id == cue.id);
                        if is_editing_name {
                            if let Some((_, _, ref mut buf)) = editing {
                                let indent_width = (indent as f32 * 16.0).min(display_widths[2]);
                                ui.add_space(indent_width);
                                let name_width = (display_widths[2] - indent_width).max(0.0);
                                let r = Theme::input_scope(ui, |ui| {
                                    ui.add_sized(
                                        [name_width, row_h],
                                        TextEdit::singleline(buf)
                                            .margin(Theme::text_edit_margin())
                                            .font(TextStyle::Body),
                                    )
                                })
                                .inner;
                                name_cell_rect = r.rect;
                                if *editing_focus_pending {
                                    r.request_focus();
                                    *editing_focus_pending = false;
                                }
                                if r.lost_focus() || ui.input(|i| i.key_pressed(Key::Enter)) {
                                    action = Some(CueTableAction::EditConfirm(
                                        cue.id,
                                        EditField::Name,
                                        buf.clone(),
                                    ));
                                }
                                if ui.input(|i| i.key_pressed(Key::Escape)) {
                                    action = Some(CueTableAction::EditCancel);
                                }
                            }
                        } else {
                            let indent_width = (indent as f32 * 16.0).min(display_widths[2]);
                            ui.add_space(indent_width);
                            let name_width = (display_widths[2] - indent_width).max(0.0);
                            let name_label = ui.add_sized(
                                [name_width, row_h],
                                Label::new(
                                    RichText::new(&cue.name)
                                        .color(Self::name_color(cue))
                                        .size(Theme::scaled_font_size(13.0))
                                        .strong(),
                                )
                                .truncate()
                                .selectable(false)
                                .sense(Sense::hover()),
                            );
                            name_cell_rect = name_label.rect;
                        }

                        // File / Target
                        let target_desc = Self::describe_target(cue, &cue_names);
                        let target_tooltip = target_desc.clone();
                        let target_cell = ui
                            .add_sized(
                                [display_widths[3], row_h],
                                Label::new(
                                    RichText::new(target_desc)
                                        .color(Theme::accessible_muted_text())
                                        .size(Theme::scaled_font_size(11.0)),
                                )
                                .truncate()
                                .selectable(false)
                                .sense(Sense::hover()),
                            )
                            .on_hover_text(target_tooltip);
                        target_cell_rect = target_cell.rect;

                        // Pre-Wait (двойной клик = редактирование)
                        pre_wait_rect = Self::wait_cell(
                            ui,
                            cue.id,
                            EditField::PreWait,
                            cue.pre_wait_secs,
                            display_widths[4],
                            row_h,
                            Theme::accent_text(),
                            WaitPhase::Pre,
                            cue.wait_phase,
                            cue.wait_started_at,
                            cue.wait_paused_at,
                            cue.wait_duration_secs,
                            editing,
                            editing_focus_pending,
                            &mut action,
                            indent,
                        );

                        // Duration. Fade events can be edited directly in the Cue List.
                        let is_fade_cue = matches!(&cue.cue_type, CueType::Fade { .. });
                        let is_editing_duration = matches!(
                            editing,
                            Some((id, EditField::Duration, _)) if *id == cue.id
                        );
                        if is_fade_cue && is_editing_duration {
                            if let Some((_, _, ref mut buf)) = editing {
                                let response = Theme::input_scope(ui, |ui| {
                                    ui.add_sized(
                                        [display_widths[5], row_h],
                                        TextEdit::singleline(buf)
                                            .margin(Theme::text_edit_margin())
                                            .font(TextStyle::Monospace),
                                    )
                                })
                                .inner;
                                duration_cell_rect = response.rect;
                                if *editing_focus_pending {
                                    response.request_focus();
                                    *editing_focus_pending = false;
                                }
                                if response.lost_focus() || ui.input(|i| i.key_pressed(Key::Enter))
                                {
                                    action = Some(CueTableAction::EditConfirm(
                                        cue.id,
                                        EditField::Duration,
                                        buf.clone(),
                                    ));
                                }
                                if ui.input(|i| i.key_pressed(Key::Escape)) {
                                    action = Some(CueTableAction::EditCancel);
                                }
                            }
                        } else {
                            let (rect, response) = ui.allocate_exact_size(
                                vec2(display_widths[5], row_h - 8.0),
                                Sense::hover(),
                            );
                            duration_cell_rect = rect;
                            let loop_repeats = loop_repeats_display(cue);
                            let is_playing = matches!(
                                &cue.state,
                                CueState::Playing | CueState::FadingIn | CueState::FadingOut
                            );
                            if is_playing
                                && (cue.effective_duration() > 0.0 || loop_repeats.is_some())
                            {
                                let duration = cue.effective_duration();
                                let (progress, remaining) = if duration <= 0.0 {
                                    (0.0, 0.0)
                                } else if matches!(&cue.cue_type, CueType::Fade { .. }) {
                                    (
                                        (cue.position_secs / duration.max(0.001)).clamp(0.0, 1.0)
                                            as f32,
                                        (duration - cue.position_secs).max(0.0),
                                    )
                                } else {
                                    (cue.progress(), cue.remaining_secs())
                                };
                                let bar_rect = Rect::from_min_size(
                                    rect.min,
                                    vec2(rect.width() * progress, rect.height()),
                                );
                                ui.painter().rect_filled(
                                    bar_rect,
                                    2.0_f32,
                                    Theme::bg_active().linear_multiply(0.8_f32),
                                );
                                ui.painter().with_clip_rect(rect).text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    loop_repeats
                                        .as_ref()
                                        .map(|remaining_repeats| {
                                            format!(
                                                "{} ({remaining_repeats})",
                                                format_timecode(cue.position_secs)
                                            )
                                        })
                                        .unwrap_or_else(|| format_duration(remaining)),
                                    FontId::monospace(Theme::scaled_font_size(10.0)),
                                    Theme::text_active(),
                                );
                            } else if cue.state == CueState::Paused
                                || (cue.state == CueState::Stopped && cue.position_secs > 0.0)
                            {
                                // Keep the frozen/parked playhead position visible
                                // in Duration for paused cues and waveform-seek markers.
                                let position = cue.position_secs.max(0.0);
                                let progress = cue.progress();
                                let bar_rect = Rect::from_min_size(
                                    rect.min,
                                    vec2(rect.width() * progress, rect.height()),
                                );
                                ui.painter().rect_filled(
                                    bar_rect,
                                    2.0_f32,
                                    Theme::border().linear_multiply(0.35),
                                );
                                ui.painter().with_clip_rect(rect).text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    loop_repeats
                                        .as_ref()
                                        .map(|remaining_repeats| {
                                            format!(
                                                "{} ({remaining_repeats})",
                                                format_timecode(position)
                                            )
                                        })
                                        .unwrap_or_else(|| format_duration(position)),
                                    FontId::monospace(Theme::scaled_font_size(10.0)),
                                    Theme::accessible_muted_text(),
                                );
                            } else if matches!(&cue.state, CueState::Loading | CueState::Error(_)) {
                                let (label, color) = status_label(&cue.state);
                                ui.painter().with_clip_rect(rect).text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    label,
                                    FontId::proportional(Theme::scaled_font_size(11.0)),
                                    color,
                                );
                            } else if matches!(&cue.cue_type, CueType::Comment { .. }) {
                                ui.painter().with_clip_rect(rect).text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    "comment",
                                    FontId::proportional(Theme::scaled_font_size(10.0)),
                                    Theme::text_dim(),
                                );
                            } else {
                                let duration = cue.effective_duration();
                                let (label, color) = if duration > 0.0 {
                                    (format_duration(duration), Theme::text_dim())
                                } else if cue.state == CueState::Waiting
                                    && cue.wait_phase != WaitPhase::None
                                {
                                    ("—".to_string(), Theme::text_dim())
                                } else {
                                    let (state, state_color) = status_label(&cue.state);
                                    (state.to_string(), state_color)
                                };
                                let label = loop_repeats
                                    .as_ref()
                                    .map(|remaining_repeats| {
                                        format!("{label} ({remaining_repeats})")
                                    })
                                    .unwrap_or(label);
                                ui.painter().with_clip_rect(rect).text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    label,
                                    FontId::monospace(Theme::scaled_font_size(10.0)),
                                    color,
                                );
                            }
                            let _ = response;
                        }

                        // Post-Wait
                        post_wait_rect = Self::wait_cell(
                            ui,
                            cue.id,
                            EditField::PostWait,
                            cue.post_wait_secs,
                            display_widths[6],
                            row_h,
                            Theme::accent2_text(),
                            WaitPhase::Post,
                            cue.wait_phase,
                            cue.wait_started_at,
                            cue.wait_paused_at,
                            cue.wait_duration_secs,
                            editing,
                            editing_focus_pending,
                            &mut action,
                            indent,
                        );

                        // Continue
                        let continue_response = ui.push_id(("continue_combo", cue.id), |ui| {
                            if matches!(&cue.cue_type, CueType::Comment { .. }) {
                                ui.add_sized(
                                    [display_widths[7], row_h],
                                    Label::new(RichText::new("—").color(Theme::text_dim()))
                                        .selectable(false)
                                        .sense(Sense::hover()),
                                )
                            } else {
                                let cell_rect = ui
                                    .allocate_exact_size(
                                        vec2(display_widths[7], row_h),
                                        Sense::hover(),
                                    )
                                    .0;
                                // Keep the compact control vertically centered in
                                // its row; the popup itself is constrained to the
                                // available column width below.
                                let compact_rect = cell_rect.shrink2(vec2(0.0, 4.0));
                                ui.scope_builder(
                                    egui::UiBuilder::new().max_rect(compact_rect),
                                    |ui| {
                                        ui.spacing_mut().button_padding = vec2(0.0, 0.0);
                                        ui.spacing_mut().interact_size.y =
                                            compact_rect.height().max(18.0);
                                        let combo = Theme::input_scope(ui, |ui| {
                                            egui::ComboBox::from_id_salt("cont")
                                                .width(display_widths[7].max(0.0))
                                                .height(130.0)
                                                // Paint the selected label ourselves below so it can
                                                // be centered independently of the ComboBox arrow.
                                                .selected_text("")
                                                .show_ui(ui, |ui| {
                                                    let screen_width =
                                                        ui.ctx().screen_rect().width();
                                                    let popup_width = display_widths[7]
                                                        .max(128.0)
                                                        .min((screen_width - 16.0).max(80.0));
                                                    ui.set_min_width(popup_width);
                                                    ui.set_max_width(popup_width);
                                                    ui.style_mut().wrap_mode =
                                                        Some(egui::TextWrapMode::Wrap);
                                                    ui.with_layout(
                                                        egui::Layout::top_down_justified(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            for mode in ContinueMode::ALL {
                                                                ui.selectable_value(
                                                                    &mut cue.continue_mode,
                                                                    mode.clone(),
                                                                    RichText::new(mode.label())
                                                                        .size(
                                                                            Theme::scaled_font_size(
                                                                                12.0,
                                                                            ),
                                                                        ),
                                                                );
                                                            }
                                                        },
                                                    );
                                                })
                                        })
                                        .inner;

                                        let combo_rect = combo.response.rect;
                                        let selected_text_rect = egui::Rect::from_min_max(
                                            combo_rect.left_top(),
                                            egui::pos2(
                                                (combo_rect.right() - 18.0).max(combo_rect.left()),
                                                combo_rect.bottom(),
                                            ),
                                        );
                                        ui.painter().with_clip_rect(selected_text_rect).text(
                                            selected_text_rect.center(),
                                            egui::Align2::CENTER_CENTER,
                                            cue.continue_mode.label(),
                                            FontId::proportional(Theme::scaled_font_size(12.0)),
                                            Theme::text(),
                                        );
                                        combo.response.on_hover_text(cue.continue_mode.label())
                                    },
                                )
                                .inner
                            }
                        });
                        continue_cell_rect = continue_response.response.rect;
                        ui.spacing_mut().item_spacing.x = 8.0;
                    });

                    let pointer_position = pointer_pos;
                    let pointer_clicked_in_row = ui
                        .input(|input| input.pointer.button_clicked(PointerButton::Primary))
                        && pointer_position
                            .map(|position| row_rect.contains(position))
                            .unwrap_or(false);
                    // A ComboBox popup is rendered on its own foreground layer.
                    // Do not use the row's manual pointer fallback when the click
                    // belongs to that popup, otherwise selecting a Continue mode
                    // also selects the row underneath it.
                    let clicked_continue_control = pointer_position
                        .map(|position| continue_cell_rect.contains(position))
                        .unwrap_or(false);
                    let pointer_is_in_cue_viewport = pointer_position
                        .map(|position| cue_list_clip_rect.contains(position))
                        .unwrap_or(false);
                    if interactions_enabled
                        && pointer_is_in_cue_viewport
                        && click_is_on_row_layer
                        && (row_resp.clicked() || pointer_clicked_in_row)
                        && !clicked_continue_control
                    {
                        let modifiers = ui.input(|input| input.modifiers);
                        Self::apply_selection(
                            cue.id,
                            &display_ids,
                            selected,
                            selected_ids,
                            selection_anchor,
                            modifiers,
                        );
                    }

                    let row_double_clicked = ui
                        .input(|input| input.pointer.button_double_clicked(PointerButton::Primary))
                        && click_is_on_row_layer
                        && pointer_position
                            .map(|position| row_rect.contains(position))
                            .unwrap_or(false);
                    if interactions_enabled
                        && pointer_is_in_cue_viewport
                        && click_is_on_row_layer
                        && (row_resp.double_clicked() || row_double_clicked)
                    {
                        if let Some(position) = pointer_position {
                            if cue_number_rect.contains(position) {
                                action = Some(CueTableAction::StartEdit(
                                    cue.id,
                                    EditField::Number,
                                    cue.number.clone(),
                                ));
                            } else if name_cell_rect.contains(position) {
                                action = Some(CueTableAction::StartEdit(
                                    cue.id,
                                    EditField::Name,
                                    cue.name.clone(),
                                ));
                            } else if pre_wait_rect.contains(position) {
                                action = Some(CueTableAction::StartEdit(
                                    cue.id,
                                    EditField::PreWait,
                                    format_timecode(cue.pre_wait_secs),
                                ));
                            } else if post_wait_rect.contains(position) {
                                action = Some(CueTableAction::StartEdit(
                                    cue.id,
                                    EditField::PostWait,
                                    format_timecode(cue.post_wait_secs),
                                ));
                            } else if duration_cell_rect.contains(position)
                                && matches!(&cue.cue_type, CueType::Fade { .. })
                            {
                                action = Some(CueTableAction::StartEdit(
                                    cue.id,
                                    EditField::Duration,
                                    format!("{:.2}", cue.effective_duration()),
                                ));
                            }
                        }
                    }

                    if drag_state
                        .as_ref()
                        .map(|state| state.active)
                        .unwrap_or(false)
                    {
                        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                        if let Some(position) =
                            pointer_pos.filter(|position| row_rect.contains(*position))
                        {
                            if !active_drag_ids.contains(&cue.id) {
                                let (parent_id, sibling_index) =
                                    sibling_locations.get(&cue.id).copied().unwrap_or((None, 0));
                                if is_group_row {
                                    // Only the central band of a group row means
                                    // "drop into group". Its upper/lower bands are
                                    // explicit before/after insertion zones.
                                    let relative_y = position.y - row_rect.top();
                                    let group_band = row_h * 0.28;
                                    if relative_y >= group_band && relative_y <= row_h - group_band
                                    {
                                        let child_count =
                                            group_child_counts.get(&cue.id).copied().unwrap_or(0);
                                        drop_destination = Some((Some(cue.id), child_count));
                                        drop_line_y = None;
                                        ui.painter().rect_stroke(
                                            row_rect,
                                            2.0_f32,
                                            Stroke::new(2.0_f32, Theme::group_outline()),
                                            StrokeKind::Inside,
                                        );
                                    } else {
                                        let before = relative_y < row_h * 0.5;
                                        drop_destination = Some((
                                            parent_id,
                                            sibling_index + (if before { 0 } else { 1 }),
                                        ));
                                        drop_line_y = Some(if before {
                                            row_rect.top()
                                        } else {
                                            row_rect.bottom()
                                        });
                                    }
                                } else {
                                    let before = position.y < row_rect.center().y;
                                    drop_destination = Some((
                                        parent_id,
                                        sibling_index + (if before { 0 } else { 1 }),
                                    ));
                                    drop_line_y = Some(if before {
                                        row_rect.top()
                                    } else {
                                        row_rect.bottom()
                                    });
                                }
                            }
                        }

                        let primary_dragged_id = drag_state.as_ref().map(|state| state.source_id);
                        let is_targetable = matches!(
                            &cue.cue_type,
                            CueType::Play { .. }
                                | CueType::Pause { .. }
                                | CueType::Stop { .. }
                                | CueType::Fade { .. }
                        );
                        let pointer_over_target = pointer_pos
                            .map(|position| target_cell_rect.contains(position))
                            .unwrap_or(false);
                        let released_over_target = interactions_enabled
                            && ui.input(|input| {
                                input.pointer.button_released(PointerButton::Primary)
                            });
                        if let Some(pid) = primary_dragged_id {
                            let valid_target =
                                pid != cue.id && is_targetable && targetable_ids.contains(&pid);
                            if pointer_over_target && valid_target {
                                ui.painter().rect_stroke(
                                    target_cell_rect,
                                    2.0,
                                    Stroke::new(2.0_f32, Theme::group_outline()),
                                    StrokeKind::Inside,
                                );
                                if released_over_target {
                                    action = Some(CueTableAction::AssignTarget(pid, cue.id));
                                    drag_state = None;
                                    drop_destination = None;
                                    drop_line_y = None;
                                }
                            }
                        }
                    }

                    // Контекстное меню
                    row_resp.context_menu(|ui| {
                        if ui.button("▶  Play / Trigger").clicked() {
                            action = Some(CueTableAction::Play(cue.id));
                            ui.close_menu();
                        }
                        if ui.button("Copy event").clicked() {
                            action = Some(CueTableAction::Copy(cue.id));
                            ui.close_menu();
                        }
                        if ui.button("Paste after this event").clicked() {
                            action = Some(CueTableAction::Paste(cue.id));
                            ui.close_menu();
                        }
                        if ui.button("⏸  Pause").clicked() {
                            action = Some(CueTableAction::Pause(cue.id));
                            ui.close_menu();
                        }
                        if ui.button("⏹  Stop").clicked() {
                            action = Some(CueTableAction::Stop(cue.id));
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("⬆  Move Up").clicked() {
                            action = Some(CueTableAction::MoveUp(cue.id));
                            ui.close_menu();
                        }
                        if ui.button("⬇  Move Down").clicked() {
                            action = Some(CueTableAction::MoveDown(cue.id));
                            ui.close_menu();
                        }
                        if ui.button("Clear cue number").clicked() {
                            action = Some(CueTableAction::ClearNumber(cue.id));
                            ui.close_menu();
                        }
                        if ui.button("✏  Rename").clicked() {
                            action = Some(CueTableAction::StartEdit(
                                cue.id,
                                EditField::Name,
                                cue.name.clone(),
                            ));
                            ui.close_menu();
                        }
                        if ui.button("🗑  Delete").clicked() {
                            action = Some(CueTableAction::Delete(cue.id));
                            ui.close_menu();
                        }
                        ui.separator();
                        ui.menu_button("🎨  Color", |ui| {
                            for color in CueColor::ALL {
                                if ui
                                    .add(
                                        Button::new(
                                            RichText::new(color.label()).color(
                                                Theme::contrasting_text_color(color.to_egui()),
                                            ),
                                        )
                                        .fill(color.to_egui()),
                                    )
                                    .clicked()
                                {
                                    action = Some(CueTableAction::SetColor(cue.id, *color));
                                    ui.close_menu();
                                }
                            }
                        });
                    });

                    if missing_file {
                        let tooltip_response = ui.interact(
                            row_rect,
                            Id::new(("missing_file_tooltip", cue.id)),
                            Sense::hover(),
                        );
                        let missing_path = if cue.file_path.as_os_str().is_empty() {
                            "No file path assigned".to_string()
                        } else {
                            cue.file_path.display().to_string()
                        };
                        tooltip_response
                            .on_hover_text(format!("Missing media file: {missing_path}"));
                    }

                    ui.add_space(1.0);
                }
                while let Some((_, rect)) = group_frame_stack.pop() {
                    completed_group_frames.push(rect);
                }
                for rect in completed_group_frames {
                    // A clear outline encloses the group header and every
                    // visible descendant. Collapsed groups retain a frame
                    // around their header row so they remain recognizable.
                    let outline = rect.expand2(vec2(3.0, 2.0));
                    ui.painter().rect_stroke(
                        outline,
                        5.0,
                        Stroke::new(2.0_f32, Theme::group_outline()),
                        StrokeKind::Inside,
                    );
                    ui.painter().line_segment(
                        [
                            pos2(outline.left() + 1.0, outline.top() + 5.0),
                            pos2(outline.left() + 1.0, outline.bottom() - 5.0),
                        ],
                        Stroke::new(3.0_f32, Theme::group_outline()),
                    );
                }

                // A real end-of-list drop target lives inside the vertical
                // scroll content. If the final visible cue is a group child,
                // the drop remains in that group's sibling sequence.
                let tail_height = (viewport_rect.bottom() - ui.cursor().min.y).max(row_h);
                let (tail_rect, _) =
                    ui.allocate_exact_size(vec2(table_width, tail_height), Sense::hover());
                if drag_state
                    .as_ref()
                    .map(|state| state.active)
                    .unwrap_or(false)
                    && ui
                        .ctx()
                        .pointer_latest_pos()
                        .filter(|position| ui.clip_rect().contains(*position))
                        .map(|position| tail_rect.contains(position))
                        .unwrap_or(false)
                {
                    if let Some(last_id) = display_ids.last().copied() {
                        let (parent_id, sibling_index) = sibling_locations
                            .get(&last_id)
                            .copied()
                            .unwrap_or((None, 0));
                        drop_destination = Some((parent_id, sibling_index + 1));
                    } else {
                        drop_destination = Some((None, 0));
                    }
                    drop_line_y = Some(tail_rect.top() + 2.0);
                }

                if let Some(y) = drop_line_y {
                    let left = viewport_rect.left();
                    let right = left + table_width;
                    let mut x = left;
                    while x < right {
                        let end_x = (x + 7.0).min(right);
                        ui.painter().line_segment(
                            [pos2(x, y), pos2(end_x, y)],
                            Stroke::new(2.0_f32, Theme::group_outline()),
                        );
                        x += 12.0;
                    }
                }
            });

        if let Some(state) = drag_state.as_ref().filter(|state| state.active) {
            if let Some(pos) = ui.ctx().pointer_latest_pos() {
                let label = if state.dragged_ids.len() > 1 {
                    format!("{} selected events", state.dragged_ids.len())
                } else if let Some(dragged_cue) = cues.iter().find(|cue| cue.id == state.source_id)
                {
                    if dragged_cue.number.trim().is_empty() {
                        dragged_cue.name.clone()
                    } else {
                        format!("#{} {}", dragged_cue.number, dragged_cue.name)
                    }
                } else {
                    "Moving event".to_string()
                };
                let ghost_rect = Rect::from_center_size(pos, vec2(300.0, 24.0));
                ui.painter().rect_filled(
                    ghost_rect,
                    4.0,
                    Color32::from_rgba_unmultiplied(90, 170, 255, 180),
                );
                ui.painter().text(
                    ghost_rect.center(),
                    Align2::CENTER_CENTER,
                    label,
                    FontId::proportional(Theme::scaled_font_size(12.0)),
                    Theme::contrasting_text_color(Color32::from_rgb(90, 170, 255)),
                );
            }
        }

        // Keep the drag candidate and full selection across frames. On release,
        // emit exactly one move action and clear the temporary state.
        if !interactions_enabled {
            ui.data_mut(|data| data.insert_temp(drag_state_id, None::<CueDragState>));
        } else if ui.input(|input| input.pointer.any_released()) {
            if let Some(state) = drag_state.take().filter(|state| state.active) {
                if action.is_none() {
                    if let Some((parent_id, sibling_index)) = drop_destination {
                        action = Some(CueTableAction::MoveMultipleToPosition(
                            state.dragged_ids,
                            parent_id,
                            sibling_index,
                        ));
                    }
                }
            }
            ui.data_mut(|data| data.insert_temp(drag_state_id, None::<CueDragState>));
        } else {
            ui.data_mut(|data| data.insert_temp(drag_state_id, drag_state.clone()));
        }

        // Clicking unused table space clears every selection. Row/header widgets
        // are excluded, so normal clicks and column resizing keep their behaviour.
        let primary_clicked = interactions_enabled
            && ui.input(|input| input.pointer.button_clicked(PointerButton::Primary));
        if primary_clicked {
            if let Some(position) = ui.ctx().pointer_latest_pos() {
                let table_area_rect = Rect::from_min_size(
                    viewport_rect.min,
                    vec2(table_width, viewport_rect.height()),
                );
                // Blank-space clicks may clear selection only inside the
                // actually visible Cue List viewport, never inside the lower
                // Inspector panel or any clipped/off-screen portion of a row.
                let inside_table = table_area_rect.contains(position)
                    && cue_list_clip_rect.contains(position)
                    && ui
                        .ctx()
                        .layer_id_at(position)
                        .is_some_and(|layer| layer == ui.layer_id())
                    && !ui.ctx().data(|d| {
                        d.get_temp::<Option<Rect>>(egui::Id::new("parametric_eq_window_rect"))
                            .flatten()
                            .is_some_and(|rect| rect.expand(4.0).contains(position))
                    });
                let on_header = header_rect.contains(position);
                let on_row = row_rects.iter().any(|rect| rect.contains(position));
                if inside_table && !on_header && !on_row && action.is_none() {
                    action = Some(CueTableAction::Deselect);
                }
            }
        }

        let cue_table_elapsed = cue_table_started.elapsed();
        if cue_table_elapsed >= Duration::from_millis(8)
            && SLOW_CUE_TABLE_LOG_COUNTER
                .fetch_add(1, Ordering::Relaxed)
                .is_multiple_of(30)
        {
            tracing::debug!(
                "Cue List UI build took {:.2} ms for {} Cue(s)",
                cue_table_elapsed.as_secs_f64() * 1_000.0,
                cue_count
            );
        }

        action
    }

    fn apply_selection(
        cue_id: Uuid,
        visible_ids: &[Uuid],
        selected: &mut Option<Uuid>,
        selected_ids: &mut HashSet<Uuid>,
        anchor: &mut Option<Uuid>,
        modifiers: Modifiers,
    ) {
        if modifiers.shift {
            let anchor_id = (*anchor).or(*selected).unwrap_or(cue_id);
            if anchor.is_none() {
                *anchor = Some(anchor_id);
            }
            if let (Some(anchor_index), Some(target_index)) = (
                visible_ids.iter().position(|id| *id == anchor_id),
                visible_ids.iter().position(|id| *id == cue_id),
            ) {
                selected_ids.clear();
                let start = anchor_index.min(target_index);
                let end = anchor_index.max(target_index);
                selected_ids.extend(visible_ids[start..=end].iter().copied());
            } else {
                selected_ids.insert(cue_id);
            }
            *selected = Some(cue_id);
        } else if modifiers.ctrl {
            if !selected_ids.remove(&cue_id) {
                selected_ids.insert(cue_id);
            }
            if selected_ids.contains(&cue_id) {
                *selected = Some(cue_id);
            } else {
                *selected = selected_ids.iter().next().copied();
            }
            *anchor = Some(cue_id);
        } else {
            selected_ids.clear();
            selected_ids.insert(cue_id);
            *selected = Some(cue_id);
            *anchor = Some(cue_id);
        }
    }

    /// Ячейка Pre-Wait / Post-Wait с редактированием по двойному клику.
    #[allow(clippy::too_many_arguments)]
    fn wait_cell(
        ui: &mut Ui,
        cue_id: Uuid,
        field: EditField,
        value: f64,
        width: f32,
        row_h: f32,
        accent: Color32,
        phase: WaitPhase,
        active_phase: WaitPhase,
        wait_started_at: Option<Instant>,
        wait_paused_at: Option<Instant>,
        wait_duration_secs: f64,
        editing: &mut Option<(Uuid, EditField, String)>,
        editing_focus_pending: &mut bool,
        action: &mut Option<CueTableAction>,
        _indent: u8,
    ) -> Rect {
        let is_editing = matches!(editing, Some((id, f, _)) if *id == cue_id && *f == field);
        let now = wait_paused_at.unwrap_or_else(Instant::now);
        if is_editing {
            if let Some((_, _, ref mut buf)) = editing {
                let response = Theme::input_scope(ui, |ui| {
                    ui.add_sized(
                        [width, row_h],
                        TextEdit::singleline(buf)
                            .margin(Theme::text_edit_margin())
                            .font(TextStyle::Monospace),
                    )
                })
                .inner;
                if *editing_focus_pending {
                    response.request_focus();
                    *editing_focus_pending = false;
                }
                if response.lost_focus() || ui.input(|i| i.key_pressed(Key::Enter)) {
                    *action = Some(CueTableAction::EditConfirm(cue_id, field, buf.clone()));
                }
                if ui.input(|i| i.key_pressed(Key::Escape)) {
                    *action = Some(CueTableAction::EditCancel);
                }
                response.rect
            } else {
                Rect::NOTHING
            }
        } else if wait_countdown_is_visible(
            phase,
            active_phase,
            wait_started_at,
            wait_duration_secs,
            now,
        ) {
            if let Some(started_at) = wait_started_at.filter(|started_at| now >= *started_at) {
                let elapsed = now
                    .duration_since(started_at)
                    .as_secs_f64()
                    .min(wait_duration_secs);
                let progress = (elapsed / wait_duration_secs.max(0.001)).clamp(0.0, 1.0) as f32;
                let (rect, _) = ui.allocate_exact_size(vec2(width, row_h - 8.0), Sense::hover());
                let bar_rect =
                    Rect::from_min_size(rect.min, vec2(rect.width() * progress, rect.height()));
                ui.painter()
                    .rect_filled(bar_rect, 2.0_f32, accent.linear_multiply(0.28_f32));
                ui.painter().with_clip_rect(rect).text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    if wait_duration_secs - elapsed <= 0.0 {
                        "00:00.00".to_string()
                    } else {
                        format_duration(wait_duration_secs - elapsed)
                    },
                    FontId::monospace(Theme::scaled_font_size(10.0)),
                    accent,
                );
                rect
            } else {
                ui.add_sized(
                    [width, row_h],
                    Label::new(
                        RichText::new(format_duration(wait_duration_secs))
                            .color(accent)
                            .monospace()
                            .size(Theme::scaled_font_size(11.0)),
                    )
                    .truncate()
                    .selectable(false)
                    .sense(Sense::hover()),
                )
                .rect
            }
        } else {
            let txt = if value > 0.0 {
                format_duration(value)
            } else {
                "00:00.00".to_string()
            };
            ui.add_sized(
                [width, row_h],
                Label::new(
                    RichText::new(txt)
                        .color(if value > 0.0 {
                            accent
                        } else {
                            Theme::text_dim()
                        })
                        .monospace()
                        .size(Theme::scaled_font_size(11.0)),
                )
                .truncate()
                .selectable(false)
                .sense(Sense::hover()),
            )
            .rect
        }
    }

    fn describe_target(cue: &Cue, cue_names: &std::collections::HashMap<Uuid, String>) -> String {
        match &cue.cue_type {
            CueType::Audio => cue
                .file_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("—")
                .to_string(),
            CueType::Play { target_id } => {
                if let Some(tid) = target_id {
                    cue_names
                        .get(tid)
                        .cloned()
                        .unwrap_or_else(|| "Missing target".to_string())
                } else if !cue.file_path.as_os_str().is_empty() {
                    cue.file_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("—")
                        .to_string()
                } else {
                    "Target not selected".to_string()
                }
            }
            CueType::Pause {
                target_id,
                all_active,
            }
            | CueType::Stop {
                target_id,
                all_active,
            }
            | CueType::Fade {
                target_id,
                all_active,
                ..
            } => {
                if let Some(tid) = target_id {
                    cue_names
                        .get(tid)
                        .cloned()
                        .unwrap_or_else(|| "Missing target".to_string())
                } else if *all_active {
                    "All Active".to_string()
                } else {
                    "Target not selected".to_string()
                }
            }
            CueType::Midi {
                channel, message, ..
            } => format!("Ch {} • {}", channel, message.label()),
            CueType::Osc { address, .. } => address.clone(),
            CueType::Comment { text } => text
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("Comment")
                .to_string(),
            CueType::Group { mode, children, .. } => {
                format!("{} ({} cues)", mode.label(), children.len())
            }
        }
    }

    fn row_bg(cue: &Cue, idx: usize) -> Color32 {
        match cue.state {
            CueState::Waiting => Theme::bg_paused(),
            _ => {
                if idx.is_multiple_of(2) {
                    Theme::bg_row()
                } else {
                    Theme::bg_row_alt()
                }
            }
        }
    }

    fn name_color(cue: &Cue) -> Color32 {
        match cue.state {
            CueState::Playing | CueState::FadingIn => Theme::text_active(),
            CueState::Paused => Theme::accessible_muted_text(),
            CueState::Waiting => Theme::accessible_text(),
            _ => Theme::accessible_text(),
        }
    }
}

pub enum CueTableAction {
    Deselect,
    Copy(Uuid),
    Paste(Uuid),
    Play(Uuid),
    Stop(Uuid),
    Pause(Uuid),
    Delete(Uuid),
    MoveUp(Uuid),
    MoveDown(Uuid),
    MoveMultipleToPosition(Vec<Uuid>, Option<Uuid>, usize),
    StartEdit(Uuid, EditField, String),
    ClearNumber(Uuid),
    EditConfirm(Uuid, EditField, String),
    EditCancel,
    SetColor(Uuid, CueColor),
    AssignTarget(Uuid, Uuid),
}

fn status_label(state: &CueState) -> (&'static str, Color32) {
    match state {
        CueState::Stopped => ("stopped", Theme::accessible_muted_text()),
        CueState::Waiting => ("waiting", Theme::accessible_text()),
        CueState::Playing => ("playing", Theme::text_active()),
        CueState::Paused => ("paused", Theme::accessible_muted_text()),
        CueState::FadingIn => ("fade in", Theme::text_active()),
        CueState::FadingOut => ("fade out", Theme::accent_text()),
        CueState::Loading => ("loading…", Theme::accent_text()),
        CueState::Error(_) => ("error", Theme::error_text()),
    }
}

pub fn format_timecode(secs: f64) -> String {
    let total_centiseconds = (secs.max(0.0) * 100.0).round() as u64;
    let minutes = total_centiseconds / 6_000;
    let seconds = (total_centiseconds / 100) % 60;
    let centiseconds = total_centiseconds % 100;
    format!("{minutes:02}:{seconds:02}.{centiseconds:02}")
}

pub fn parse_timecode(value: &str) -> Option<f64> {
    let value = value.trim().replace(',', ".");
    if let Some((minutes, seconds)) = value.split_once(':') {
        let minutes = minutes.trim().parse::<u64>().ok()?;
        let seconds = seconds.trim().parse::<f64>().ok()?;
        if !seconds.is_finite() || !(0.0..60.0).contains(&seconds) {
            return None;
        }
        Some(minutes as f64 * 60.0 + seconds)
    } else {
        let seconds = value.parse::<f64>().ok()?;
        (seconds.is_finite() && seconds >= 0.0).then_some(seconds)
    }
}

fn loop_repeats_display(cue: &Cue) -> Option<String> {
    let runtime_state_is_active = matches!(
        &cue.state,
        CueState::Playing | CueState::FadingIn | CueState::FadingOut | CueState::Paused
    );
    if !cue.loop_region.enabled
        && !(runtime_state_is_active && cue.loop_repeats_remaining.is_some())
    {
        return None;
    }
    let configured_remaining = if cue.loop_region.count == -1 {
        -1
    } else {
        cue.loop_region.count.saturating_sub(1).max(0)
    };
    let remaining = if runtime_state_is_active {
        cue.loop_repeats_remaining.unwrap_or(configured_remaining)
    } else {
        configured_remaining
    };
    Some(if remaining == -1 {
        "∞".to_string()
    } else {
        remaining.to_string()
    })
}

pub fn format_duration(secs: f64) -> String {
    if secs <= 0.0 {
        return "--:--".to_string();
    }
    let m = (secs / 60.0) as u32;
    let s = secs as u32 % 60;
    let cs = ((secs.fract()) * 100.0) as u32;
    format!("{m:02}:{s:02}.{cs:02}")
}

#[cfg(test)]
mod tests {
    use super::{
        build_sibling_locations, format_timecode, loop_repeats_display, parse_timecode,
        resize_adjacent_column_widths, responsive_column_widths, visible_cue_ids,
        visible_navigation_cue_ids, wait_countdown_is_visible,
    };
    use crate::cue::{Cue, CueState, CueType, GroupMode, WaitPhase};
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    #[test]
    fn timecode_formats_minutes_seconds_and_hundredths() {
        assert_eq!(format_timecode(0.0), "00:00.00");
        assert_eq!(format_timecode(65.237), "01:05.24");
        assert_eq!(format_timecode(3_600.0), "60:00.00");
    }

    #[test]
    fn loop_repeats_display_uses_remaining_additional_passes() {
        let mut cue = Cue::new_audio(std::path::PathBuf::from("loop.wav"));
        cue.loop_region.enabled = true;
        cue.loop_region.count = 5;
        assert_eq!(loop_repeats_display(&cue).as_deref(), Some("4"));

        cue.state = CueState::Playing;
        cue.loop_repeats_remaining = Some(2);
        assert_eq!(loop_repeats_display(&cue).as_deref(), Some("2"));

        cue.state = CueState::Stopped;
        assert_eq!(loop_repeats_display(&cue).as_deref(), Some("4"));
        cue.loop_repeats_remaining = None;
        cue.loop_region.count = -1;
        assert_eq!(loop_repeats_display(&cue).as_deref(), Some("∞"));

        cue.loop_region.count = 1;
        assert_eq!(loop_repeats_display(&cue).as_deref(), Some("0"));

        cue.state = CueState::Playing;
        cue.loop_region.enabled = false;
        cue.loop_repeats_remaining = Some(2);
        assert_eq!(loop_repeats_display(&cue).as_deref(), Some("2"));
        cue.loop_repeats_remaining = None;
        assert_eq!(loop_repeats_display(&cue), None);
    }

    #[test]
    fn timecode_parser_accepts_clock_format_and_legacy_seconds() {
        assert_eq!(parse_timecode("01:05.25"), Some(65.25));
        assert_eq!(parse_timecode("00:04.5"), Some(4.5));
        assert_eq!(parse_timecode("12.75"), Some(12.75));
        assert_eq!(parse_timecode("12,75"), Some(12.75));
        assert_eq!(parse_timecode("00:60.00"), None);
        assert_eq!(parse_timecode("not a time"), None);
    }

    #[test]
    fn wait_countdown_hides_after_deadline_even_if_runtime_phase_is_not_cleared() {
        let started_at = Instant::now() - Duration::from_secs(5);
        let now = Instant::now();

        assert!(!wait_countdown_is_visible(
            WaitPhase::Post,
            WaitPhase::Post,
            Some(started_at),
            4.0,
            now,
        ));
    }

    #[test]
    fn wait_countdown_remains_visible_before_deadline() {
        let started_at = Instant::now() - Duration::from_secs(2);
        let now = Instant::now();

        assert!(wait_countdown_is_visible(
            WaitPhase::Post,
            WaitPhase::Post,
            Some(started_at),
            4.0,
            now,
        ));
    }

    #[test]
    fn future_wait_start_shows_static_countdown_label() {
        let started_at = Instant::now() + Duration::from_secs(2);
        let now = Instant::now();

        assert!(wait_countdown_is_visible(
            WaitPhase::Post,
            WaitPhase::Post,
            Some(started_at),
            4.0,
            now,
        ));
    }

    #[test]
    fn inactive_wait_phase_does_not_show_countdown() {
        assert!(!wait_countdown_is_visible(
            WaitPhase::Post,
            WaitPhase::None,
            Some(Instant::now()),
            4.0,
            Instant::now(),
        ));
    }

    #[test]
    fn display_order_handles_500_flat_cues_without_dropping_or_reordering_rows() {
        let cues: Vec<Cue> = (0..500)
            .map(|index| {
                let mut cue = Cue::new_typed(CueType::Stop {
                    target_id: None,
                    all_active: false,
                });
                cue.number = (index + 1).to_string();
                cue.name = format!("Stress Cue {}", index + 1);
                cue
            })
            .collect();

        let visible = visible_cue_ids(&cues, &HashSet::new());
        assert_eq!(visible.len(), 500);
        for (index, cue) in cues.iter().enumerate() {
            assert_eq!(visible[index], cue.id, "row order changed at index {index}");
        }
    }

    /// Headless UI stress benchmark. Run in release mode to measure the actual
    /// CueTable layout + egui tessellation path without opening audio drivers.
    ///
    /// Command:
    /// cargo test --release cue_table_stress_benchmark_100_to_500 -- --ignored --nocapture
    #[test]
    #[ignore = "manual release-mode UI performance benchmark"]
    fn cue_table_stress_benchmark_100_to_500() {
        use super::{CueTable, EditField};
        use crate::config::AppearanceSettings;
        use crate::ui::icons::IconManager;
        use egui::{CentralPanel, Context, Pos2, RawInput, Rect};
        use std::collections::HashMap;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let (result_tx, result_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let ctx = Context::default();
            let mut icons = IconManager::new(&ctx);
            let appearance = AppearanceSettings::default();
            let executable = std::env::current_exe().unwrap_or_default();

            for count in [100usize, 200, 300, 500] {
                let mut cues: Vec<Cue> = (0..count)
                    .map(|index| {
                        let mut cue = if index % 4 == 0 {
                            Cue::new_audio(executable.clone())
                        } else if index % 4 == 1 {
                            Cue::new_typed(CueType::Play { target_id: None })
                        } else if index % 4 == 2 {
                            Cue::new_typed(CueType::Stop {
                                target_id: None,
                                all_active: false,
                            })
                        } else {
                            Cue::new_typed(CueType::Comment {
                                text: format!("Stage direction {}", index + 1),
                            })
                        };
                        cue.number = (index + 1).to_string();
                        cue.name = format!("Stress Cue {}", index + 1);
                        cue
                    })
                    .collect();

                let output_issues = HashMap::new();
                let mut selected = None;
                let mut selected_ids = HashSet::new();
                let mut selection_anchor = None;
                let mut editing: Option<(uuid::Uuid, EditField, String)> = None;
                let mut editing_focus_pending = false;
                let mut column_widths = [44.0, 75.0, 210.0, 165.0, 68.0, 173.0, 68.0, 0.0, 125.0];
                let mut expanded_groups = HashSet::new();
                let mut samples = Vec::with_capacity(20);

                for frame in 0..25 {
                    let mut input = RawInput::default();
                    input.screen_rect =
                        Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1600.0, 900.0)));
                    input.time = Some(frame as f64 / 30.0);
                    input.predicted_dt = 1.0 / 30.0;

                    let started = Instant::now();
                    let output = ctx.run(input, |ctx| {
                        CentralPanel::default().show(ctx, |ui| {
                            let _ = CueTable::show(
                                ui,
                                &mut icons,
                                &appearance,
                                &mut cues,
                                &output_issues,
                                &mut selected,
                                &mut selected_ids,
                                &mut selection_anchor,
                                &mut editing,
                                &mut editing_focus_pending,
                                &mut column_widths,
                                &mut expanded_groups,
                                None,
                                false,
                            );
                        });
                    });
                    let _primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
                    let elapsed = started.elapsed();
                    if frame >= 5 {
                        samples.push(elapsed);
                    }
                }

                samples.sort_unstable();
                let median = samples[samples.len() / 2];
                let p95_index = ((samples.len() as f64 * 0.95).ceil() as usize)
                    .saturating_sub(1)
                    .min(samples.len() - 1);
                let p95 = samples[p95_index];
                let maximum = *samples.last().expect("benchmark has samples");
                let report = (
                    count,
                    median.as_secs_f64() * 1_000.0,
                    p95.as_secs_f64() * 1_000.0,
                    maximum.as_secs_f64() * 1_000.0,
                );
                if result_tx.send(report).is_err() {
                    return;
                }
            }
        });

        println!("CueTable headless render benchmark (layout + tessellation):");
        println!("Cues | median ms | p95 ms | max ms");
        let max_p95_budget_ms = std::env::var("TASQ_PERF_MAX_P95_MS")
            .ok()
            .and_then(|value| value.parse::<f64>().ok());
        let benchmark_started = Instant::now();
        for _ in 0..4 {
            let remaining = Duration::from_secs(60).saturating_sub(benchmark_started.elapsed());
            let (count, median, p95, maximum) = result_rx
                .recv_timeout(remaining)
                .expect("CueTable benchmark timed out after 60 seconds");
            println!("{count:>4} | {median:>9.2} | {p95:>6.2} | {maximum:>6.2}");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            if let Some(budget_ms) = max_p95_budget_ms {
                assert!(
                    p95 <= budget_ms,
                    "CueTable p95 for {count} Cue(s) was {p95:.2} ms, exceeding configured budget {budget_ms:.2} ms"
                );
            }
        }
    }

    #[test]
    fn cue_columns_scale_proportionally_with_available_width() {
        let saved = [44.0, 75.0, 210.0, 165.0, 68.0, 173.0, 68.0, 0.0, 125.0];
        let visible_base = [44.0, 75.0, 210.0, 165.0, 68.0, 173.0, 68.0, 125.0];
        let (narrow, narrow_scale) = responsive_column_widths(&saved, 700.0);
        let (wide, wide_scale) = responsive_column_widths(&saved, 1_100.0);

        assert!(narrow_scale < wide_scale);
        for index in 0..8 {
            let expected_ratio = visible_base[index] / visible_base[0];
            let actual_narrow_ratio = narrow[index] / narrow[0];
            let actual_wide_ratio = wide[index] / wide[0];
            assert!((actual_narrow_ratio - expected_ratio).abs() < 0.0001);
            assert!((actual_wide_ratio - expected_ratio).abs() < 0.0001);
        }
        assert!((narrow.iter().sum::<f32>() - 700.0).abs() < 0.1);
        assert!((wide.iter().sum::<f32>() - 1_100.0).abs() < 0.1);
    }

    #[test]
    fn cue_columns_have_no_fixed_minimum_or_maximum_resize_limits() {
        let (wide_current, narrow_next) = resize_adjacent_column_widths(210.0, 165.0, 900.0);
        assert_eq!(wide_current, 375.0);
        assert_eq!(narrow_next, 0.0);

        let (narrow_current, wide_next) = resize_adjacent_column_widths(210.0, 165.0, -900.0);
        assert_eq!(narrow_current, 0.0);
        assert_eq!(wide_next, 375.0);
    }

    #[test]
    fn visible_navigation_uses_group_child_order_not_cue_number_order() {
        let child_a = Cue::new_typed(CueType::Stop {
            target_id: None,
            all_active: false,
        });
        let child_b = Cue::new_typed(CueType::Pause {
            target_id: None,
            all_active: false,
        });
        let group = Cue::new_typed(CueType::Group {
            mode: GroupMode::Normal,
            children: vec![child_b.id, child_a.id],
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
        });
        let after = Cue::new_typed(CueType::Midi {
            channel: 1,
            message: crate::cue::MidiMessageKind::NoteOn {
                note: 60,
                velocity: 100,
            },
            raw_hex: String::new(),
        });
        let expected = vec![group.id, child_b.id, child_a.id, after.id];
        let cues = vec![
            group.clone(),
            after.clone(),
            child_a.clone(),
            child_b.clone(),
        ];
        let mut expanded = HashSet::new();
        expanded.insert(group.id);
        assert_eq!(visible_cue_ids(&cues, &expanded), expected);
    }

    #[test]
    fn comment_rows_remain_visible_but_are_skipped_by_keyboard_navigation() {
        let before = Cue::new_typed(CueType::Stop {
            target_id: None,
            all_active: false,
        });
        let comment = Cue::new_typed(CueType::Comment {
            text: "Lights to standby".to_string(),
        });
        let after = Cue::new_typed(CueType::Pause {
            target_id: None,
            all_active: false,
        });
        let cues = vec![before.clone(), comment.clone(), after.clone()];

        assert_eq!(
            visible_cue_ids(&cues, &HashSet::new()),
            vec![before.id, comment.id, after.id]
        );
        assert_eq!(
            visible_navigation_cue_ids(&cues, &HashSet::new()),
            vec![before.id, after.id]
        );
    }

    #[test]
    fn collapsed_groups_hide_children_from_keyboard_navigation() {
        let child = Cue::new_typed(CueType::Stop {
            target_id: None,
            all_active: false,
        });
        let group = Cue::new_typed(CueType::Group {
            mode: GroupMode::Normal,
            children: vec![child.id],
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
        });
        let after = Cue::new_typed(CueType::Pause {
            target_id: None,
            all_active: false,
        });
        let cues = vec![group.clone(), after.clone(), child];
        assert_eq!(
            visible_cue_ids(&cues, &HashSet::new()),
            vec![group.id, after.id]
        );
    }

    #[test]
    fn sibling_locations_separate_root_rows_from_group_children() {
        let first_root = Cue::new_typed(CueType::Stop {
            target_id: None,
            all_active: false,
        });
        let child_a = Cue::new_typed(CueType::Pause {
            target_id: None,
            all_active: false,
        });
        let child_b = Cue::new_typed(CueType::Play { target_id: None });
        let group = Cue::new_typed(CueType::Group {
            mode: GroupMode::Normal,
            children: vec![child_a.id, child_b.id],
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
        });
        let last_root = Cue::new_typed(CueType::Stop {
            target_id: None,
            all_active: false,
        });
        let cues = vec![
            first_root.clone(),
            group.clone(),
            child_a.clone(),
            child_b.clone(),
            last_root.clone(),
        ];

        let locations = build_sibling_locations(&cues);
        assert_eq!(locations.get(&first_root.id), Some(&(None, 0)));
        assert_eq!(locations.get(&group.id), Some(&(None, 1)));
        assert_eq!(locations.get(&child_a.id), Some(&(Some(group.id), 0)));
        assert_eq!(locations.get(&child_b.id), Some(&(Some(group.id), 1)));
        assert_eq!(locations.get(&last_root.id), Some(&(None, 2)));
    }

    #[test]
    fn collapsed_parent_hides_expanded_nested_group_children() {
        let nested_child = Cue::new_typed(CueType::Stop {
            target_id: None,
            all_active: false,
        });
        let nested_group = Cue::new_typed(CueType::Group {
            mode: GroupMode::Normal,
            children: vec![nested_child.id],
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
        });
        let parent = Cue::new_typed(CueType::Group {
            mode: GroupMode::Normal,
            children: vec![nested_group.id],
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
        });
        let cues = vec![parent.clone(), nested_group.clone(), nested_child.clone()];
        let mut expanded = HashSet::new();
        // The nested group may remain marked expanded while its parent is closed.
        expanded.insert(nested_group.id);
        assert_eq!(visible_cue_ids(&cues, &expanded), vec![parent.id]);
    }
}
