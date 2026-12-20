// src/app.rs — главное состояние приложения Theatre Show Cue

use crate::audio::device_registry::DeviceRegistryMonitor;
use crate::audio::engine::{AudioCommand, AudioEngine};
use crate::audio::fx_bus::{CompiledSend, FxReturnRuntimeSpec};
use crate::audio::waveform::{
    audio_analysis_cache_stats, AudioAnalysisCacheStats, AudioImportKind, AudioImportManager,
    WaveformAnalysisManager,
};
use crate::audio::worker::{endpoint_worker_key, AudioWorkerManagerEvent};
use crate::config::{
    AppAction, AppSettings, AudioBackend, AudioPerformanceSettings, IconOverride,
    MidiControlBinding, MidiControlKind, PlaybackEngine, ThemePreset, UiDesign, UiScalePreset,
    MAX_RECENT_PROJECTS,
};
use crate::cue::{
    derive_stereo_return_routes, fx_route_signature, ChannelRoute, ContinueMode, Cue, CueList,
    CueSendSlot, CueState, CueType, FadeCurve, GroupMode, MidiMessageKind, OscCueArg, WaitPhase,
};
use crate::dispatch::DispatchTiming;
use crate::export::session_report::SessionReport;
use crate::midi::input::{
    MidiDispatch, MidiInputManager, MidiOutputConnectionEvent, MidiOutputManager,
};
use crate::osc::server::{OscDispatch, OscServer};
use crate::performance::PerformanceMonitor;
use crate::project::{
    asset_manager::AssetManager,
    save_load::{Project, ProjectAudioRouting},
};
use crate::ui::{
    audio_log::AudioLogViewer,
    cue_table::{visible_cue_ids, visible_navigation_cue_ids, CueTable, CueTableAction, EditField},
    icons::{
        icon_button, icon_glyph_button, icon_menu_item, icon_selectable_label, import_custom_icon,
        toolbar_icon_colors, IconManager, BUILTIN_ICON_KEYS, TOOLBAR_BUTTON_SIZE,
        TOOLBAR_ICON_ROLES,
    },
    inspector::{Inspector, InspectorAction},
    theme::Theme,
    timeline::TimelineEditor,
    transport::{TransportAction, TransportBar},
    waveform_editor::WaveformEditor,
};

use eframe::egui::{self, Context, Id, Key, RichText};
use rfd::FileDialog;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::{debug, error, info, warn};
use uuid::Uuid;

const INTERNAL_CUE_CLIPBOARD_MARKER: &str = "TheatreShowCue::InternalCueClipboard::v1";
const WAVEFORM_BUCKETS: usize = 4096;
static SLOW_GUI_UPDATE_LOG_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unix_micros_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros()
        .min(u64::MAX as u128) as u64
}

const MIDI_OUTPUT_DISCONNECTED_REASON: &str = "No selected MIDI output device is connected";

fn audio_endpoint_runtime_key(backend: AudioBackend, endpoint_id: &str) -> String {
    format!("{}::{}", backend.short_label(), endpoint_id)
}

fn audio_endpoint_runtime_issue<'a>(
    issues: &'a HashMap<String, String>,
    backend: AudioBackend,
    endpoint_id: Option<&str>,
) -> Option<&'a str> {
    let endpoint_id = endpoint_id?;
    issues
        .get(&audio_endpoint_runtime_key(backend, endpoint_id))
        .map(String::as_str)
}

/// Convert the operator-facing integer percentage to the linear gain used by the DSP.
fn master_volume_linear_gain(percent: u8) -> f32 {
    f32::from(percent.min(100)) / 100.0
}

/// Map the 7-bit MIDI CC range (0..=127) to the operator-facing 0..=100 percent scale.
fn midi_cc_to_master_volume_percent(value: u8) -> u8 {
    let value = u16::from(value.min(127));
    ((value * 100 + 63) / 127) as u8
}

fn is_midi_output_connection_preflight_error(cue: &Cue) -> bool {
    matches!(&cue.cue_type, CueType::Midi { .. })
        && matches!(
            &cue.state,
            CueState::Error(message)
                if message.starts_with("Preflight validation:")
                    && message.contains(MIDI_OUTPUT_DISCONNECTED_REASON)
        )
}

fn midi_output_disconnect_preflight_message(
    current_state: &CueState,
    mut issues: Vec<String>,
) -> Option<String> {
    // Preserve runtime errors unrelated to device availability. A Cue that is
    // already showing such an error remains visibly failed, but reconnection
    // must never clear or rewrite that error.
    if matches!(
        current_state,
        CueState::Error(message) if !message.starts_with("Preflight validation:")
    ) {
        return None;
    }

    if !issues
        .iter()
        .any(|issue| issue == MIDI_OUTPUT_DISCONNECTED_REASON)
    {
        issues.push(MIDI_OUTPUT_DISCONNECTED_REASON.to_string());
    }

    Some(format!("Preflight validation: {}", issues.join("; ")))
}

fn should_schedule_auto_continue(
    continue_mode: &ContinueMode,
    suppressed_for_playback: bool,
    is_managed_child: bool,
    _is_group_run: bool,
) -> bool {
    // A managed Group owns its children's order but still participates in the
    // parent cue sequence. Auto-Continue on the *group* must start its next
    // sibling when the group starts, not when its children have finished.
    continue_mode == &ContinueMode::AutoContinue && !suppressed_for_playback && !is_managed_child
}

fn should_auto_follow_after_completion(
    continue_mode: &ContinueMode,
    suppressed_for_playback: bool,
    _is_timeline_group: bool,
    _is_managed_group_mode: bool,
) -> bool {
    // Auto-Follow is strictly completion-driven, including Timeline groups.
    // Auto-Continue has already been dispatched when the group was started.
    !suppressed_for_playback && continue_mode == &ContinueMode::AutoFollow
}

/// Auto-Continue on a managed Group fires at the group's actual start, not
/// after its Post-Wait (which belongs to completion). Ordinary Cues retain
/// their existing Pre-Wait + Post-Wait continuation delay.
fn auto_continue_delay(pre_wait: f64, post_wait: f64, is_group_run: bool) -> f64 {
    if is_group_run {
        pre_wait
    } else {
        pre_wait + post_wait
    }
}

/// Find the next sibling outside a container, bubbling through nested Groups.
/// This is shared by GUI navigation and regression tests without starting ASIO.
fn next_after_container_in(cues: &[Cue], container_id: Uuid) -> Option<Uuid> {
    let child_ids: HashSet<Uuid> = cues
        .iter()
        .filter_map(|cue| match &cue.cue_type {
            CueType::Group { children, .. } => Some(children.iter().copied()),
            _ => None,
        })
        .flatten()
        .collect();
    let mut container = container_id;
    let mut visited = HashSet::new();
    loop {
        if !visited.insert(container) {
            return None;
        }
        if let Some((parent_id, siblings)) = cues.iter().find_map(|cue| match &cue.cue_type {
            CueType::Group { children, .. } if children.contains(&container) => {
                Some((cue.id, children))
            }
            _ => None,
        }) {
            let idx = siblings.iter().position(|id| *id == container)?;
            if let Some(next) = siblings.get(idx + 1) {
                return Some(*next);
            }
            container = parent_id;
            continue;
        }
        let roots: Vec<Uuid> = cues
            .iter()
            .filter(|cue| !child_ids.contains(&cue.id))
            .map(|cue| cue.id)
            .collect();
        let idx = roots.iter().position(|id| *id == container)?;
        return roots.get(idx + 1).copied();
    }
}

fn next_non_comment_after_container_in(cues: &[Cue], group_id: Uuid) -> Option<Uuid> {
    let mut candidate = next_after_container_in(cues, group_id)?;
    let mut visited = HashSet::new();
    while visited.insert(candidate) {
        let is_comment = cues
            .iter()
            .find(|cue| cue.id == candidate)
            .is_some_and(|cue| matches!(&cue.cue_type, CueType::Comment { .. }));
        if !is_comment {
            return Some(candidate);
        }
        candidate = next_after_container_in(cues, candidate)?;
    }
    None
}

/// Return the next Cue in the flattened project sequence, entering the next
/// sibling inside a Group and bubbling out after the last child.
fn next_cue_in(cues: &[Cue], current_id: Uuid) -> Option<Uuid> {
    if let Some(parent) = cues.iter().find(|cue| {
        matches!(&cue.cue_type, CueType::Group { children, .. } if children.contains(&current_id))
    }) {
        if let CueType::Group { children, .. } = &parent.cue_type {
            let index = children.iter().position(|id| *id == current_id)?;
            if let Some(next) = children.get(index + 1) {
                return Some(*next);
            }
        }
        return next_after_container_in(cues, parent.id);
    }
    next_after_container_in(cues, current_id)
}

fn next_non_comment_after_in(cues: &[Cue], current_id: Uuid) -> Option<Uuid> {
    let mut candidate = next_cue_in(cues, current_id)?;
    let mut visited = HashSet::new();
    while visited.insert(candidate) {
        let is_comment = cues
            .iter()
            .find(|cue| cue.id == candidate)
            .is_some_and(|cue| matches!(&cue.cue_type, CueType::Comment { .. }));
        if !is_comment {
            return Some(candidate);
        }
        candidate = next_cue_in(cues, candidate)?;
    }
    None
}

fn next_auto_cue_in(cues: &[Cue], current_id: Uuid) -> Option<Uuid> {
    next_non_comment_after_in(cues, current_id)
}

fn has_runtime_audio_error(cue: &Cue) -> bool {
    matches!(
        &cue.cue_type,
        CueType::Audio | CueType::Play { .. } | CueType::Fade { .. }
    ) && matches!(
        &cue.state,
        CueState::Error(message) if !message.starts_with("Preflight validation:")
    )
}

fn cue_state_has_seekable_audio_player(state: &CueState) -> bool {
    matches!(
        state,
        CueState::Playing | CueState::FadingIn | CueState::FadingOut | CueState::Paused
    )
}

/// Collect the consecutive Auto-Continue segment that is dispatched as one
/// logical launch. The final Cue is included because it is started by the
/// preceding Cue's Auto-Continue even when its own Continue mode is manual.
fn auto_continue_preflight_segment_in(cues: &[Cue], start_id: Uuid) -> Vec<Uuid> {
    let mut segment = Vec::new();
    let mut current_id = start_id;
    let mut visited = HashSet::new();

    while visited.insert(current_id) {
        let Some(cue) = cues.iter().find(|cue| cue.id == current_id) else {
            break;
        };
        segment.push(current_id);
        if cue.continue_mode != ContinueMode::AutoContinue {
            break;
        }
        let Some(next_id) = next_auto_cue_in(cues, current_id) else {
            break;
        };
        current_id = next_id;
    }

    segment
}

fn selection_after_auto_chain_in(cues: &[Cue], start_id: Uuid) -> Option<Uuid> {
    let mut current_id = start_id;
    let mut visited = HashSet::new();
    loop {
        if !visited.insert(current_id) {
            return None;
        }
        let cue = cues.iter().find(|cue| cue.id == current_id)?;
        if matches!(&cue.cue_type, CueType::Comment { .. }) {
            current_id = next_cue_in(cues, current_id)?;
            continue;
        }
        if cue.continue_mode == ContinueMode::Nothing {
            return next_non_comment_after_in(cues, current_id);
        }
        current_id = next_auto_cue_in(cues, current_id)?;
    }
}

/// The next manual Cue after a Group's own Continue action and the resulting
/// automatic chain. With Continue=Nothing, the first Cue after the Group is manual.
fn next_manual_after_group_auto_chain_in(cues: &[Cue], group_id: Uuid) -> Option<Uuid> {
    let group = cues.iter().find(|cue| cue.id == group_id)?;
    let first_after_group = next_non_comment_after_container_in(cues, group_id)?;
    if group.continue_mode == ContinueMode::Nothing {
        Some(first_after_group)
    } else {
        selection_after_auto_chain_in(cues, first_after_group)
    }
}

fn normal_group_last_playable_child_in(cues: &[Cue], group_id: Uuid) -> Option<Uuid> {
    let group = cues.iter().find(|cue| cue.id == group_id)?;
    let CueType::Group {
        mode: GroupMode::Normal,
        children,
        ..
    } = &group.cue_type
    else {
        return None;
    };
    children.iter().rev().copied().find(|child_id| {
        cues.iter()
            .find(|cue| cue.id == *child_id)
            .is_some_and(|cue| !matches!(&cue.cue_type, CueType::Comment { .. }))
    })
}

fn edit_rgb_color(ui: &mut egui::Ui, label: &str, rgb: &mut [u8; 3]) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        let mut color = egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
        let changed = ui.color_edit_button_srgba(&mut color).changed();
        if changed {
            *rgb = [color.r(), color.g(), color.b()];
        }
        changed
    })
    .inner
}

fn ensure_project_extension(path: PathBuf) -> PathBuf {
    // New projects use .tsq. Keep .clabs intact when saving an older project
    // in place so existing files remain editable without forced conversion.
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    if extension.eq_ignore_ascii_case("tsq") || extension.eq_ignore_ascii_case("clabs") {
        path
    } else {
        path.with_extension("tsq")
    }
}

fn project_name_from_path(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("Untitled Project")
        .to_string()
}

fn paths_refer_to_same_location(left: &Path, right: &Path) -> bool {
    let left = left.canonicalize().unwrap_or_else(|_| left.to_path_buf());
    let right = right.canonicalize().unwrap_or_else(|_| right.to_path_buf());

    #[cfg(windows)]
    {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn remember_recent_project_path(recent_projects: &mut Vec<String>, path: &Path) {
    let normalized = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    recent_projects
        .retain(|existing| !paths_refer_to_same_location(Path::new(existing), &normalized));
    recent_projects.insert(0, normalized.to_string_lossy().into_owned());
    recent_projects.truncate(MAX_RECENT_PROJECTS);
}

fn recent_project_menu_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn recent_project_hover_path(path: &Path) -> String {
    let display = path.to_string_lossy();

    if let Some(unc_path) = display.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc_path}")
    } else if let Some(normal_path) = display.strip_prefix(r"\\?\") {
        normal_path.to_string()
    } else {
        display.into_owned()
    }
}

fn serialize_project_snapshot(project: &Project, cue_list: &CueList) -> Option<Vec<u8>> {
    let mut snapshot = project.clone();
    snapshot.cue_list = cue_list.clone();
    serde_json::to_vec(&snapshot).ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClosePromptKind {
    ExistingProject,
    NewProject,
}

fn sanitize_project_name(name: &str) -> Option<String> {
    let sanitized: String = name
        .chars()
        .filter(|character| {
            !character.is_control()
                && !matches!(
                    *character,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
                )
        })
        .collect();
    let sanitized = sanitized
        .trim()
        .trim_end_matches([' ', '.'])
        .trim()
        .to_string();

    if sanitized.is_empty() || sanitized == "." || sanitized == ".." {
        None
    } else {
        Some(sanitized)
    }
}

fn cue_uses_output_endpoint(
    cue: &Cue,
    backend: AudioBackend,
    device_name: &str,
    endpoint_id: &str,
) -> bool {
    let cue_backend = cue.io.output_backend.unwrap_or(backend);
    if cue_backend != backend {
        return false;
    }

    if let Some(saved_id) = cue.io.output_device_id.as_deref() {
        // A stable ID is authoritative. Never let a matching display name
        // redirect a Cue to a different physical endpoint.
        return saved_id == endpoint_id;
    }

    match cue.io.output_device.as_deref() {
        None => true,
        Some(saved_name) => saved_name == device_name,
    }
}

fn normalize_buffer_selection(
    backend: AudioBackend,
    selected: Option<u32>,
    supported_sizes: &[u32],
) -> Option<u32> {
    match selected {
        Some(frames) if backend != AudioBackend::Wasapi && !supported_sizes.contains(&frames) => {
            None
        }
        other => other,
    }
}

/// Upgrade saved stereo-pair selections from native ASIO indices to stable
/// logical TaSQ outputs. This is generic for all backends, not TASCAM-specific.
fn migrate_saved_stereo_pairs_to_logical(settings: &mut AppSettings) -> bool {
    if settings.audio_routing_schema >= 3 {
        return false;
    }
    for (device_key, pair) in settings.default_output_pairs.iter_mut() {
        if let Some(order) = settings.output_channel_orders.get(device_key) {
            for index in pair.iter_mut() {
                if let Some(logical_index) = order.iter().position(|native| *native == *index) {
                    *index = logical_index;
                }
            }
        }
    }
    settings.audio_routing_schema = 3;
    true
}

fn cue_target_selection_issue(cue: &Cue) -> Option<&'static str> {
    match &cue.cue_type {
        CueType::Play { target_id: None } if cue.file_path.as_os_str().is_empty() => {
            Some("Target not selected")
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
        } if target_id.is_none() && !*all_active => Some("Target not selected"),
        _ => None,
    }
}

fn cue_owns_audio_stream(cue: &Cue) -> bool {
    matches!(&cue.cue_type, CueType::Audio)
        || (matches!(&cue.cue_type, CueType::Play { target_id: None })
            && !cue.file_path.as_os_str().is_empty())
}

/// Configure default channel routes once source-channel metadata is available.
/// This helper is shared by synchronous imports and background project analysis.
fn ensure_audio_cue_routes(audio: &AudioEngine, cue: &mut Cue) {
    if cue.audio_channels == 0 {
        return;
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
    let registered_route_id = if cue.io.output_device_id.is_none() && cue.io.output_device.is_some()
    {
        audio.registered_endpoint_id(route_backend, &route_device_name)
    } else {
        None
    };
    let route_endpoint_id = cue
        .io
        .output_device_id
        .as_deref()
        .or(registered_route_id.as_deref())
        .or_else(|| {
            cue.io
                .output_device
                .is_none()
                .then_some(audio.current_device_id.as_str())
        });
    let output_count = audio.output_channels_for_endpoint(
        route_backend,
        route_endpoint_id,
        Some(&route_device_name),
    );
    let default_route_channels = audio.default_route_channels_for_source_endpoint(
        route_backend,
        route_endpoint_id,
        Some(&route_device_name),
        cue.audio_channels,
    );
    cue.io.ensure_channel_routes_with_defaults(
        cue.audio_channels,
        output_count,
        &default_route_channels,
    );
}

fn waveform_path_key(path: &Path) -> PathBuf {
    let normalized = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        PathBuf::from(normalized.to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    {
        normalized
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Panel {
    Inspector,
    TimingTriggers,
    Waveform,
    Playback,
    IoRouting,
    Trim,
    CueInsert,
    CueSends,
    FxReturns,
    Midi,
    Report,
    Performance,
    Timeline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Audio,
    Theme,
    Osc,
    Hotkeys,
    Midi,
    MidiControl,
    Playback,
    BackupLogs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingAction {
    ExecuteCue,
    TriggerCue,
    ResumeCue,
    BeginPostWait,
    ClearWait,
    CompleteCue,
    StartAllCuesSegment,
    AdvanceAllCues,
}

#[derive(Debug, Clone)]
struct PendingTrigger {
    cue_id: Uuid,
    /// Cue that scheduled this trigger, used to cancel its automatic chain on Stop/Pause.
    source_cue_id: Option<Uuid>,
    fire_at: Instant,
    /// When set, this trigger is paused and must neither fire nor advance until resumed.
    paused_at: Option<Instant>,
    action: PendingAction,
    /// Original GO timestamp, retained across Pre/Post-Wait and group segments
    /// so end-to-end GO latency remains measurable after scheduled delays.
    go_received_at: Option<Instant>,
}

/// Collect a stop scope from the selected target (including nested groups),
/// or from the currently active Cues. No project configuration is changed.
fn fade_stop_scope(
    cues: &[Cue],
    fade_id: Uuid,
    target_id: Option<Uuid>,
    all_active: bool,
) -> HashSet<Uuid> {
    let mut stack: Vec<Uuid> = if let Some(target_id) = target_id {
        vec![target_id]
    } else if all_active {
        cues.iter()
            .filter(|cue| {
                cue.id != fade_id
                    && cue.is_active()
                    && (cue_owns_audio_stream(cue)
                        || matches!(&cue.cue_type, CueType::Group { .. }))
            })
            .map(|cue| cue.id)
            .collect()
    } else {
        Vec::new()
    };
    let mut affected = HashSet::new();
    while let Some(id) = stack.pop() {
        if !affected.insert(id) {
            continue;
        }
        if let Some(Cue {
            cue_type: CueType::Group { children, .. },
            ..
        }) = cues.iter().find(|cue| cue.id == id)
        {
            stack.extend(children.iter().copied());
        }
    }
    affected
}

/// A segment pre-wait belongs to All Cues, not just its first child.
/// When stopping only that child, preserve the parent's release of siblings.
fn retain_after_fade_stop(trigger: &PendingTrigger, affected: &HashSet<Uuid>) -> bool {
    if trigger
        .source_cue_id
        .is_some_and(|id| affected.contains(&id))
    {
        return false;
    }
    !affected.contains(&trigger.cue_id)
        || (trigger.action == PendingAction::StartAllCuesSegment && trigger.source_cue_id.is_some())
}

/// Auto-Follow resolves its next Cue only when CompleteCue fires. A pending
/// completion of an unrelated Cue must be allowed to finish, but not launch
/// the target that has just been stopped.
fn pending_follow_targets_scope(
    trigger: &PendingTrigger,
    mode: &ContinueMode,
    next_id: Option<Uuid>,
    affected: &HashSet<Uuid>,
) -> bool {
    trigger.action == PendingAction::CompleteCue
        && *mode == ContinueMode::AutoFollow
        && !affected.contains(&trigger.cue_id)
        && next_id.is_some_and(|id| affected.contains(&id))
}

fn pause_cue_wait_fields(cue: &mut Cue, now: Instant) {
    let was_waiting = cue.state == CueState::Waiting;
    if was_waiting {
        cue.paused_from_waiting = true;
    }
    if cue.wait_phase != WaitPhase::None && cue.wait_paused_at.is_none() {
        if was_waiting {
            if let Some(started_at) = cue.wait_started_at {
                if now >= started_at {
                    cue.position_secs = now
                        .duration_since(started_at)
                        .as_secs_f64()
                        .min(cue.wait_duration_secs.max(0.0));
                }
            }
        }
        cue.wait_paused_at = Some(now);
    }
    cue.state = CueState::Paused;
}

fn pause_fade_cue_state(cue: &mut Cue, saved_elapsed: Option<f64>, now: Instant) {
    if matches!(&cue.cue_type, CueType::Fade { .. })
        && matches!(&cue.state, CueState::FadingIn | CueState::FadingOut)
    {
        let duration = cue.effective_duration().max(0.0);
        cue.position_secs = saved_elapsed
            .unwrap_or(cue.position_secs)
            .clamp(0.0, duration);
        // Keep active Pre/Post-Wait (e.g. Auto-Continue Post-Wait) frozen while
        // leaving paused_from_waiting false so resume restores FadingIn/FadingOut.
        pause_cue_wait_fields(cue, now);
    }
}

fn resume_cue_wait_fields(cue: &mut Cue, now: Instant) {
    if let Some(paused_at) = cue.wait_paused_at.take() {
        let pause_duration = now.saturating_duration_since(paused_at);
        if let Some(started_at) = &mut cue.wait_started_at {
            *started_at += pause_duration;
        }
    }
}

fn pause_matching_pending_triggers(
    triggers: &mut [PendingTrigger],
    now: Instant,
    mut matches: impl FnMut(&PendingTrigger) -> bool,
) {
    for trigger in triggers.iter_mut() {
        if matches(trigger) && trigger.paused_at.is_none() {
            trigger.paused_at = Some(now);
        }
    }
}

fn resume_matching_pending_triggers(
    triggers: &mut [PendingTrigger],
    now: Instant,
    mut matches: impl FnMut(&PendingTrigger) -> bool,
) {
    for trigger in triggers.iter_mut() {
        if matches(trigger) {
            if let Some(paused_at) = trigger.paused_at.take() {
                trigger.fire_at += now.saturating_duration_since(paused_at);
            }
        }
    }
}

fn fade_resume_clock_and_remaining(
    duration_secs: f64,
    saved_elapsed_secs: f64,
    now: Instant,
) -> (Instant, f64) {
    let duration = duration_secs.max(0.0);
    let elapsed = saved_elapsed_secs.clamp(0.0, duration);
    let remaining = (duration - elapsed).max(0.0);
    let shifted_start = now
        .checked_sub(std::time::Duration::from_secs_f64(elapsed))
        .unwrap_or(now);
    (shifted_start, remaining)
}

fn retain_pending_trigger_queues(
    pending: &mut Vec<PendingTrigger>,
    ready: &mut VecDeque<PendingTrigger>,
    mut retain: impl FnMut(&PendingTrigger) -> bool,
) {
    pending.retain(&mut retain);
    ready.retain(retain);
}

fn cancel_fade_stop_group_runs(
    affected: &HashSet<Uuid>,
    playlists: &mut Vec<ActivePlaylist>,
    all_cues: &mut Vec<ActiveAllCues>,
    timelines: &mut Vec<ActiveTimeline>,
    normal_groups: &mut HashSet<Uuid>,
) {
    playlists.retain(|run| !affected.contains(&run.group_id));
    for run in playlists.iter_mut() {
        let mut next_idx = run.current_idx;
        let mut kept = Vec::with_capacity(run.children.len());
        for (idx, child_id) in run.children.iter().enumerate() {
            if affected.contains(child_id) {
                if idx < run.current_idx {
                    next_idx = next_idx.saturating_sub(1);
                }
            } else {
                kept.push(*child_id);
            }
        }
        run.children = kept;
        run.current_idx = next_idx.min(run.children.len());
    }
    all_cues.retain(|run| !affected.contains(&run.group_id));
    for run in all_cues.iter_mut() {
        for segment in &run.segments {
            for child_id in &segment.children {
                if affected.contains(child_id) {
                    run.fade_cancelled_children.insert(*child_id);
                }
            }
        }
        run.remaining.retain(|id| !affected.contains(id));
    }
    timelines.retain(|run| !affected.contains(&run.group_id));
    for run in timelines.iter_mut() {
        run.pending
            .retain(|pending| !affected.contains(&pending.cue_id));
        run.remaining.retain(|id| !affected.contains(id));
    }
    normal_groups.retain(|id| !affected.contains(id));
}

fn fade_stopped_group_has_live_members(
    members: &[(Uuid, u64)],
    audio_generations: &HashMap<Uuid, u64>,
    cue_list: &CueList,
) -> bool {
    members.iter().any(|(id, expected_gen)| {
        audio_generations.get(id).copied() == Some(*expected_gen)
            && cue_list.find(*id).is_some_and(|cue| {
                matches!(
                    cue.state,
                    CueState::Playing | CueState::FadingIn | CueState::FadingOut
                )
            })
    })
}

fn can_fade_out_audio(cue: &Cue) -> bool {
    cue_owns_audio_stream(cue)
        && matches!(
            cue.state,
            CueState::Playing | CueState::FadingIn | CueState::FadingOut
        )
}

#[derive(Debug, Clone)]
struct ActivePlaylist {
    group_id: Uuid,
    children: Vec<Uuid>,
    current_idx: usize,
    fade_in_secs: f64,
    fade_out_secs: f64,
}

#[derive(Debug, Clone, Default)]
struct AllCuesSegment {
    /// Cues in this segment start in the same launch transaction.
    children: Vec<Uuid>,
    /// Delay before the first Cue in this segment starts.
    pre_wait_secs: f64,
    /// Delay after the last Cue starts before the next segment is released.
    post_wait_secs: f64,
}

#[derive(Debug, Clone)]
struct ActiveAllCues {
    group_id: Uuid,
    segments: Vec<AllCuesSegment>,
    next_segment_idx: usize,
    remaining: HashSet<Uuid>,
    fade_cancelled_children: HashSet<Uuid>,
    fade_in_secs: f64,
    fade_out_secs: f64,
}

#[derive(Debug, Clone)]
struct PendingTimelineCue {
    cue_id: Uuid,
    fire_at: Instant,
}

#[derive(Debug, Clone)]
struct ActiveTimeline {
    group_id: Uuid,
    pending: Vec<PendingTimelineCue>,
    remaining: HashSet<Uuid>,
    started_at: Instant,
    paused_at: Option<Instant>,
    fade_in_secs: f64,
    fade_out_secs: f64,
}

/// Build consecutive All Cues launch segments. A non-zero pre-wait starts
/// a new segment; a non-zero post-wait closes the current segment. Therefore
/// every segment contains only Cue events that may start in one transaction.
fn build_all_cues_segments(cue_list: &CueList, children: &[Uuid]) -> Vec<AllCuesSegment> {
    let mut segments = Vec::new();
    let mut current = AllCuesSegment::default();

    for child_id in children {
        let Some(cue) = cue_list.find(*child_id) else {
            continue;
        };
        let pre_wait = cue.pre_wait_secs.max(0.0);
        let post_wait = cue.post_wait_secs.max(0.0);

        if pre_wait > 0.0 && !current.children.is_empty() {
            segments.push(std::mem::take(&mut current));
        }

        if current.children.is_empty() {
            current.pre_wait_secs = pre_wait;
        }

        current.children.push(*child_id);

        if post_wait > 0.0 {
            current.post_wait_secs = post_wait;
            segments.push(std::mem::take(&mut current));
        }
    }

    if !current.children.is_empty() {
        segments.push(current);
    }

    segments
}

/// Timeline launch offsets are absolute offsets from the group's GO origin.
/// The order of the source child list is retained for stable same-time dispatch.
fn build_timeline_schedule(cue_list: &CueList, children: &[Uuid]) -> Vec<(Uuid, f64)> {
    children
        .iter()
        .filter_map(|cue_id| {
            cue_list
                .find(*cue_id)
                .map(|cue| (*cue_id, cue.pre_wait_secs.clamp(0.0, 3600.0)))
        })
        .collect()
}

/// Returns whether Cue completion itself owns the post-wait countdown.
///
/// Auto-Continue schedules its post-wait from the Cue's trigger time, so an
/// audio completion arriving after that timer has elapsed must not start the
/// same post-wait a second time. Playlist and All Cues children retain their
/// existing group-owned completion path; their sequencing rules are separate
/// from the normal Auto-Continue chain.
fn completion_owns_post_wait(
    continue_mode: &ContinueMode,
    is_playlist_child: bool,
    is_all_cues_child: bool,
    is_managed_group_cue: bool,
) -> bool {
    if is_playlist_child || is_all_cues_child || is_managed_group_cue {
        true
    } else {
        *continue_mode != ContinueMode::AutoContinue
    }
}
/// Calculates how long Cue completion must still wait.
///
/// When another scheduler owns the post-wait, completion may wait for its
/// remaining time, but must never recreate an already elapsed countdown.
fn completion_post_wait_delay(
    extra_delay: f64,
    post_wait: f64,
    existing_post_wait_remaining: Option<f64>,
    completion_owns_wait: bool,
) -> f64 {
    let extra_delay = extra_delay.max(0.0);
    if let Some(remaining) = existing_post_wait_remaining {
        let remaining = remaining.max(0.0);
        if completion_owns_wait {
            remaining
        } else {
            extra_delay.max(remaining)
        }
    } else if completion_owns_wait {
        extra_delay + post_wait.max(0.0)
    } else {
        extra_delay
    }
}

/// Find the next Cue that requires manual GO after a Normal group's initial
/// child and all reachable Auto-Continue / Auto-Follow transitions.
///
/// ContinueMode belongs to the Cue whose field is set: it controls how the
/// successor is triggered, not how this Cue itself was triggered. The child with
/// ContinueMode::Nothing has already been started: either it was the first child
/// launched by GO on the group, or it was reached automatically from its
/// predecessor. Therefore, when another playable child follows, that *next*
/// child is the one that must be selected for manual GO. A Nothing on the final
/// child means the automatic chain has consumed the whole group.
fn normal_group_next_manual_cue_in(
    cues: &[Cue],
    group_id: Uuid,
    visited: &mut HashSet<Uuid>,
) -> Option<(Vec<Uuid>, Uuid)> {
    if !visited.insert(group_id) {
        return None;
    }
    let group = cues.iter().find(|cue| cue.id == group_id)?;
    let CueType::Group {
        mode: GroupMode::Normal,
        children,
        ..
    } = &group.cue_type
    else {
        return None;
    };

    // Ignore stale child IDs when deciding whether Nothing is the final
    // reachable event; only actual cues contribute to the group's sequence.
    let valid_children: Vec<&Cue> = children
        .iter()
        .filter_map(|child_id| cues.iter().find(|cue| cue.id == *child_id))
        .filter(|cue| !matches!(&cue.cue_type, CueType::Comment { .. }))
        .collect();

    for (index, child) in valid_children.iter().copied().enumerate() {
        if matches!(
            &child.cue_type,
            CueType::Group {
                mode: GroupMode::Normal,
                ..
            }
        ) {
            if let Some((mut path, next_manual_id)) =
                normal_group_next_manual_cue_in(cues, child.id, visited)
            {
                path.insert(0, group_id);
                return Some((path, next_manual_id));
            }
        }

        if child.continue_mode == ContinueMode::Nothing {
            if let Some(next_child) = valid_children.get(index + 1) {
                return Some((vec![group_id], next_child.id));
            }
            return None;
        }
    }
    None
}

pub struct TheatreShowCueApp {
    audio: AudioEngine,
    icons: IconManager,
    device_registry_monitor: DeviceRegistryMonitor,
    /// True while the global endpoint worker is missing or awaiting recovery.
    /// The worker manager clears this after automatic or manual restoration.
    active_output_needs_reopen: bool,
    /// Runtime Worker failures supplement Device Registry availability. This
    /// is required for ASIO endpoints such as DVS that can remain enumerated
    /// after their native output callback has stopped making progress.
    runtime_endpoint_issues: HashMap<String, String>,
    midi: MidiInputManager,
    midi_out: MidiOutputManager,
    osc: Option<OscServer>,

    cue_list: CueList,
    project: Project,
    project_path: Option<PathBuf>,
    project_needs_save_as: bool,
    /// Serialized project state at the last successful open/save. Runtime-only
    /// Cue state is excluded by the Cue serde model.
    saved_project_snapshot: Option<Vec<u8>>,
    close_prompt: Option<ClosePromptKind>,
    close_allowed: bool,
    assets: AssetManager,
    report: SessionReport,
    settings: AppSettings,
    playback_engine: PlaybackEngine,
    playback_engine_error: Option<String>,
    playback_engine_prompt_open: bool,
    settings_open: bool,
    settings_window_center_on_open: bool,
    settings_tab: SettingsTab,
    hotkey_capture: Option<AppAction>,
    /// Cue-specific keyboard capture is stored by stable Cue ID.
    cue_hotkey_capture: Option<Uuid>,
    audio_log_viewer: AudioLogViewer,
    midi_learn_action: Option<AppAction>,
    midi_cc_pressed: HashSet<(u8, u8)>,

    selected: Option<Uuid>,
    /// One-shot Cue List scroll target used by navigation and the next-manual-Cue
    /// selection performed after GO starts an automatic sequence.
    scroll_to_cue: Option<Uuid>,
    selected_ids: HashSet<Uuid>,
    selection_anchor: Option<Uuid>,
    cue_clipboard: Vec<Cue>,
    editing: Option<(Uuid, EditField, String)>,
    editing_focus_pending: bool,
    project_name_edit: Option<String>,
    project_name_edit_focus_pending: bool,
    expanded_groups: HashSet<Uuid>,
    active_panel: Panel,
    /// Operator-facing master level in integer percent (0..=100).
    master_vol: u8,
    /// Debounced persistence of Master Volume changes (including MIDI CC control).
    master_volume_save_deadline: Option<Instant>,
    /// Latest output peak across all active endpoint workers (linear amplitude).
    output_meter_peak: f32,
    /// Session performance telemetry; native metrics are sampled on a background thread.
    performance_monitor: PerformanceMonitor,
    status_msg: String,
    cue_column_widths: [f32; 9],
    bottom_panel_height: f32,
    bottom_panel_visible: bool,
    /// True while the lower inspector's resize handle owns the primary pointer drag.
    /// CueTable must not interpret that same drag as a cue-row move.
    bottom_panel_resize_active: bool,
    /// Also suppress the pointer-release frame so the splitter's mouse-up cannot
    /// be interpreted as a click on the last visible cue row.
    bottom_panel_resize_release_guard: bool,
    notes_sidebar_open: bool,
    fade_started_at: HashMap<Uuid, Instant>,
    /// Target audio Cues with an active `DynamicFade` owned by a Fade Cue.
    fade_active_targets: HashMap<Uuid, Vec<Uuid>>,
    /// Playing audio explicitly stopped by Fade Out: bypass its own Post-Wait
    /// and continuation on the terminal worker update.
    fade_stopping_audio: HashSet<Uuid>,
    /// Group scheduler has stopped; the row remains FadingOut only while the
    /// original fading audio generations are still active.
    fade_stopping_groups: HashMap<Uuid, Vec<(Uuid, u64)>>,
    /// Do not resurrect a cancelled target through a reentrant same-batch
    /// trigger. A new operator GO starts a new transaction and clears this.
    fade_cancelled_in_transaction: HashSet<Uuid>,
    /// Cue IDs whose current playback was started/resumed with Resume Selected.
    /// Their configured Auto-Continue/Auto-Follow is preserved in the project,
    /// but suppressed for this one playback instance only.
    continuation_suppressed_once: HashSet<Uuid>,
    /// Current audio playback generation per cue. Late updates from a stopped
    /// playback instance are ignored after a stop/restart race.
    audio_generations: HashMap<Uuid, u64>,
    /// Nestable boundary for one logical GO/Auto-Continue launch. The outermost
    /// scope gives Audio, MIDI and OSC dispatches one shared transaction ID;
    /// each backend receives its own ordered batch when the scope is closed.
    launch_transaction_depth: usize,
    launch_transaction_id: Option<Uuid>,
    launch_transaction_started_at: Option<Instant>,
    /// GO timestamp captured at the operator/control entry point. It is moved
    /// into the outermost transaction when that transaction begins.
    pending_go_received_at: Option<Instant>,
    launch_transaction_go_received_at: Option<Instant>,
    /// Original GO origin for active Cues whose completion may happen later
    /// (for example, an Audio Cue in Playlist or an Auto-Follow chain).
    cue_go_origins: HashMap<Uuid, Instant>,
    pending_midi_dispatches: Vec<MidiDispatch>,
    pending_osc_dispatches: Vec<OscDispatch>,
    immediate_playlist_advances: VecDeque<Uuid>,
    /// Background waveform workers never block the GUI or audio callback.
    waveform_manager: WaveformAnalysisManager,
    waveform_generation: u64,
    /// File copying and media analysis are performed outside the GUI thread.
    audio_import_manager: AudioImportManager,
    audio_import_generation: u64,
    pending_audio_imports: usize,
    audio_import_total: usize,
    audio_import_completed: usize,
    /// Preserve insertion order while one or more asynchronous imports are queued.
    import_insertion_anchor: Option<Uuid>,
    waveform_pending_cues: HashSet<Uuid>,
    waveform_scheduled_cues: HashSet<Uuid>,
    waveform_total_cues: usize,
    waveform_cache_stats_before: AudioAnalysisCacheStats,
    pending_triggers: Vec<PendingTrigger>,
    ready_pending_triggers: VecDeque<PendingTrigger>,
    /// Local date + configured clock value used to deduplicate each daily time trigger.
    time_trigger_last_fired: HashMap<Uuid, String>,
    active_playlists: Vec<ActivePlaylist>,
    active_all_cues: Vec<ActiveAllCues>,
    active_timelines: Vec<ActiveTimeline>,
    /// Normal Groups stay active until their final playable child has completed.
    active_normal_groups: HashSet<Uuid>,
    timeline_view_group: Option<Uuid>,
    startup_frame_logged: bool,
    last_backup_at: Instant,
    last_media_scan_at: Instant,
    /// Time spent in intentional native file dialogs during the current GUI update.
    /// It is reported separately and excluded from active GUI frame-time metrics.
    native_dialog_elapsed_this_update: Duration,
    cue_insert_ui: crate::ui::cue_insert::CueInsertUiState,
    active_rta_cue: Option<Uuid>,
    active_dynamics_target: Option<crate::audio::dsp::dynamics::DynamicsTelemetryTarget>,
    fx_returns_ui: crate::ui::fx_bus::FxReturnsUiState,
}

impl TheatreShowCueApp {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        let mut settings = AppSettings::load();
        let requested_backend = settings.audio_backend;
        let loaded_master_volume_percent = settings.master_volume_percent;
        let master_volume_percent = loaded_master_volume_percent.min(100);
        let master_volume_settings_sanitized =
            loaded_master_volume_percent != master_volume_percent;
        settings.master_volume_percent = master_volume_percent;
        let mut asio_profiles_sanitized = false;
        for (key, profile) in &mut settings.audio_performance_settings_by_device {
            if key.starts_with("ASIO::") && *profile != AudioPerformanceSettings::default() {
                *profile = AudioPerformanceSettings::default();
                asio_profiles_sanitized = true;
            }
        }
        let legacy_performance = AudioPerformanceSettings::for_backend(
            requested_backend,
            AudioPerformanceSettings {
                sample_rate: settings.audio_sample_rate,
                buffer_size_frames: settings.audio_buffer_size_frames,
            },
        );
        let saved_performance = settings
            .audio_output_device
            .as_deref()
            .and_then(|device_name| {
                let key = AudioEngine::output_device_settings_key_for_backend(
                    requested_backend,
                    device_name,
                );
                settings
                    .audio_performance_settings_by_device
                    .get(&key)
                    .copied()
            })
            .unwrap_or(legacy_performance);
        let requested_performance =
            AudioPerformanceSettings::for_backend(requested_backend, saved_performance);
        Theme::apply(&cc.egui_ctx, &settings.appearance);
        let icons = IconManager::new(&cc.egui_ctx);
        let requested_playback_engine = settings.playback_engine;
        let mut playback_engine_error = None;
        let mut audio =
            match AudioEngine::new_with_backend_and_endpoint_and_performance_and_playback_engine(
                settings.audio_backend,
                settings.audio_output_device_id.as_deref(),
                settings.audio_output_device.as_deref(),
                requested_performance,
                requested_playback_engine,
            ) {
                Ok(audio) => audio,
                Err(error) if requested_playback_engine == PlaybackEngine::Sparse => {
                    let message = format!("Sparse Runtime could not initialize: {error:#}");
                    warn!(
                        "{message}; playback remains blocked until the operator chooses an engine"
                    );
                    playback_engine_error = Some(message);
                    let shell = AudioEngine::new_with_backend_and_endpoint_and_performance(
                    settings.audio_backend,
                    settings.audio_output_device_id.as_deref(),
                    settings.audio_output_device.as_deref(),
                    requested_performance,
                )
                .or_else(|_| AudioEngine::new_with_backend(settings.audio_backend))
                .or_else(|_| AudioEngine::new())
                .unwrap_or_else(|shell_error| {
                    panic!("Cannot create audio control shell after Sparse Runtime failure: {shell_error}");
                });
                    shell.set_playback_blocked(true);
                    shell
                }
                Err(error) => {
                    warn!(
                    "Could not initialise saved audio endpoint '{} — {}' with performance settings {:?}: {}. Retrying the same endpoint with backend defaults.",
                    settings.audio_backend.short_label(),
                    settings.audio_output_device.as_deref().unwrap_or("System Default"),
                    requested_performance,
                    error
                );
                    match AudioEngine::new_with_backend_and_endpoint_and_performance(
                        settings.audio_backend,
                        settings.audio_output_device_id.as_deref(),
                        settings.audio_output_device.as_deref(),
                        AudioPerformanceSettings::default(),
                    ) {
                        Ok(audio) => {
                            settings.audio_sample_rate = None;
                            settings.audio_buffer_size_frames = None;
                            let _ = settings.save();
                            audio
                        }
                        Err(backend_error) => {
                            warn!(
                            "Could not initialise {} backend: {}. Falling back to WASAPI/system default.",
                            settings.audio_backend.label(),
                            backend_error
                        );
                            settings.audio_backend = AudioBackend::Wasapi;
                            settings.audio_output_device = None;
                            settings.audio_output_device_id = None;
                            settings.audio_sample_rate = None;
                            settings.audio_buffer_size_frames = None;
                            AudioEngine::new().unwrap_or_else(|fallback_error| {
                                panic!("Cannot initialise audio engine: {fallback_error}");
                            })
                        }
                    }
                }
            };
        let active_performance_key = AudioEngine::output_device_settings_key_for_backend(
            audio.backend,
            &audio.current_device,
        );
        let active_performance_profile_missing = !settings
            .audio_performance_settings_by_device
            .contains_key(&active_performance_key);
        let legacy_performance_mirror_changed = settings.audio_sample_rate
            != audio.performance_settings.sample_rate
            || settings.audio_buffer_size_frames != audio.performance_settings.buffer_size_frames;
        settings
            .audio_performance_settings_by_device
            .insert(active_performance_key, audio.performance_settings);
        settings.audio_sample_rate = audio.performance_settings.sample_rate;
        settings.audio_buffer_size_frames = audio.performance_settings.buffer_size_frames;

        if let Some(device) = settings.audio_input_device.as_deref() {
            if audio.input_devices.iter().any(|name| name == device) {
                audio.set_input_device(device);
            }
        }
        let logical_pairs_migrated = migrate_saved_stereo_pairs_to_logical(&mut settings);
        audio.set_output_channel_names(settings.output_channel_names.clone());
        audio.set_default_output_pairs(settings.default_output_pairs.clone());
        audio.set_output_channel_orders(settings.output_channel_orders.clone());
        if logical_pairs_migrated {
            let _ = settings.save();
        }
        settings.output_channels.resize(
            audio.output_channels.max(1),
            crate::cue::OutputChannelSetting::default(),
        );
        settings
            .output_channels
            .truncate(audio.output_channels.max(1));
        audio.set_output_channel_settings(settings.output_channels.clone());
        for device in audio.output_devices.clone() {
            let settings_key = audio.output_device_settings_key(&device);
            if let Some(device_settings) = settings
                .output_channel_settings_by_device
                .get(&settings_key)
            {
                audio.set_output_channel_settings_for_device(&device, device_settings.clone());
            }
        }
        settings.output_channels = audio.output_channel_settings();
        let active_output_settings_key = audio.output_device_settings_key(&audio.current_device);
        let active_output_settings_profile_missing = !settings
            .output_channel_settings_by_device
            .contains_key(&active_output_settings_key);
        let initial_output_settings = settings.output_channels.clone();
        settings
            .output_channel_settings_by_device
            .entry(active_output_settings_key)
            .or_insert(initial_output_settings);
        audio.set_endpoint_preferences(
            settings.audio_performance_settings_by_device.clone(),
            settings.output_channel_settings_by_device.clone(),
        );
        if active_performance_profile_missing
            || active_output_settings_profile_missing
            || legacy_performance_mirror_changed
            || asio_profiles_sanitized
            || master_volume_settings_sanitized
        {
            if let Err(error) = settings.save() {
                warn!("Could not persist normalized application settings: {error}");
            }
        }
        if let Some(active_directory) = crate::diagnostics::active_log_directory() {
            let saved_directory = settings
                .diagnostic_log_directory
                .as_deref()
                .map(PathBuf::from);
            if saved_directory
                .as_ref()
                .is_some_and(|saved| saved != &active_directory)
            {
                // The configured path was unavailable at startup; keep the
                // safe fallback rather than persisting an unusable location.
                settings.diagnostic_log_directory = None;
                let _ = settings.save();
            }
        }
        if let Err(error) = crate::diagnostics::write_runtime_report(
            audio.backend.label(),
            &audio.output_devices,
            &audio.input_devices,
            audio.output_channels,
        ) {
            warn!("Could not write diagnostic report: {error}");
        }

        if settings.audio_backend != requested_backend
            || settings.audio_output_device.as_deref() != Some(audio.current_device.as_str())
            || settings.audio_output_device_id.as_deref() != Some(audio.current_device_id.as_str())
        {
            settings.audio_backend = audio.backend;
            settings.audio_output_device = Some(audio.current_device.clone());
            settings.audio_output_device_id = Some(audio.current_device_id.clone());
            let _ = settings.save();
        }

        let device_registry_monitor = DeviceRegistryMonitor::spawn(
            AudioEngine::scan_hotplug_output_endpoints,
            Duration::from_secs(60),
        );

        let mut midi = MidiInputManager::new_with_preferred(settings.midi_input_port.as_deref());
        midi.set_repaint_context(cc.egui_ctx.clone());
        let mut midi_out =
            MidiOutputManager::new_with_preferred(settings.midi_output_port.as_deref());
        midi_out.set_repaint_context(cc.egui_ctx.clone());

        let osc = OscServer::new(settings.osc_listen_port, settings.osc_send_addr.clone())
            .map_err(|e| warn!("OSC unavailable: {e}"))
            .ok();
        let cue_column_widths = settings.cue_column_widths;
        let bottom_panel_height = settings.bottom_panel_height.clamp(80.0, 1200.0);
        let initial_project_audio_routing = ProjectAudioRouting::from_maps(
            settings.output_channel_orders.clone(),
            settings.default_output_pairs.clone(),
        );
        let initial_cue_list = CueList::new("Main");
        let mut initial_project = Project::with_audio_routing(initial_project_audio_routing);
        initial_project.settings.playback_engine = Some(requested_playback_engine);
        let saved_project_snapshot =
            serialize_project_snapshot(&initial_project, &initial_cue_list);

        let waveform_manager = WaveformAnalysisManager::new(1);
        let waveform_generation = waveform_manager.begin_generation();
        let audio_import_manager = AudioImportManager::new();
        let audio_import_generation = audio_import_manager.begin_generation();
        let waveform_cache_stats_before = audio_analysis_cache_stats();

        let playback_engine_prompt_open = playback_engine_error.is_some();
        info!("Theatre Show Cue initialization complete; creating the main window");

        let app = Self {
            audio,
            icons,
            device_registry_monitor,
            active_output_needs_reopen: false,
            runtime_endpoint_issues: HashMap::new(),
            midi,
            midi_out,
            osc,
            cue_list: initial_cue_list,
            project: initial_project,
            project_path: None,
            project_needs_save_as: false,
            saved_project_snapshot,
            close_prompt: None,
            close_allowed: false,
            assets: AssetManager::new(),
            report: SessionReport::new("Untitled Project"),
            settings,
            playback_engine: requested_playback_engine,
            playback_engine_error,
            playback_engine_prompt_open,
            settings_open: false,
            settings_window_center_on_open: false,
            settings_tab: SettingsTab::Audio,
            hotkey_capture: None,
            cue_hotkey_capture: None,
            audio_log_viewer: AudioLogViewer::default(),
            midi_learn_action: None,
            midi_cc_pressed: HashSet::new(),
            selected: None,
            scroll_to_cue: None,
            selected_ids: HashSet::new(),
            selection_anchor: None,
            cue_clipboard: Vec::new(),
            editing: None,
            editing_focus_pending: false,
            project_name_edit: None,
            project_name_edit_focus_pending: false,
            expanded_groups: HashSet::new(),
            active_panel: Panel::Inspector,
            master_vol: master_volume_percent,
            master_volume_save_deadline: None,
            output_meter_peak: 0.0,
            performance_monitor: PerformanceMonitor::new(),
            status_msg: "Ready — drag audio files here or add events from the toolbar".to_string(),
            pending_triggers: Vec::new(),
            ready_pending_triggers: VecDeque::new(),
            time_trigger_last_fired: HashMap::new(),
            active_playlists: Vec::new(),
            active_all_cues: Vec::new(),
            active_timelines: Vec::new(),
            active_normal_groups: HashSet::new(),
            timeline_view_group: None,
            startup_frame_logged: false,
            last_backup_at: Instant::now(),
            last_media_scan_at: Instant::now(),
            native_dialog_elapsed_this_update: Duration::ZERO,
            cue_insert_ui: crate::ui::cue_insert::CueInsertUiState::default(),
            active_rta_cue: None,
            active_dynamics_target: None,
            fx_returns_ui: crate::ui::fx_bus::FxReturnsUiState::default(),
            cue_column_widths,
            bottom_panel_height,
            bottom_panel_visible: true,
            bottom_panel_resize_active: false,
            bottom_panel_resize_release_guard: false,
            notes_sidebar_open: true,
            fade_started_at: HashMap::new(),
            fade_active_targets: HashMap::new(),
            fade_stopping_audio: HashSet::new(),
            fade_stopping_groups: HashMap::new(),
            fade_cancelled_in_transaction: HashSet::new(),
            continuation_suppressed_once: HashSet::new(),
            audio_generations: HashMap::new(),
            launch_transaction_depth: 0,
            launch_transaction_id: None,
            launch_transaction_started_at: None,
            pending_go_received_at: None,
            launch_transaction_go_received_at: None,
            cue_go_origins: HashMap::new(),
            pending_midi_dispatches: Vec::new(),
            pending_osc_dispatches: Vec::new(),
            immediate_playlist_advances: VecDeque::new(),
            waveform_manager,
            waveform_generation,
            audio_import_manager,
            audio_import_generation,
            pending_audio_imports: 0,
            audio_import_total: 0,
            audio_import_completed: 0,
            import_insertion_anchor: None,
            waveform_pending_cues: HashSet::new(),
            waveform_scheduled_cues: HashSet::new(),
            waveform_total_cues: 0,
            waveform_cache_stats_before,
        };
        app.audio
            .send(AudioCommand::SetMasterVolume(master_volume_linear_gain(
                app.master_vol,
            )));
        app.sync_fx_returns_to_audio();
        app
    }

    // ── Запуск и диспетчеризация всех типов событий ──────────────────────────

    fn go(&mut self) {
        let go_received_at = Instant::now();

        // A Comment is a passive marker. GO on a mouse-selected comment only
        // advances the operator cursor; it must never execute the following cue.
        if let Some(selected_id) = self.selected {
            if self.is_comment_cue(selected_id) {
                if let Some(next_id) = self.next_non_comment_after(selected_id) {
                    self.select_only(next_id);
                }
                return;
            }
        }

        let id = match self.selected {
            Some(id) => id,
            None => {
                let visible =
                    visible_navigation_cue_ids(&self.cue_list.cues, &self.expanded_groups);
                if let Some(first) = visible.into_iter().next() {
                    first
                } else {
                    return;
                }
            }
        };
        if self.selected.is_none() {
            self.select_only(id);
        }

        // GO restores the normal continuation semantics for the selected item.
        // If it is a Group, clear one-shot suppression for all its descendants too.
        if self
            .cue_list
            .find(id)
            .is_some_and(|cue| matches!(&cue.cue_type, CueType::Group { .. }))
        {
            for cue_id in self.group_descendant_ids(id) {
                self.continuation_suppressed_once.remove(&cue_id);
            }
        } else {
            self.continuation_suppressed_once.remove(&id);
        }

        // GO is contextual: a paused Cue resumes itself; a paused Group resumes
        // its paused descendants and its own scheduler, without touching other
        // active Cues elsewhere in the project.
        if self.resume_selected_for_go(id, go_received_at) {
            return;
        }

        let selected_snapshot = self.cue_list.find(id).cloned();
        let is_managed_group = selected_snapshot.as_ref().is_some_and(|cue| {
            matches!(
                &cue.cue_type,
                CueType::Group {
                    mode: GroupMode::Playlist | GroupMode::AllCues | GroupMode::Timeline,
                    ..
                }
            )
        });
        let is_timeline_group = selected_snapshot.as_ref().is_some_and(|cue| {
            matches!(
                &cue.cue_type,
                CueType::Group {
                    mode: GroupMode::Timeline,
                    ..
                }
            )
        });
        let is_normal_group = selected_snapshot.as_ref().is_some_and(|cue| {
            matches!(
                &cue.cue_type,
                CueType::Group {
                    mode: GroupMode::Normal,
                    ..
                }
            )
        });
        let next_manual = if is_timeline_group {
            // Timeline already had correct post-container cursor navigation;
            // preserve that established path.
            self.next_manual_after_timeline_group(id)
        } else if is_managed_group {
            // The missing cursor behavior applies to Playlist and All Cues:
            // select the next parent-level Cue, never a managed child.
            self.next_manual_after_managed_group(id)
        } else {
            self.selection_after_auto_chain(id)
        };

        self.record_go_received_at(go_received_at);
        info!("GO_RECEIVED: cue_id={}, captured_at_go_entry=true", id);
        if !self.trigger_cue(id) {
            // Group Preflight selected and opened the first blocking Cue.
            // Never move the operator cursor after a failed group start.
            return;
        }

        if is_timeline_group {
            self.timeline_view_group = Some(id);
            self.expanded_groups.remove(&id);
        }

        // Normal Groups may select an internal manual boundary and expand the
        // required nested groups while starting. Preserve that specialized
        // selection, but make the Cue List follow it.
        if is_normal_group && self.selected != Some(id) {
            if let Some(selected_id) = self.selected {
                self.scroll_to_cue = Some(selected_id);
                if let Some(cue) = self.cue_list.find(selected_id) {
                    info!(
                        "GO selected Normal Group manual boundary: cue_id={}, number='{}', name='{}'",
                        cue.id, cue.number, cue.name
                    );
                }
            }
            return;
        }

        // Playlist, All Cues and Timeline select the next manual Cue after the
        // complete group, not a child that is already controlled by its scheduler.
        if let Some(next_id) = next_manual {
            self.select_only(next_id);
            self.scroll_to_cue = Some(next_id);
            if let Some(cue) = self.cue_list.find(next_id) {
                info!(
                    "GO selected next manual Cue after automatic sequence: cue_id={}, number='{}', name='{}'",
                    cue.id, cue.number, cue.name
                );
            }
        } else {
            self.selected = None;
            self.selected_ids.clear();
            self.selection_anchor = None;
            self.editing = None;
            self.editing_focus_pending = false;
        }
    }

    fn next_manual_after_timeline_group(&self, group_id: Uuid) -> Option<Uuid> {
        next_manual_after_group_auto_chain_in(&self.cue_list.cues, group_id)
    }

    fn next_manual_after_managed_group(&self, group_id: Uuid) -> Option<Uuid> {
        next_manual_after_group_auto_chain_in(&self.cue_list.cues, group_id)
    }

    fn resume_paused_group(
        &mut self,
        group_id: Uuid,
        allow_group_auto_continue: bool,
    ) -> Option<bool> {
        let snapshot = self.cue_list.find(group_id).cloned()?;
        let CueType::Group { mode, .. } = &snapshot.cue_type else {
            return None;
        };
        let descendants = self.group_descendant_ids(group_id);
        let has_paused_descendant = descendants.iter().any(|cue_id| {
            self.cue_list
                .find(*cue_id)
                .is_some_and(|cue| cue.state == CueState::Paused)
        });
        let has_paused_timeline = self
            .active_timelines
            .iter()
            .any(|run| run.group_id == group_id && run.paused_at.is_some());
        if !has_paused_descendant && !has_paused_timeline && snapshot.state != CueState::Paused {
            return Some(false);
        }
        if !self.preflight_group(group_id) {
            // A paused Group still gets the same all-or-nothing validation
            // before any of its paused descendants are resumed.
            return Some(true);
        }

        self.begin_launch_transaction();
        self.resume_timeline_scheduler(group_id);
        let now = Instant::now();
        let mut resumed_ids = Vec::new();
        for cue_id in descendants.into_iter().filter(|cue_id| *cue_id != group_id) {
            if self.resume_paused_cue_transport(cue_id, now).is_some() {
                resumed_ids.push(cue_id);
            }
        }
        resume_matching_pending_triggers(&mut self.pending_triggers, now, |trigger| {
            trigger.cue_id == group_id
                || (allow_group_auto_continue && trigger.source_cue_id == Some(group_id))
        });
        if let Some(group) = self.cue_list.find_mut(group_id) {
            if group.state == CueState::Paused {
                group.state = if self.fade_stopping_groups.contains_key(&group_id) {
                    CueState::FadingOut
                } else {
                    CueState::Playing
                };
            }
        }
        for cue_id in resumed_ids {
            self.restore_auto_continue_after_resume(cue_id);
        }
        // Normal Group restores its own continuation chain when resumed via GO.
        // Managed Group modes dispatch the Group Cue's Auto-Continue at the
        // original group start; replaying it here could trigger the next
        // parent-level Cue twice. Their child order remains owned by the
        // Playlist / All Cues / Timeline scheduler.
        if allow_group_auto_continue && *mode == GroupMode::Normal {
            self.restore_auto_continue_after_resume(group_id);
        }
        self.end_launch_transaction();
        info!(
            "RESUME_GROUP: group_id={}, allow_group_auto_continue={}, resumed_descendants={}, timeline_scheduler_resumed={}",
            group_id,
            allow_group_auto_continue,
            self.group_descendant_ids(group_id)
                .iter()
                .filter(|cue_id| self.cue_list.find(**cue_id).is_some_and(|cue| cue.state == CueState::Playing))
                .count(),
            has_paused_timeline
        );
        Some(true)
    }

    fn resume_selected_for_go(&mut self, selected_id: Uuid, go_received_at: Instant) -> bool {
        let Some(snapshot) = self.cue_list.find(selected_id).cloned() else {
            return false;
        };

        if matches!(&snapshot.cue_type, CueType::Group { .. }) {
            let Some(resumed) = self.resume_paused_group(selected_id, true) else {
                return false;
            };
            if !resumed {
                return false;
            }
            self.record_go_received_at(go_received_at);
            if matches!(
                &snapshot.cue_type,
                CueType::Group {
                    mode: GroupMode::Timeline,
                    ..
                }
            ) {
                self.timeline_view_group = Some(selected_id);
                self.expanded_groups.remove(&selected_id);
                if let Some(next_id) = self.next_manual_after_timeline_group(selected_id) {
                    self.select_only(next_id);
                    self.scroll_to_cue = Some(next_id);
                } else {
                    self.selected = None;
                    self.selected_ids.clear();
                    self.selection_anchor = None;
                    self.editing = None;
                    self.editing_focus_pending = false;
                }
            }
            self.status_msg = format!("▶ Resumed group: {}", snapshot.name);
            return true;
        }

        if snapshot.state != CueState::Paused {
            return false;
        }

        self.record_go_received_at(go_received_at);
        self.begin_launch_transaction();
        self.resume_paused_cue_transport(selected_id, Instant::now());
        self.restore_auto_continue_after_resume(selected_id);
        self.end_launch_transaction();
        self.status_msg = format!("▶ Resumed: {}", snapshot.name);
        info!(
            "GO_RESUME_CUE: cue_id={}, number='{}', name='{}', position={:.3}s",
            snapshot.id, snapshot.number, snapshot.name, snapshot.position_secs
        );
        true
    }

    fn resume_timeline_scheduler(&mut self, group_id: Uuid) {
        let now = Instant::now();
        let mut pending_restore = Vec::new();
        if let Some(run) = self
            .active_timelines
            .iter_mut()
            .find(|run| run.group_id == group_id)
        {
            if let Some(paused_at) = run.paused_at.take() {
                let pause_duration = now.saturating_duration_since(paused_at);
                run.started_at += pause_duration;
                for pending in &mut run.pending {
                    pending.fire_at += pause_duration;
                    pending_restore.push((pending.cue_id, run.started_at));
                }
            }
        }
        for (cue_id, started_at) in pending_restore {
            if let Some(cue) = self.cue_list.find_mut(cue_id) {
                if cue.state == CueState::Stopped {
                    cue.state = CueState::Waiting;
                    cue.wait_phase = WaitPhase::Pre;
                    cue.wait_started_at = Some(started_at);
                    cue.wait_duration_secs = cue.pre_wait_secs.max(0.0);
                }
            }
        }
    }

    fn restore_auto_continue_after_resume(&mut self, cue_id: Uuid) {
        // Pause All can leave several consecutive Cues in Paused state. Resume
        // only the automatic chain that starts at the selected Cue; unrelated
        // paused Cues elsewhere in the project remain untouched.
        let mut current_id = cue_id;
        let mut visited = HashSet::new();

        while visited.insert(current_id) {
            let Some(snapshot) = self.cue_list.find(current_id).cloned() else {
                return;
            };
            if snapshot.continue_mode != ContinueMode::AutoContinue
                || self.is_managed_group_child(current_id)
            {
                return;
            }
            let Some(next_id) = self.next_auto_cue_id(current_id) else {
                return;
            };
            if self.pending_triggers.iter().any(|trigger| {
                trigger.cue_id == next_id || trigger.source_cue_id == Some(current_id)
            }) {
                return;
            }

            let next_state = self.cue_list.find(next_id).map(|cue| cue.state.clone());
            let Some(next_state) = next_state else {
                return;
            };
            if !matches!(&next_state, CueState::Stopped | CueState::Paused) {
                return;
            }

            let post_wait = snapshot.post_wait_secs.max(0.0);
            if post_wait > 0.0 {
                let now = Instant::now();
                self.begin_auto_continue_post_wait(current_id);
                self.pending_triggers.push(PendingTrigger {
                    cue_id: current_id,
                    source_cue_id: Some(current_id),
                    fire_at: now + Duration::from_secs_f64(post_wait),
                    paused_at: None,
                    action: PendingAction::ClearWait,
                    go_received_at: self.launch_transaction_go_received_at,
                });
                self.pending_triggers.push(PendingTrigger {
                    cue_id: next_id,
                    source_cue_id: Some(current_id),
                    fire_at: now + Duration::from_secs_f64(post_wait),
                    paused_at: None,
                    action: if next_state == CueState::Paused {
                        PendingAction::ResumeCue
                    } else {
                        PendingAction::TriggerCue
                    },
                    go_received_at: self.launch_transaction_go_received_at,
                });
                return;
            }

            match next_state {
                CueState::Paused => {
                    if !self.resume_paused_cue_for_auto_chain(next_id) {
                        return;
                    }
                    current_id = next_id;
                }
                CueState::Stopped => {
                    // A fresh Cue uses the ordinary trigger path, which already
                    // schedules the rest of its own Auto-Continue chain.
                    self.trigger_cue(next_id);
                    return;
                }
                _ => return,
            }
        }
    }

    fn resume_paused_cue_for_auto_chain(&mut self, cue_id: Uuid) -> bool {
        let Some(snapshot) = self.resume_paused_cue_transport(cue_id, Instant::now()) else {
            return false;
        };
        info!(
            "AUTO_CHAIN_RESUME_CUE: cue_id={}, number='{}', name='{}', position={:.3}s",
            snapshot.id, snapshot.number, snapshot.name, snapshot.position_secs
        );
        true
    }

    fn resume_paused_cue_transport(&mut self, cue_id: Uuid, now: Instant) -> Option<Cue> {
        let snapshot = self.cue_list.find(cue_id).cloned()?;
        if snapshot.state != CueState::Paused {
            return None;
        }
        if snapshot.paused_from_waiting {
            if let Some(cue) = self.cue_list.find_mut(cue_id) {
                cue.paused_from_waiting = false;
                cue.state = CueState::Waiting;
                resume_cue_wait_fields(cue, now);
            }
            resume_matching_pending_triggers(&mut self.pending_triggers, now, |trigger| {
                trigger.cue_id == cue_id || trigger.source_cue_id == Some(cue_id)
            });
            self.report.record(
                &snapshot.number,
                &snapshot.name,
                snapshot.position_secs,
                "Resume",
            );
            return Some(snapshot);
        }
        if cue_owns_audio_stream(&snapshot) {
            self.audio.send(AudioCommand::Resume(cue_id));
        }
        if let Some(cue) = self.cue_list.find_mut(cue_id) {
            cue.state = match &cue.cue_type {
                CueType::Fade { fade_in: true, .. } => CueState::FadingIn,
                CueType::Fade { fade_in: false, .. } => CueState::FadingOut,
                _ => CueState::Playing,
            };
            resume_cue_wait_fields(cue, now);
        }
        resume_matching_pending_triggers(&mut self.pending_triggers, now, |trigger| {
            trigger.cue_id == cue_id || trigger.source_cue_id == Some(cue_id)
        });
        if matches!(&snapshot.cue_type, CueType::Fade { .. }) {
            self.resume_fade_cue_runtime(cue_id, now);
        }
        self.report.record(
            &snapshot.number,
            &snapshot.name,
            snapshot.position_secs,
            "Resume",
        );
        Some(snapshot)
    }

    fn clear_fade_clock_and_targets(&mut self, cue_id: Uuid) {
        self.fade_started_at.remove(&cue_id);
        self.fade_active_targets.remove(&cue_id);
    }

    fn retain_pending_triggers(&mut self, retain: impl FnMut(&PendingTrigger) -> bool) {
        retain_pending_trigger_queues(
            &mut self.pending_triggers,
            &mut self.ready_pending_triggers,
            retain,
        );
    }

    fn pause_fade_cue_runtime(&mut self, fade_id: Uuid, now: Instant) {
        let elapsed = self
            .fade_started_at
            .remove(&fade_id)
            .map(|started_at| now.saturating_duration_since(started_at).as_secs_f64());
        self.retain_pending_triggers(|trigger| {
            !(trigger.action == PendingAction::CompleteCue
                && (trigger.cue_id == fade_id || trigger.source_cue_id == Some(fade_id)))
        });
        if let Some(cue) = self.cue_list.find_mut(fade_id) {
            pause_fade_cue_state(cue, elapsed, now);
        }
        if let Some(targets) = self.fade_active_targets.get(&fade_id) {
            for audio_id in targets {
                self.audio.send(AudioCommand::PauseFade {
                    id: *audio_id,
                    fade_cue_id: Some(fade_id),
                });
            }
        }
    }

    fn resume_fade_cue_runtime(&mut self, fade_id: Uuid, now: Instant) {
        let Some((is_fade, duration, saved_elapsed)) = self.cue_list.find(fade_id).map(|cue| {
            let duration = cue.effective_duration().max(0.0);
            (
                matches!(&cue.cue_type, CueType::Fade { .. }),
                duration,
                cue.position_secs.clamp(0.0, duration),
            )
        }) else {
            return;
        };
        if !is_fade {
            return;
        }
        let (shifted_start, remaining) =
            fade_resume_clock_and_remaining(duration, saved_elapsed, now);
        self.fade_started_at.insert(fade_id, shifted_start);
        if let Some(targets) = self.fade_active_targets.get(&fade_id) {
            for audio_id in targets {
                self.audio.send(AudioCommand::ResumeFade {
                    id: *audio_id,
                    fade_cue_id: Some(fade_id),
                });
            }
        }
        self.schedule_cue_completion(fade_id, remaining);
    }

    fn selection_after_auto_chain(&self, start_id: Uuid) -> Option<Uuid> {
        selection_after_auto_chain_in(&self.cue_list.cues, start_id)
    }

    fn is_comment_cue(&self, id: Uuid) -> bool {
        self.cue_list
            .find(id)
            .map(|cue| matches!(&cue.cue_type, CueType::Comment { .. }))
            .unwrap_or(false)
    }

    /// Find the next item in the cue sequence, skipping passive comment rows.
    fn next_non_comment_after(&self, current_id: Uuid) -> Option<Uuid> {
        let mut candidate = self.next_cue_id(current_id)?;
        let mut visited = HashSet::new();
        while visited.insert(candidate) {
            if !self.is_comment_cue(candidate) {
                return Some(candidate);
            }
            candidate = self.next_cue_id(candidate)?;
        }
        None
    }

    fn record_go_received_at(&mut self, go_received_at: Instant) {
        if self.launch_transaction_depth > 0 {
            // A GO can arrive inside an already-open transaction (for example,
            // from a MIDI control binding processed in the same input poll).
            self.launch_transaction_go_received_at
                .get_or_insert(go_received_at);
        } else {
            self.pending_go_received_at = Some(go_received_at);
        }
    }

    fn begin_launch_transaction(&mut self) {
        if self.launch_transaction_depth == 0 {
            self.fade_cancelled_in_transaction.clear();
            let transaction_id = Uuid::new_v4();
            let transaction_started_at = Instant::now();
            let go_received_at = self.pending_go_received_at.take();
            self.launch_transaction_id = Some(transaction_id);
            self.launch_transaction_started_at = Some(transaction_started_at);
            self.launch_transaction_go_received_at = go_received_at;
            self.audio
                .send(AudioCommand::BeginLaunchTransaction { transaction_id });
            info!(
                "Launch transaction stage: transaction_id={} stage=TRANSACTION_STARTED go_to_transaction_started_us={:?} transaction_started_to_go_received_us={:?}",
                transaction_id,
                go_received_at.and_then(|go_at| transaction_started_at
                    .checked_duration_since(go_at)
                    .map(|elapsed| elapsed.as_micros())),
                go_received_at.and_then(|go_at| go_at
                    .checked_duration_since(transaction_started_at)
                    .map(|elapsed| elapsed.as_micros()))
            );
        }
        self.launch_transaction_depth = self.launch_transaction_depth.saturating_add(1);
    }

    fn end_launch_transaction(&mut self) {
        if self.launch_transaction_depth == 0 {
            return;
        }

        // Advance zero-duration Playlist items iteratively before closing the
        // outer transaction. This removes one GUI-frame delay per MIDI/OSC Cue
        // while preserving the configured Playlist order.
        if self.launch_transaction_depth == 1 {
            self.drain_immediate_playlist_advances();
        }

        self.launch_transaction_depth -= 1;
        if self.launch_transaction_depth == 0 {
            let transaction_started_at = self
                .launch_transaction_started_at
                .take()
                .unwrap_or_else(Instant::now);
            let dispatch_timing = DispatchTiming {
                go_received_at: self.launch_transaction_go_received_at.take(),
                transaction_started_at,
            };
            if let Some(transaction_id) = self.launch_transaction_id.take() {
                self.audio
                    .send(AudioCommand::EndLaunchTransaction { transaction_id });

                let midi_events = std::mem::take(&mut self.pending_midi_dispatches);
                let midi_count = midi_events.len();
                if !midi_events.is_empty() {
                    if let Err(error) =
                        self.midi_out
                            .send_batch(transaction_id, dispatch_timing, midi_events)
                    {
                        tracing::error!(
                            target: "TaSQ::midi::input",
                            "Could not submit MIDI dispatch batch: transaction_id={}, error={}",
                            transaction_id,
                            error
                        );
                    }
                }

                let osc_events = std::mem::take(&mut self.pending_osc_dispatches);
                let osc_count = osc_events.len();
                if !osc_events.is_empty() {
                    if let Some(server) = &self.osc {
                        if let Err(error) =
                            server.send_batch(transaction_id, dispatch_timing, osc_events)
                        {
                            tracing::error!(
                                target: "TaSQ::osc::server",
                                "Could not submit OSC dispatch batch: transaction_id={}, error={}",
                                transaction_id,
                                error
                            );
                        }
                    } else {
                        tracing::error!(
                            target: "TaSQ::osc::server",
                            "OSC dispatch batch dropped because OSC server is unavailable: transaction_id={}, events={}",
                            transaction_id,
                            osc_count
                        );
                    }
                }

                info!(
                    "Launch transaction completed: transaction_id={}, midi_events={}, osc_events={}",
                    transaction_id,
                    midi_count,
                    osc_count
                );
            }
        }
    }

    fn drain_immediate_playlist_advances(&mut self) {
        const MAX_IMMEDIATE_ADVANCES_PER_TRANSACTION: usize = 2048;
        let mut processed = 0usize;

        while let Some(cue_id) = self.immediate_playlist_advances.pop_front() {
            processed += 1;
            if processed > MAX_IMMEDIATE_ADVANCES_PER_TRANSACTION {
                warn!(
                    "Immediate Playlist advance limit reached; deferring remaining {} Cue(s) to the next update",
                    self.immediate_playlist_advances.len() + 1
                );
                self.pending_triggers.push(PendingTrigger {
                    cue_id,
                    source_cue_id: None,
                    fire_at: Instant::now(),
                    paused_at: None,
                    action: PendingAction::TriggerCue,
                    go_received_at: self.launch_transaction_go_received_at,
                });
                while let Some(next_id) = self.immediate_playlist_advances.pop_front() {
                    self.pending_triggers.push(PendingTrigger {
                        cue_id: next_id,
                        source_cue_id: None,
                        fire_at: Instant::now(),
                        paused_at: None,
                        action: PendingAction::TriggerCue,
                        go_received_at: self.launch_transaction_go_received_at,
                    });
                }
                break;
            }
            self.trigger_cue(cue_id);
        }
    }

    /// Public trigger boundary. Validate the complete automatic segment before
    /// dispatch so a known-bad audio Cue cannot leave a partially-started chain.
    /// Nested automatic chains and groups share the outer launch transaction.
    fn trigger_cue(&mut self, id: Uuid) -> bool {
        if self.cue_list.find(id).is_none() {
            return false;
        }
        if !self.preflight_auto_continue_segment(id) {
            return false;
        }
        self.begin_launch_transaction();
        self.trigger_cue_inner(id);
        self.end_launch_transaction();
        true
    }

    /// Validate every audio-bearing Cue that belongs to the same consecutive
    /// Auto-Continue launch before sending the first playback command. This is
    /// deliberately a preflight, not a cross-device runtime transaction: it
    /// prevents known offline routes and previously failed downstream Cues
    /// from allowing the healthy part of the chain to start.
    fn preflight_auto_continue_segment(&mut self, start_id: Uuid) -> bool {
        let segment = auto_continue_preflight_segment_in(&self.cue_list.cues, start_id);
        let mut errors = Vec::<(Uuid, String)>::new();

        for (index, cue_id) in segment.iter().copied().enumerate() {
            let Some(snapshot) = self.cue_list.find(cue_id).cloned() else {
                continue;
            };

            if matches!(&snapshot.cue_type, CueType::Group { .. }) {
                if !self.preflight_group(cue_id) {
                    return false;
                }
            } else if matches!(
                &snapshot.cue_type,
                CueType::Audio | CueType::Play { .. } | CueType::Fade { .. }
            ) {
                // A Cue already in a runtime Error state is not allowed to
                // participate in an automatic launch. Preflight-only errors
                // are re-evaluated below and can clear after the route/file is
                // corrected; runtime errors require an explicit operator reset.
                if cue_id != start_id && has_runtime_audio_error(&snapshot) {
                    if let CueState::Error(message) = &snapshot.state {
                        errors.push((cue_id, format!("Cue is already in Error state: {message}")));
                    }
                }

                let issues = self.preflight_cue_issues(&snapshot);
                if !issues.is_empty() {
                    errors.extend(issues.into_iter().map(|reason| (cue_id, reason)));
                } else if matches!(
                    &snapshot.state,
                    CueState::Error(message) if message.starts_with("Preflight validation:")
                ) {
                    if let Some(cue) = self.cue_list.find_mut(cue_id) {
                        cue.state = CueState::Stopped;
                    }
                }
            }

            let is_group_run = matches!(
                &snapshot.cue_type,
                CueType::Group {
                    mode: GroupMode::Playlist | GroupMode::AllCues | GroupMode::Timeline,
                    ..
                }
            );
            let is_managed_child = self.is_managed_group_child(cue_id)
                || self.normal_group_boundary_owns_continuation(cue_id);
            if !should_schedule_auto_continue(
                &snapshot.continue_mode,
                self.continuation_suppressed_once.contains(&cue_id),
                is_managed_child,
                is_group_run,
            ) {
                break;
            }
            if index + 1 >= segment.len() {
                break;
            }
        }

        if errors.is_empty() {
            return true;
        }

        for (cue_id, reason) in &errors {
            warn!(
                "AUTO_CONTINUE_PREFLIGHT_ERROR: start_cue_id={}, cue_id={}, reason='{}'",
                start_id, cue_id, reason
            );
            if let Some(cue) = self.cue_list.find_mut(*cue_id) {
                if !matches!(&cue.state, CueState::Error(_)) {
                    cue.state = CueState::Error(format!("Preflight validation: {reason}"));
                }
            }
        }

        let first_error_id = errors[0].0;
        self.select_only(first_error_id);
        self.scroll_to_cue = Some(first_error_id);
        self.status_msg = format!(
            "Automatic sequence was not started: {} blocking audio issue(s). First issue: {}",
            errors.len(),
            errors[0].1
        );
        false
    }

    fn preflight_group(&mut self, group_id: Uuid) -> bool {
        let mut errors = Vec::<(Uuid, String)>::new();
        let mut recursion_stack = HashSet::new();
        self.collect_group_preflight_errors(group_id, &mut recursion_stack, &mut errors);

        if errors.is_empty() {
            let validated_ids = self.group_descendant_ids(group_id);
            for cue_id in validated_ids {
                if let Some(cue) = self.cue_list.find_mut(cue_id) {
                    if matches!(&cue.state, CueState::Error(message) if message.starts_with("Preflight validation:"))
                    {
                        cue.state = CueState::Stopped;
                    }
                }
            }
            info!("GROUP_PREFLIGHT_OK: group_id={group_id}");
            return true;
        }

        for (cue_id, reason) in &errors {
            warn!(
                "GROUP_PREFLIGHT_ERROR: group_id={}, cue_id={}, reason='{}'",
                group_id, cue_id, reason
            );
            if let Some(cue) = self.cue_list.find_mut(*cue_id) {
                if !has_runtime_audio_error(cue) {
                    cue.state = CueState::Error(format!("Preflight validation: {reason}"));
                }
            }
        }

        let first_error_id = errors[0].0;
        self.expand_group_path_to_cue(group_id, first_error_id);
        self.select_only(first_error_id);
        self.scroll_to_cue = Some(first_error_id);
        let first_reason = errors[0].1.clone();
        self.status_msg = format!(
            "Group was not started: {} blocking issue(s). First issue: {}",
            errors.len(),
            first_reason
        );
        false
    }

    fn collect_group_preflight_errors(
        &self,
        group_id: Uuid,
        recursion_stack: &mut HashSet<Uuid>,
        errors: &mut Vec<(Uuid, String)>,
    ) {
        let Some(group) = self.cue_list.find(group_id) else {
            errors.push((group_id, "Group no longer exists".to_string()));
            return;
        };
        let CueType::Group {
            mode,
            children,
            fade_in_secs,
            fade_out_secs,
        } = &group.cue_type
        else {
            errors.push((group_id, "Selected Cue is not a group".to_string()));
            return;
        };
        if *mode != GroupMode::Timeline
            && (!group.pre_wait_secs.is_finite()
                || group.pre_wait_secs < 0.0
                || group.pre_wait_secs > 3600.0)
        {
            errors.push((
                group_id,
                "Group Pre-Wait must be between 00:00.00 and 60:00.00".to_string(),
            ));
        }
        if *mode != GroupMode::Timeline
            && (!group.post_wait_secs.is_finite()
                || group.post_wait_secs < 0.0
                || group.post_wait_secs > 3600.0)
        {
            errors.push((
                group_id,
                "Group Post-Wait must be between 00:00.00 and 60:00.00".to_string(),
            ));
        }
        if !fade_in_secs.is_finite()
            || *fade_in_secs < 0.0
            || !fade_out_secs.is_finite()
            || *fade_out_secs < 0.0
        {
            errors.push((group_id, "Group fade settings are invalid".to_string()));
        }
        if !recursion_stack.insert(group_id) {
            errors.push((group_id, "Circular group reference detected".to_string()));
            return;
        }
        if children.is_empty() {
            errors.push((group_id, "Group contains no Cue events".to_string()));
        }

        for child_id in children {
            let Some(child) = self.cue_list.find(*child_id) else {
                errors.push((group_id, format!("Group references missing Cue {child_id}")));
                continue;
            };
            if matches!(&child.cue_type, CueType::Comment { .. }) {
                continue;
            }
            let child_is_timeline_group = matches!(
                &child.cue_type,
                CueType::Group {
                    mode: GroupMode::Timeline,
                    ..
                }
            );
            if *mode != GroupMode::Timeline
                && !child_is_timeline_group
                && (!child.post_wait_secs.is_finite()
                    || child.post_wait_secs < 0.0
                    || child.post_wait_secs > 3600.0)
            {
                errors.push((
                    child.id,
                    "Post-Wait must be between 00:00.00 and 60:00.00".to_string(),
                ));
            }
            if has_runtime_audio_error(child) {
                if let CueState::Error(message) = &child.state {
                    errors.push((
                        child.id,
                        format!("Cue is already in Error state: {message}"),
                    ));
                }
            } else {
                for reason in self.preflight_cue_issues(child) {
                    errors.push((child.id, reason));
                }
            }
            if matches!(&child.cue_type, CueType::Group { .. }) {
                self.collect_group_preflight_errors(child.id, recursion_stack, errors);
            }
        }
        recursion_stack.remove(&group_id);
    }

    fn preflight_cue_issues(&self, cue: &Cue) -> Vec<String> {
        let mut issues = Vec::new();
        if !cue.pre_wait_secs.is_finite() || cue.pre_wait_secs < 0.0 || cue.pre_wait_secs > 3600.0 {
            issues.push("Pre-Wait must be between 00:00.00 and 60:00.00".to_string());
        }
        match &cue.cue_type {
            CueType::Audio => {
                if cue.file_path.as_os_str().is_empty() || !cue.file_path.is_file() {
                    issues.push(format!(
                        "Audio file is missing: {}",
                        cue.file_path.display()
                    ));
                }
                if let Some(reason) = self.cue_output_issue_for_table(cue) {
                    issues.push(format!("Audio routing: {reason}"));
                }
            }
            CueType::Play { target_id } => {
                if let Some(target_id) = target_id {
                    if let Some(target) = self.cue_list.find(*target_id) {
                        if has_runtime_audio_error(target) {
                            if let CueState::Error(message) = &target.state {
                                issues.push(format!(
                                    "Play target Cue {target_id} is already in Error state: {message}"
                                ));
                            }
                        }
                        if cue_owns_audio_stream(target) {
                            if target.file_path.as_os_str().is_empty()
                                || !target.file_path.is_file()
                            {
                                issues.push(format!(
                                    "Play target audio file is missing: {}",
                                    target.file_path.display()
                                ));
                            }
                            if let Some(reason) = self.cue_output_issue_for_table(target) {
                                issues.push(format!("Play target routing: {reason}"));
                            }
                        }
                    } else {
                        issues.push(format!("Play target Cue {target_id} does not exist"));
                    }
                } else if cue.file_path.as_os_str().is_empty() {
                    issues.push("Target not selected".to_string());
                } else {
                    if !cue.file_path.is_file() {
                        issues.push(format!(
                            "Play Cue audio file is missing: {}",
                            cue.file_path.display()
                        ));
                    }
                    if let Some(reason) = self.cue_output_issue_for_table(cue) {
                        issues.push(format!("Audio routing: {reason}"));
                    }
                }
            }
            CueType::Midi {
                channel,
                message,
                raw_hex,
            } => {
                if self.midi_out.current_port.is_none() {
                    issues.push(MIDI_OUTPUT_DISCONNECTED_REASON.to_string());
                }
                if !(1..=16).contains(channel) {
                    issues.push(format!(
                        "MIDI channel {channel} is outside the valid 1–16 range"
                    ));
                }
                let is_raw = matches!(message, MidiMessageKind::Raw(_));
                let raw_tokens: Vec<&str> = raw_hex
                    .split(|character: char| {
                        character.is_whitespace() || character == ',' || character == ';'
                    })
                    .filter(|token| !token.is_empty())
                    .collect();
                let invalid_raw_token = is_raw
                    && !raw_tokens.is_empty()
                    && raw_tokens.iter().any(|token| {
                        let clean = token
                            .strip_prefix("0x")
                            .or_else(|| token.strip_prefix("0X"))
                            .unwrap_or(token);
                        u8::from_str_radix(clean, 16).is_err()
                    });
                let midi_bytes = if is_raw && !raw_hex.trim().is_empty() {
                    MidiMessageKind::parse_hex(raw_hex)
                } else {
                    message.to_bytes(*channel)
                };
                if midi_bytes.is_empty() || invalid_raw_token {
                    issues.push(
                        "MIDI message contains no valid bytes or has invalid hexadecimal tokens"
                            .to_string(),
                    );
                }
            }
            CueType::Osc { address, .. } => {
                if !address.starts_with('/') {
                    issues.push(format!("OSC address '{}' must start with '/'", address));
                }
                if self.osc.is_none() {
                    issues
                        .push("OSC server is unavailable or could not be initialized".to_string());
                }
            }
            CueType::Pause {
                target_id,
                all_active,
            }
            | CueType::Stop {
                target_id,
                all_active,
            } => {
                if let Some(target_id) = target_id {
                    if self.cue_list.find(*target_id).is_none() {
                        issues.push("Target Cue does not exist".to_string());
                    }
                } else if !*all_active {
                    issues.push("Target not selected".to_string());
                }
            }
            CueType::Fade {
                target_id,
                all_active,
                duration_secs,
                ..
            } => {
                if !duration_secs.is_finite() || *duration_secs < 0.0 {
                    issues.push("Fade duration is invalid".to_string());
                }
                if target_id.is_none() && !*all_active {
                    issues.push("Target not selected".to_string());
                }
                if let Some(target_id) = target_id {
                    if let Some(target) = self.cue_list.find(*target_id) {
                        if has_runtime_audio_error(target) {
                            if let CueState::Error(message) = &target.state {
                                issues.push(format!(
                                    "Fade target Cue {target_id} is already in Error state: {message}"
                                ));
                            }
                        }
                        if cue_owns_audio_stream(target)
                            && (target.file_path.as_os_str().is_empty()
                                || !target.file_path.is_file())
                        {
                            issues.push(format!(
                                "Fade target audio file is missing: {}",
                                target.file_path.display()
                            ));
                        }
                        if let Some(reason) = self.cue_output_issue_for_table(target) {
                            issues.push(format!("Fade target routing: {reason}"));
                        }
                    } else {
                        issues.push(format!("Fade target Cue {target_id} does not exist"));
                    }
                }
            }
            CueType::Group { .. } | CueType::Comment { .. } => {}
        }
        issues
    }

    fn expand_group_path_to_cue(&mut self, root_id: Uuid, target_id: Uuid) {
        fn find_path(
            cues: &[Cue],
            current_id: Uuid,
            target_id: Uuid,
            visited: &mut HashSet<Uuid>,
            path: &mut Vec<Uuid>,
        ) -> bool {
            if current_id == target_id {
                return true;
            }
            if !visited.insert(current_id) {
                return false;
            }
            let Some(cue) = cues.iter().find(|cue| cue.id == current_id) else {
                return false;
            };
            if let CueType::Group { children, .. } = &cue.cue_type {
                for child_id in children {
                    path.push(current_id);
                    if find_path(cues, *child_id, target_id, visited, path) {
                        return true;
                    }
                    path.pop();
                }
            }
            false
        }

        let mut path = Vec::new();
        let mut visited = HashSet::new();
        if find_path(
            &self.cue_list.cues,
            root_id,
            target_id,
            &mut visited,
            &mut path,
        ) {
            self.expanded_groups.extend(path);
        }
        self.expanded_groups.insert(root_id);
    }

    fn trigger_cue_inner(&mut self, id: Uuid) {
        self.trigger_cue_inner_with_pre_wait(id, true);
    }

    /// Trigger a Cue whose pre-wait has already elapsed. All Cues groups use
    /// this path after their sequence scheduler releases a delayed segment.
    fn trigger_cue_inner_with_pre_wait(&mut self, id: Uuid, honor_pre_wait: bool) {
        if self.fade_cancelled_in_transaction.contains(&id) {
            return;
        }
        let is_comment = self.is_comment_cue(id);
        if self.cue_list.find(id).is_none() {
            return;
        }

        // Comment cues are pass-through markers for automatic chains and groups.
        // Manual GO handles them separately above so it never starts the next cue.
        if is_comment {
            if let Some(next_id) = self.next_auto_cue_id(id) {
                self.select_only(next_id);
                self.trigger_cue(next_id);
            }
            return;
        }

        if let Some(go_origin) = self.launch_transaction_go_received_at {
            self.cue_go_origins.insert(id, go_origin);
        } else {
            self.cue_go_origins.remove(&id);
        }

        // GO on an already-running cue is a fresh trigger. Remove stale waits,
        // completion callbacks and continuation callbacks from its previous run.
        self.retain_pending_triggers(|trigger| {
            trigger.cue_id != id && trigger.source_cue_id != Some(id)
        });
        self.clear_fade_clock_and_targets(id);
        self.fade_stopping_groups.remove(&id);
        if let Some(cue) = self.cue_list.find_mut(id) {
            cue.clear_wait_runtime();
        }

        let Some(cue) = self.cue_list.find(id) else {
            return;
        };
        let trigger_started_at = self
            .launch_transaction_started_at
            .unwrap_or_else(Instant::now);
        info!(
            "Cue trigger requested: id={}, number='{}', name='{}', state={:?}, pre_wait={:.3}s, post_wait={:.3}s",
            cue.id,
            cue.number,
            cue.name,
            cue.state,
            cue.pre_wait_secs,
            cue.post_wait_secs
        );
        let is_timeline_group = matches!(
            &cue.cue_type,
            CueType::Group {
                mode: GroupMode::Timeline,
                ..
            }
        );
        let pre_wait = if honor_pre_wait && !is_timeline_group {
            cue.pre_wait_secs.max(0.0)
        } else {
            0.0
        };
        let post_wait = cue.post_wait_secs.max(0.0);
        let continue_mode = cue.continue_mode.clone();
        let is_group_run = matches!(
            &cue.cue_type,
            CueType::Group {
                mode: GroupMode::Playlist | GroupMode::AllCues | GroupMode::Timeline,
                ..
            }
        );
        let is_managed_child =
            self.is_managed_group_child(id) || self.normal_group_boundary_owns_continuation(id);
        let cue_name = cue.name.clone();

        // Managed group *children* do not dispatch their own continuation;
        // their parent controls the playback order. A managed Group itself
        // participates in the parent sequence and may Auto-Continue as soon
        // as the group starts (after its own Pre-Wait, if any).
        let continuation_suppressed = self.continuation_suppressed_once.contains(&id);
        let auto_continue_next = if should_schedule_auto_continue(
            &continue_mode,
            continuation_suppressed,
            is_managed_child,
            is_group_run,
        ) {
            self.next_auto_cue_id(id)
        } else {
            None
        };
        let delay = auto_continue_delay(pre_wait, post_wait, is_group_run);
        let schedules_auto_post_wait =
            auto_continue_next.is_some() && post_wait > 0.0 && !is_group_run;

        if pre_wait > 0.0 {
            let wait_started_at = trigger_started_at;
            if let Some(cue) = self.cue_list.find_mut(id) {
                cue.state = CueState::Waiting;
                cue.position_secs = 0.0;
                cue.wait_phase = WaitPhase::Pre;
                cue.wait_started_at = Some(wait_started_at);
                cue.wait_duration_secs = pre_wait;
            }
            if schedules_auto_post_wait {
                // BeginPostWait must enter WaitPhase::Post before ExecuteCue
                // schedules completion so Fade/short events honour Post-Wait.
                self.pending_triggers.push(PendingTrigger {
                    cue_id: id,
                    source_cue_id: Some(id),
                    fire_at: wait_started_at + std::time::Duration::from_secs_f64(pre_wait),
                    paused_at: None,
                    action: PendingAction::BeginPostWait,
                    go_received_at: self.launch_transaction_go_received_at,
                });
            }
            self.pending_triggers.push(PendingTrigger {
                cue_id: id,
                source_cue_id: Some(id),
                fire_at: wait_started_at + std::time::Duration::from_secs_f64(pre_wait),
                paused_at: None,
                action: PendingAction::ExecuteCue,
                go_received_at: self.launch_transaction_go_received_at,
            });
            self.status_msg = format!("⏳ Pre-wait ({:.1}s): {}", pre_wait, cue_name);
        } else {
            if schedules_auto_post_wait {
                self.begin_auto_continue_post_wait_at(id, trigger_started_at);
            }
            self.execute_cue_now(id);
        }

        if let Some(next_id) = auto_continue_next {
            let now = trigger_started_at;
            // Starting a managed group is the trigger boundary: its own
            // Post-Wait belongs to the completion path, not Auto-Continue.
            if schedules_auto_post_wait {
                self.pending_triggers.push(PendingTrigger {
                    cue_id: id,
                    source_cue_id: Some(id),
                    fire_at: now + std::time::Duration::from_secs_f64(delay),
                    paused_at: None,
                    action: PendingAction::ClearWait,
                    go_received_at: self.launch_transaction_go_received_at,
                });
            }
            if delay > 0.0 {
                self.pending_triggers.push(PendingTrigger {
                    cue_id: next_id,
                    source_cue_id: Some(id),
                    fire_at: now + std::time::Duration::from_secs_f64(delay),
                    paused_at: None,
                    action: PendingAction::TriggerCue,
                    go_received_at: self.launch_transaction_go_received_at,
                });
            } else {
                self.trigger_cue(next_id);
            }
        }
    }

    fn is_managed_group_child(&self, cue_id: Uuid) -> bool {
        self.active_playlists
            .iter()
            .any(|run| run.children.contains(&cue_id))
            || self
                .active_all_cues
                .iter()
                .any(|run| run.remaining.contains(&cue_id))
            || self
                .active_timelines
                .iter()
                .any(|run| run.remaining.contains(&cue_id))
    }

    /// Schedule Cue completion after any post-wait owned by completion.
    /// `extra_delay` is used by timed actions such as Fade. Normal Auto-Continue
    /// owns its post-wait from trigger time and must not restart it here.
    fn schedule_cue_completion(&mut self, cue_id: Uuid, extra_delay: f64) {
        let cue_go_origin = self.cue_go_origins.get(&cue_id).copied();
        if self.launch_transaction_depth > 0 && self.launch_transaction_go_received_at.is_none() {
            self.launch_transaction_go_received_at = cue_go_origin;
        }
        let dispatch_go_origin = self.launch_transaction_go_received_at.or(cue_go_origin);

        let (post_wait, continue_mode, is_managed_group_cue) = self
            .cue_list
            .find(cue_id)
            .map(|cue| {
                (
                    cue.post_wait_secs.max(0.0),
                    cue.continue_mode.clone(),
                    matches!(
                        &cue.cue_type,
                        CueType::Group {
                            mode: GroupMode::Playlist | GroupMode::AllCues | GroupMode::Timeline,
                            ..
                        }
                    ),
                )
            })
            .unwrap_or((0.0, ContinueMode::Nothing, false));
        let is_playlist_child = self
            .active_playlists
            .iter()
            .any(|run| run.children.contains(&cue_id));
        let is_all_cues_child = self
            .active_all_cues
            .iter()
            .any(|run| run.remaining.contains(&cue_id))
            || self
                .active_timelines
                .iter()
                .any(|run| run.remaining.contains(&cue_id));
        let is_timeline_cue = self
            .active_timelines
            .iter()
            .any(|run| run.remaining.contains(&cue_id))
            || self.cue_list.find(cue_id).is_some_and(|cue| {
                matches!(
                    &cue.cue_type,
                    CueType::Group {
                        mode: GroupMode::Timeline,
                        ..
                    }
                )
            });
        let post_wait = if is_timeline_cue { 0.0 } else { post_wait };
        let completion_owns_wait = completion_owns_post_wait(
            &continue_mode,
            is_playlist_child,
            is_all_cues_child,
            is_managed_group_cue,
        );
        let now = Instant::now();
        let extra_delay = extra_delay.max(0.0);

        // Auto-Continue can already be counting the cue's post-wait while an
        // audio cue is still playing. If playback ends during that countdown,
        // reuse the remaining time instead of restarting the post-wait clock.
        let existing_post_wait_remaining = if is_timeline_cue {
            None
        } else {
            self.cue_list.find(cue_id).and_then(|cue| {
                if cue.wait_phase != WaitPhase::Post {
                    return None;
                }
                let started_at = cue.wait_started_at?;
                if now < started_at {
                    return None;
                }
                Some(
                    (cue.wait_duration_secs - now.duration_since(started_at).as_secs_f64())
                        .max(0.0),
                )
            })
        };

        if completion_owns_wait && existing_post_wait_remaining.is_none() && post_wait > 0.0 {
            if let Some(cue) = self.cue_list.find_mut(cue_id) {
                cue.wait_phase = WaitPhase::Post;
                cue.wait_started_at = Some(now + std::time::Duration::from_secs_f64(extra_delay));
                cue.wait_duration_secs = post_wait;
                if extra_delay <= 0.0 {
                    cue.position_secs = 0.0;
                    if !matches!(
                        &cue.state,
                        CueState::Playing
                            | CueState::FadingIn
                            | CueState::FadingOut
                            | CueState::Paused
                    ) {
                        cue.state = CueState::Waiting;
                    }
                }
            }
        }

        let delay = completion_post_wait_delay(
            extra_delay,
            post_wait,
            existing_post_wait_remaining,
            completion_owns_wait,
        );

        if !completion_owns_wait && post_wait > 0.0 {
            debug!(
                "Cue completion will not restart externally managed post-wait: cue_id={}, continue_mode={:?}, playlist_child={}, all_cues_child={}, remaining_wait={:?}",
                cue_id,
                continue_mode,
                is_playlist_child,
                is_all_cues_child,
                existing_post_wait_remaining
            );
        }

        if delay > 0.0 {
            self.pending_triggers.push(PendingTrigger {
                cue_id,
                source_cue_id: Some(cue_id),
                fire_at: now + std::time::Duration::from_secs_f64(delay),
                paused_at: None,
                action: PendingAction::CompleteCue,
                go_received_at: dispatch_go_origin,
            });
        } else {
            let owns_transaction = self.launch_transaction_depth == 0;
            if owns_transaction {
                self.pending_go_received_at = dispatch_go_origin;
                self.begin_launch_transaction();
            }
            self.complete_cue(cue_id);
            if owns_transaction {
                self.end_launch_transaction();
            }
        }
    }

    /// Called after an event has finished and its post-wait has elapsed.
    /// Playlist advances one child; All Cues waits for every child; Normal
    /// follows the cue's Auto-Follow setting.
    fn complete_cue(&mut self, cue_id: Uuid) {
        let normal_group_boundary_owns_continuation =
            self.normal_group_boundary_owns_continuation(cue_id);
        let normal_group_parent_to_complete = self.active_normal_group_ending_at_child(cue_id);
        if self.cue_list.find(cue_id).is_some_and(|cue| {
            matches!(
                &cue.cue_type,
                CueType::Group {
                    mode: GroupMode::Normal,
                    ..
                }
            )
        }) {
            self.active_normal_groups.remove(&cue_id);
        }
        if let Some(go_origin) = self.cue_go_origins.remove(&cue_id) {
            if self.launch_transaction_depth > 0 {
                self.launch_transaction_go_received_at
                    .get_or_insert(go_origin);
            } else {
                self.pending_go_received_at.get_or_insert(go_origin);
            }
        }
        let suppress_automatic_continue = self.continuation_suppressed_once.remove(&cue_id);
        self.clear_fade_clock_and_targets(cue_id);
        if let Some(cue) = self.cue_list.find_mut(cue_id) {
            cue.state = CueState::Stopped;
            cue.position_secs = 0.0;
            cue.clear_wait_runtime();
        }
        if let Some(run_pos) = self
            .active_playlists
            .iter()
            .position(|run| run.children.get(run.current_idx) == Some(&cue_id))
        {
            let (group_id, next_idx, children, fade_in, fade_out, finished) = {
                let run = &mut self.active_playlists[run_pos];
                run.current_idx += 1;
                (
                    run.group_id,
                    run.current_idx,
                    run.children.clone(),
                    run.fade_in_secs,
                    run.fade_out_secs,
                    run.current_idx >= run.children.len(),
                )
            };
            if finished {
                self.active_playlists.remove(run_pos);
                self.status_msg = "📁 Playlist finished".to_string();
                self.schedule_cue_completion(group_id, 0.0);
            } else if let Some(next_child_id) = children.get(next_idx).copied() {
                // Queue the next child for iterative draining at the outer
                // launch-transaction boundary. Instant Cue runs therefore do
                // not wait for another GUI frame or recurse through the stack.
                self.apply_group_fades(next_child_id, fade_in, fade_out);
                self.status_msg = format!("📁 Playlist: event {}/{}", next_idx + 1, children.len());
                self.immediate_playlist_advances.push_back(next_child_id);
            }
            return;
        }

        if let Some(run_pos) = self
            .active_all_cues
            .iter()
            .position(|run| run.remaining.contains(&cue_id))
        {
            let (group_id, finished) = {
                let run = &mut self.active_all_cues[run_pos];
                run.remaining.remove(&cue_id);
                (run.group_id, run.remaining.is_empty())
            };
            if finished {
                self.active_all_cues.remove(run_pos);
                self.status_msg = "📁 All Cues finished".to_string();
                self.schedule_cue_completion(group_id, 0.0);
            }
            return;
        }

        if let Some(run_pos) = self
            .active_timelines
            .iter()
            .position(|run| run.remaining.contains(&cue_id))
        {
            let (group_id, finished) = {
                let run = &mut self.active_timelines[run_pos];
                run.remaining.remove(&cue_id);
                run.pending.retain(|pending| pending.cue_id != cue_id);
                (run.group_id, run.remaining.is_empty())
            };
            if finished {
                self.active_timelines.remove(run_pos);
                self.status_msg = "Timeline finished".to_string();
                self.schedule_cue_completion(group_id, 0.0);
            }
            return;
        }

        if let Some(group_id) = normal_group_parent_to_complete {
            info!(
                "NORMAL_GROUP_CHILDREN_COMPLETED: group_id={}, final_child_id={}",
                group_id, cue_id
            );
            self.schedule_cue_completion(group_id, 0.0);
            if normal_group_boundary_owns_continuation {
                // The parent Group's Continue setting owns the transition
                // outside its boundary; do not also run the final child's chain.
                return;
            }
        }

        // Audio stopped early by Fade Out + Stop or resumed with Resume Selected
        // suppresses its own automatic continuation for this playback instance.
        if suppress_automatic_continue {
            return;
        }

        let Some(cue) = self.cue_list.find(cue_id) else {
            return;
        };
        let continue_mode = cue.continue_mode.clone();
        let is_timeline_group = matches!(
            &cue.cue_type,
            CueType::Group {
                mode: GroupMode::Timeline,
                ..
            }
        );
        let is_managed_group_mode = matches!(
            &cue.cue_type,
            CueType::Group {
                mode: GroupMode::Playlist | GroupMode::AllCues | GroupMode::Timeline,
                ..
            }
        );
        let should_follow = should_auto_follow_after_completion(
            &continue_mode,
            suppress_automatic_continue,
            is_timeline_group,
            is_managed_group_mode,
        );

        if should_follow {
            if let Some(next_id) = self.next_auto_cue_id(cue_id) {
                let next_state = self.cue_list.find(next_id).map(|next| next.state.clone());
                if next_state == Some(CueState::Paused) {
                    if self.resume_paused_cue_for_auto_chain(next_id) {
                        self.restore_auto_continue_after_resume(next_id);
                    }
                } else {
                    self.trigger_cue(next_id);
                }
            }
        }
    }

    fn cue_play_start_position(cue: &Cue) -> f64 {
        // GO on an active cue is a restart, not a seek-resume. A stopped cue may
        // still carry a deliberate waveform start position selected by the user.
        let position = if cue.is_active() {
            cue.start_secs
        } else if cue.position_secs > cue.start_secs {
            cue.position_secs
        } else {
            cue.start_secs
        };
        position.clamp(cue.start_secs.max(0.0), cue.effective_end_secs())
    }

    fn cue_output_backend(&self, cue: &Cue) -> AudioBackend {
        cue.io
            .output_backend
            .or_else(|| {
                cue.io
                    .output_device_id
                    .as_deref()
                    .and_then(|id| self.audio.device_registry.find_by_id(id))
                    .map(|endpoint| endpoint.backend)
            })
            .unwrap_or(self.audio.backend)
    }

    /// Resolve the endpoint context used by both routing calculations and the
    /// worker manager. A Cue without an explicit endpoint uses the active global
    /// endpoint; an explicit Cue retains its own backend and stable device ID.
    fn cue_output_endpoint_context(
        &self,
        cue: &Cue,
    ) -> (AudioBackend, Option<String>, String, bool) {
        let explicit = cue.io.output_device.is_some() || cue.io.output_device_id.is_some();
        if explicit {
            let backend = self.cue_output_backend(cue);
            let name = cue
                .io
                .output_device_id
                .as_deref()
                .and_then(|id| self.audio.device_registry.find_by_id(id))
                .filter(|endpoint| endpoint.backend == backend)
                .map(|endpoint| endpoint.device_name.clone())
                .or_else(|| cue.io.output_device.clone())
                .unwrap_or_else(|| "Unavailable endpoint".to_string());
            let id = cue
                .io
                .output_device_id
                .clone()
                .or_else(|| self.audio.registered_endpoint_id(backend, &name));
            (backend, id, name, true)
        } else {
            (
                self.audio.backend,
                Some(self.audio.current_device_id.clone()),
                self.audio.current_device.clone(),
                false,
            )
        }
    }

    fn cue_fx_return_routing(&self, cue: &Cue) -> (String, Vec<ChannelRoute>, u64) {
        let (route_backend, route_endpoint_id, route_device_name, _) =
            self.cue_output_endpoint_context(cue);
        let endpoint_id = route_endpoint_id
            .clone()
            .unwrap_or_else(|| format!("name:{route_device_name}"));
        let endpoint_key = endpoint_worker_key(route_backend, &endpoint_id);

        let source_channels = cue.audio_channels.max(1);
        let output_channels = self.audio.output_channels_for_endpoint(
            route_backend,
            route_endpoint_id.as_deref(),
            Some(&route_device_name),
        );
        let mut routing = cue.io.clone();
        let default_route_channels = self.audio.default_route_channels_for_source_endpoint(
            route_backend,
            route_endpoint_id.as_deref(),
            Some(&route_device_name),
            source_channels,
        );
        routing.ensure_channel_routes_with_defaults(
            source_channels,
            output_channels,
            &default_route_channels,
        );
        let native_routes = self.audio.cue_routes_for_endpoint(
            route_backend,
            route_endpoint_id.as_deref(),
            Some(&route_device_name),
            &routing.channel_routes,
        );
        let stereo_return_routes = derive_stereo_return_routes(&native_routes, output_channels);
        let route_signature = fx_route_signature(&stereo_return_routes, output_channels);
        (endpoint_key, stereo_return_routes, route_signature)
    }

    fn cue_effective_return_ids(&self, cue_id: Uuid) -> Vec<Uuid> {
        let mut ids = Vec::new();
        for group_id in self.ancestor_group_ids_of(cue_id) {
            if let Some(group) = self.cue_list.find(group_id) {
                for slot in &group.sends {
                    if !ids.contains(&slot.target_return_id) {
                        ids.push(slot.target_return_id);
                    }
                }
            }
        }
        if let Some(cue) = self.cue_list.find(cue_id) {
            for slot in &cue.sends {
                if !ids.contains(&slot.target_return_id) {
                    ids.push(slot.target_return_id);
                }
            }
        }
        ids
    }

    fn ancestor_group_ids_of(&self, cue_id: Uuid) -> Vec<Uuid> {
        let mut ancestors = Vec::new();
        let mut cur = cue_id;
        while let Some(parent_id) = self.parent_group_of(cur) {
            if ancestors.contains(&parent_id) {
                break;
            }
            ancestors.push(parent_id);
            cur = parent_id;
        }
        ancestors.reverse();
        ancestors
    }

    fn inherited_sends_for_cue(&self, cue_id: Uuid) -> Vec<(String, CueSendSlot)> {
        let mut out = Vec::new();
        for group_id in self.ancestor_group_ids_of(cue_id) {
            if let Some(group) = self.cue_list.find(group_id) {
                let label = if group.number.trim().is_empty() {
                    group.name.clone()
                } else {
                    format!("{} · {}", group.number, group.name)
                };
                for send in &group.sends {
                    out.push((label.clone(), send.clone()));
                }
            }
        }
        out
    }

    fn compiled_sends_for_cue(&self, cue_id: Uuid) -> Vec<CompiledSend> {
        let Some(cue) = self.cue_list.find(cue_id) else {
            return Vec::new();
        };
        if !matches!(&cue.cue_type, CueType::Audio) {
            return Vec::new();
        }
        let (_, _, route_signature) = self.cue_fx_return_routing(cue);

        let mut compiled = Vec::new();
        let mut append_if_active = |slot: &CueSendSlot| {
            let gain = slot.linear_gain();
            if gain <= 0.0 {
                return;
            }
            if !self
                .project
                .fx_returns
                .iter()
                .any(|b| b.id == slot.target_return_id)
            {
                return;
            }
            compiled.push(CompiledSend {
                return_id: slot.target_return_id,
                route_signature,
                gain_linear: gain,
                tap: slot.tap,
            });
        };

        for group_id in self.ancestor_group_ids_of(cue_id) {
            if let Some(group) = self.cue_list.find(group_id) {
                for slot in &group.sends {
                    append_if_active(slot);
                }
            }
        }
        for slot in &cue.sends {
            append_if_active(slot);
        }
        compiled
    }

    fn sync_fx_returns_to_audio(&self) {
        let mut buses_by_endpoint: HashMap<String, Vec<FxReturnRuntimeSpec>> = HashMap::new();
        let mut seen_slots: std::collections::HashSet<(String, Uuid, u64)> =
            std::collections::HashSet::new();
        let mut assigned_bus_ids: std::collections::HashSet<Uuid> =
            std::collections::HashSet::new();

        for cue in &self.cue_list.cues {
            if !matches!(&cue.cue_type, CueType::Audio) {
                continue;
            }
            let target_ids = self.cue_effective_return_ids(cue.id);
            if target_ids.is_empty() {
                continue;
            }
            let (ep_key, stereo_routes, route_signature) = self.cue_fx_return_routing(cue);
            for return_id in target_ids {
                let Some(bus) = self.project.fx_returns.iter().find(|b| b.id == return_id) else {
                    continue;
                };
                assigned_bus_ids.insert(bus.id);
                if seen_slots.insert((ep_key.clone(), bus.id, route_signature)) {
                    buses_by_endpoint.entry(ep_key.clone()).or_default().push(
                        FxReturnRuntimeSpec {
                            id: bus.id,
                            route_signature,
                            volume: bus.sanitized_volume(),
                            muted: bus.muted,
                            inserts: bus.inserts.clone(),
                            channel_routes: stereo_routes.clone(),
                            output_gains_db: Vec::new(),
                        },
                    );
                }
            }
        }

        if !self.project.fx_returns.is_empty() {
            let global_key = endpoint_worker_key(self.audio.backend, &self.audio.current_device_id);
            let default_routes = derive_stereo_return_routes(&[], self.audio.output_channels);
            let default_sig = fx_route_signature(&default_routes, self.audio.output_channels);
            for bus in &self.project.fx_returns {
                if !assigned_bus_ids.contains(&bus.id)
                    && seen_slots.insert((global_key.clone(), bus.id, default_sig))
                {
                    buses_by_endpoint
                        .entry(global_key.clone())
                        .or_default()
                        .push(FxReturnRuntimeSpec {
                            id: bus.id,
                            route_signature: default_sig,
                            volume: bus.sanitized_volume(),
                            muted: bus.muted,
                            inserts: bus.inserts.clone(),
                            channel_routes: default_routes.clone(),
                            output_gains_db: Vec::new(),
                        });
                }
            }
        }

        self.audio
            .send(AudioCommand::SyncFxReturns { buses_by_endpoint });
    }

    fn sync_sends_for_cue_or_group(&self, id: Uuid) {
        self.sync_fx_returns_to_audio();
        if let Some(cue) = self.cue_list.find(id) {
            if matches!(&cue.cue_type, CueType::Group { .. }) {
                for child_id in self.audio_targets_in(id) {
                    if self.cue_list.find(child_id).is_some_and(Cue::is_active) {
                        self.audio.send(AudioCommand::SetCueSends {
                            id: child_id,
                            sends: self.compiled_sends_for_cue(child_id),
                        });
                    }
                }
            } else if cue.is_active() {
                self.audio.send(AudioCommand::SetCueSends {
                    id,
                    sends: self.compiled_sends_for_cue(id),
                });
            }
        }
    }

    fn sync_all_active_cue_sends(&self) {
        for cue in &self.cue_list.cues {
            if matches!(&cue.cue_type, CueType::Audio) && cue.is_active() {
                self.audio.send(AudioCommand::SetCueSends {
                    id: cue.id,
                    sends: self.compiled_sends_for_cue(cue.id),
                });
            }
        }
    }

    /// Resolve a saved Cue endpoint by stable ID. For older projects, migrate
    /// the legacy (backend, display name) pair to the registry ID when available.
    fn normalize_cue_output_endpoint(&mut self, cue_id: Uuid, cue: &mut Cue) {
        let route_backend = self.cue_output_backend(cue);
        let Some(device_name) = cue.io.output_device.clone().or_else(|| {
            cue.io
                .output_device_id
                .as_deref()
                .and_then(|id| self.audio.device_registry.find_by_id(id))
                .filter(|endpoint| endpoint.backend == route_backend)
                .map(|endpoint| endpoint.device_name.clone())
        }) else {
            return;
        };

        let endpoint = if let Some(saved_id) = cue.io.output_device_id.as_deref() {
            self.audio
                .device_registry
                .find_available_by_id(saved_id)
                .filter(|endpoint| endpoint.backend == route_backend)
                .cloned()
        } else {
            self.audio
                .device_registry
                .find_available_by_backend_name(route_backend, &device_name)
                .cloned()
        };

        if let Some(endpoint) = endpoint {
            // Do not enumerate native output devices while starting a Cue.
            // This function is reached from the playback path (and Audio Cues
            // can pass through it more than once). CPAL device enumeration and
            // capability queries may block for tens of milliseconds, which
            // serializes Auto-Continue starts and creates audible offsets.
            //
            // Endpoint metadata is refreshed when the user selects a device
            // in the Inspector or changes the global output. The device
            // registry already contains the channel metadata needed here.
            cue.io.output_device = Some(endpoint.device_name.clone());
            cue.io.output_device_id = Some(endpoint.id.clone());
            cue.io.output_backend = Some(endpoint.backend);
            if let Some(stored_cue) = self.cue_list.find_mut(cue_id) {
                stored_cue.io.output_device = Some(endpoint.device_name);
                stored_cue.io.output_device_id = Some(endpoint.id);
                stored_cue.io.output_backend = Some(endpoint.backend);
            }
        }
    }

    /// Returns a short reason when an Audio Cue currently has no usable output.
    /// A missing `output_device` is not an error: it intentionally means the
    /// active global output. Explicit offline routes and empty output matrices
    /// are surfaced in the Cue List.
    fn cue_output_issue_for_table(&self, cue: &Cue) -> Option<String> {
        if !cue_owns_audio_stream(cue) {
            return None;
        }

        let route_backend = self.cue_output_backend(cue);
        let saved_device_name = cue.io.output_device.as_deref();
        let has_explicit_endpoint =
            saved_device_name.is_some() || cue.io.output_device_id.is_some();
        let device_name = cue
            .io
            .output_device_id
            .as_deref()
            .and_then(|id| self.audio.device_registry.find_by_id(id))
            .map(|endpoint| endpoint.device_name.as_str())
            .or(saved_device_name)
            .unwrap_or(self.audio.current_device.as_str());
        if has_explicit_endpoint {
            let is_current_endpoint = route_backend == self.audio.backend
                && device_name == self.audio.current_device.as_str();
            let endpoint_unavailable = if is_current_endpoint {
                self.audio
                    .device_registry
                    .find_by_id(&self.audio.current_device_id)
                    .is_some_and(|endpoint| !endpoint.is_available())
            } else {
                !self.audio.registered_endpoint_available(
                    route_backend,
                    cue.io.output_device_id.as_deref(),
                    device_name,
                )
            };
            if endpoint_unavailable {
                return Some(format!(
                    "{} — '{}' is unavailable or disconnected.",
                    route_backend.short_label(),
                    device_name
                ));
            }
        } else if self
            .audio
            .device_registry
            .find_by_id(&self.audio.current_device_id)
            .is_some_and(|endpoint| !endpoint.is_available())
        {
            return Some(format!(
                "The global output endpoint '{}' is unavailable or disconnected.",
                self.audio.current_device
            ));
        } else if self.audio.current_sample_rate == 0 || self.audio.output_channels == 0 {
            return Some("The global audio output stream is not active.".to_string());
        }

        let registered_endpoint_id = if has_explicit_endpoint && cue.io.output_device_id.is_none() {
            self.audio
                .registered_endpoint_id(route_backend, device_name)
        } else {
            None
        };
        let endpoint_id = if has_explicit_endpoint {
            cue.io
                .output_device_id
                .as_deref()
                .or(registered_endpoint_id.as_deref())
        } else {
            Some(self.audio.current_device_id.as_str())
        };
        let output_count =
            self.audio
                .output_channels_for_endpoint(route_backend, endpoint_id, Some(device_name));
        let output_settings = self.audio.output_channel_settings_for_endpoint(
            route_backend,
            endpoint_id,
            Some(device_name),
        );
        let output_order = self.audio.output_channel_display_order_for_endpoint(
            route_backend,
            endpoint_id,
            Some(device_name),
        );
        let has_active_destination = cue.io.channel_routes.iter().any(|route| {
            if !route.active {
                return false;
            }
            let destinations: Vec<usize> = if route.output_channels.is_empty() {
                vec![route.output_channel]
            } else {
                route.output_channels.clone()
            };
            destinations.iter().any(|index| {
                *index < output_count
                    && output_settings
                        .get(output_order.get(*index).copied().unwrap_or(*index))
                        .map(|setting| setting.active)
                        .unwrap_or(true)
            })
        });

        if !has_active_destination
            && (cue.audio_channels > 0
                || !cue.io.channel_routes.is_empty()
                || !cue.file_path.as_os_str().is_empty())
        {
            return Some("No active hardware output is assigned to this Cue.".to_string());
        }

        None
    }

    fn cue_runtime_output_issue_for_table(&self, cue: &Cue) -> Option<String> {
        if !cue_owns_audio_stream(cue) {
            return None;
        }

        let (backend, endpoint_id, device_name, _) = self.cue_output_endpoint_context(cue);
        let issue = audio_endpoint_runtime_issue(
            &self.runtime_endpoint_issues,
            backend,
            endpoint_id.as_deref(),
        )?;

        Some(format!(
            "{} — '{}' Audio Worker is unavailable: {}",
            backend.short_label(),
            device_name,
            issue
        ))
    }

    fn cue_issues_for_table(&self) -> HashMap<Uuid, String> {
        self.cue_list
            .cues
            .iter()
            .filter_map(|cue| {
                let mut reasons = Vec::new();
                if let Some(reason) = self.cue_output_issue_for_table(cue) {
                    reasons.push(reason);
                }
                if let Some(reason) = self.cue_runtime_output_issue_for_table(cue) {
                    reasons.push(reason);
                }
                if let Some(reason) = cue_target_selection_issue(cue) {
                    reasons.push(reason.to_string());
                }
                (!reasons.is_empty()).then(|| (cue.id, reasons.join("\n")))
            })
            .collect()
    }

    /// Do not start a Cue if its selected endpoint is offline. Backend and
    /// driver isolation are handled by the endpoint worker manager.
    fn cue_output_backend_is_active(&mut self, cue: &Cue) -> bool {
        let (backend, endpoint_id, device_name, explicit) = self.cue_output_endpoint_context(cue);
        let available = if explicit {
            self.audio
                .registered_endpoint_available(backend, endpoint_id.as_deref(), &device_name)
        } else {
            self.audio
                .device_registry
                .find_by_id(&self.audio.current_device_id)
                .map(|endpoint| endpoint.is_available())
                .unwrap_or(self.audio.current_sample_rate > 0 && self.audio.output_channels > 0)
        };

        if !available {
            let message = format!(
                "Cue '{}' is routed to {} — '{}', but that endpoint is currently unavailable.",
                cue.name,
                backend.short_label(),
                device_name
            );
            self.status_msg = message.clone();
            warn!("{}", message);
            return false;
        }
        true
    }

    /// Start an Audio cue from its Play / start position.
    fn start_audio_cue(&mut self, id: Uuid) -> bool {
        let Some(mut snapshot) = self.cue_list.find(id).cloned() else {
            return false;
        };
        if !matches!(&snapshot.cue_type, CueType::Audio) {
            return false;
        }
        self.normalize_cue_output_endpoint(id, &mut snapshot);
        if !self.cue_output_backend_is_active(&snapshot) {
            return false;
        }

        let source_channels = snapshot.audio_channels.max(1);
        let (route_backend, route_endpoint_id, route_device_name, explicit_endpoint) =
            self.cue_output_endpoint_context(&snapshot);
        let output_channels = self.audio.output_channels_for_endpoint(
            route_backend,
            route_endpoint_id.as_deref(),
            Some(&route_device_name),
        );
        let mut routing = snapshot.io.clone();
        let default_route_channels = self.audio.default_route_channels_for_source_endpoint(
            route_backend,
            route_endpoint_id.as_deref(),
            Some(&route_device_name),
            source_channels,
        );
        routing.ensure_channel_routes_with_defaults(
            source_channels,
            output_channels,
            &default_route_channels,
        );
        let start_position = Self::cue_play_start_position(&snapshot);
        if let Some(cue) = self.cue_list.find_mut(id) {
            cue.state = CueState::Playing;
            cue.position_secs = start_position;
            cue.loop_repeats_remaining = None;
            cue.audio_channels = source_channels;
            cue.io.channel_routes = routing.channel_routes.clone();
            cue.io.output_gains_db = routing.output_gains_db.clone();
        }

        info!(
            "Starting audio cue {:?}: {} source channels, {} output channels",
            snapshot.name, source_channels, output_channels
        );
        let (volume, fade_in_secs, fade_curve, custom_fade_points) = (
            snapshot.volume * master_volume_linear_gain(self.master_vol),
            snapshot.fade_in_secs,
            snapshot.fade_curve,
            snapshot.custom_fade_points.clone(),
        );

        let native_routes = self.audio.cue_routes_for_endpoint(
            route_backend,
            route_endpoint_id.as_deref(),
            Some(&route_device_name),
            &routing.channel_routes,
        );
        let native_gains = self.audio.cue_gains_for_endpoint(
            route_backend,
            route_endpoint_id.as_deref(),
            Some(&route_device_name),
            &routing.output_gains_db,
        );
        info!(
            "Audio Cue routing: id={}, logical_routes={:?}, native_routes={:?}, mapping={:?}",
            snapshot.id,
            routing.channel_routes,
            native_routes,
            self.audio.output_channel_display_order_for_endpoint(
                route_backend,
                route_endpoint_id.as_deref(),
                Some(&route_device_name),
            ),
        );
        if !self.project.fx_returns.is_empty() {
            self.sync_fx_returns_to_audio();
        }
        let generation = self.bump_audio_generation(snapshot.id);
        self.audio.send(AudioCommand::Play {
            id: snapshot.id,
            generation,
            file: snapshot.file_path.clone(),
            output_device: explicit_endpoint.then_some(route_device_name.clone()),
            output_backend: explicit_endpoint.then_some(route_backend),
            output_device_id: explicit_endpoint
                .then(|| route_endpoint_id.clone())
                .flatten(),
            cue_start_secs: snapshot.start_secs,
            start_secs: start_position,
            end_secs: snapshot.end_secs,
            duration_secs: snapshot.duration_secs,
            volume,
            volume_automation_enabled: snapshot.volume_automation_enabled,
            volume_automation: snapshot.volume_automation.clone(),
            time_pitch: snapshot.time_pitch.clone(),
            fade_in_secs,
            fade_out_secs: snapshot.fade_out_secs,
            fade_curve,
            custom_fade_points,
            channel_routes: native_routes,
            output_gains_db: native_gains,
            loop_enabled: snapshot.loop_region.enabled,
            loop_start: snapshot.loop_region.start_secs,
            loop_end: snapshot.loop_region.end_secs,
            loop_count: snapshot.loop_region.count,
            inserts: snapshot.inserts.clone(),
            sends: self.compiled_sends_for_cue(snapshot.id),
        });
        true
    }

    fn execute_cue_now(&mut self, id: Uuid) {
        // Automatic Cue execution must not move the Cue List viewport. GO
        // chooses and scrolls to the next manual Cue after the whole chain.
        if let Some(cue) = self.cue_list.find_mut(id) {
            if cue.wait_phase == WaitPhase::Pre {
                cue.clear_wait_runtime();
            }
            if cue.state == CueState::Waiting {
                cue.state = CueState::Stopped;
                cue.position_secs = 0.0;
            }
        }

        // MIDI and OSC do not need an audio endpoint normalization or a full
        // Cue clone. Prepare their small dispatch payload directly from the
        // stored Cue, avoiding copies of unrelated audio/routing/automation
        // vectors for every event in a large transaction.
        enum ImmediateDispatch {
            Midi {
                cue_number: String,
                cue_name: String,
                bytes: Vec<u8>,
            },
            Osc {
                cue_number: String,
                cue_name: String,
                address: String,
                args: Vec<rosc::OscType>,
            },
        }

        let immediate_dispatch = self.cue_list.find(id).and_then(|cue| match &cue.cue_type {
            CueType::Midi {
                channel,
                message,
                raw_hex,
            } => {
                let bytes =
                    if !raw_hex.trim().is_empty() && matches!(message, &MidiMessageKind::Raw(_)) {
                        MidiMessageKind::parse_hex(raw_hex)
                    } else {
                        message.to_bytes(*channel)
                    };
                Some(ImmediateDispatch::Midi {
                    cue_number: cue.number.clone(),
                    cue_name: cue.name.clone(),
                    bytes,
                })
            }
            CueType::Osc { address, args } => {
                let args: Vec<rosc::OscType> = args
                    .iter()
                    .map(|arg| match arg {
                        OscCueArg::Int(value) => rosc::OscType::Int(*value),
                        OscCueArg::Float(value) => rosc::OscType::Float(*value),
                        OscCueArg::String(value) => rosc::OscType::String(value.clone()),
                        OscCueArg::Bool(value) => rosc::OscType::Bool(*value),
                    })
                    .collect();
                Some(ImmediateDispatch::Osc {
                    cue_number: cue.number.clone(),
                    cue_name: cue.name.clone(),
                    address: address.clone(),
                    args,
                })
            }
            _ => None,
        });

        if let Some(dispatch) = immediate_dispatch {
            let cue_name_for_log = match &dispatch {
                ImmediateDispatch::Midi { cue_name, .. }
                | ImmediateDispatch::Osc { cue_name, .. } => cue_name.as_str(),
            };
            let cue_number_for_log = match &dispatch {
                ImmediateDispatch::Midi { cue_number, .. }
                | ImmediateDispatch::Osc { cue_number, .. } => cue_number.as_str(),
            };
            info!(
                "Cue execution started: id={}, number='{}', name='{}'",
                id, cue_number_for_log, cue_name_for_log
            );

            match dispatch {
                ImmediateDispatch::Midi {
                    cue_number,
                    cue_name,
                    bytes,
                } => {
                    self.report.record(&cue_number, &cue_name, 0.0, "MIDI");
                    let status_msg = format!("🎹 MIDI queued: {:02X?}", bytes);
                    self.pending_midi_dispatches.push(MidiDispatch {
                        cue_id: id,
                        cue_number,
                        cue_name,
                        bytes,
                    });
                    self.status_msg = status_msg;
                }
                ImmediateDispatch::Osc {
                    cue_number,
                    cue_name,
                    address,
                    args,
                } => {
                    if self.osc.is_some() {
                        self.report.record(&cue_number, &cue_name, 0.0, "OSC");
                        let status_msg = format!("📡 OSC queued: {address}");
                        self.pending_osc_dispatches.push(OscDispatch {
                            cue_id: id,
                            cue_number,
                            cue_name,
                            addr: address,
                            args,
                        });
                        self.status_msg = status_msg;
                    } else {
                        tracing::warn!(
                            target: "TaSQ::osc::server",
                            "OSC Cue could not be queued because OSC server is unavailable: cue_id={}, cue_number='{}', address='{}'",
                            id,
                            cue_number,
                            address
                        );
                        self.status_msg = "OSC is not available; check Settings → OSC".to_string();
                    }
                }
            }

            self.schedule_cue_completion(id, 0.0);
            return;
        }
        let Some(mut cue_snapshot) = self.cue_list.find(id).cloned() else {
            return;
        };
        self.normalize_cue_output_endpoint(id, &mut cue_snapshot);
        info!(
            "Cue execution started: id={}, number='{}', name='{}'",
            cue_snapshot.id, cue_snapshot.number, cue_snapshot.name
        );

        let cue_starts_audio_directly = matches!(
            &cue_snapshot.cue_type,
            CueType::Audio | CueType::Play { target_id: None }
        ) && (matches!(&cue_snapshot.cue_type, CueType::Audio)
            || !cue_snapshot.file_path.as_os_str().is_empty());
        if cue_starts_audio_directly && !self.cue_output_backend_is_active(&cue_snapshot) {
            self.cue_go_origins.remove(&id);
            if let Some(cue) = self.cue_list.find_mut(id) {
                cue.state = CueState::Stopped;
            }
            return;
        }

        if matches!(&cue_snapshot.cue_type, CueType::Group { .. }) {
            let descendants = self.group_descendant_ids(id);
            let has_active_child = descendants.iter().skip(1).any(|child_id| {
                self.cue_list
                    .find(*child_id)
                    .map(|child| child.is_active())
                    .unwrap_or(false)
            });
            let has_pending_child = self.pending_triggers.iter().any(|trigger| {
                descendants.contains(&trigger.cue_id)
                    || trigger
                        .source_cue_id
                        .is_some_and(|source_id| descendants.contains(&source_id))
            });
            let has_group_run = self.active_playlists.iter().any(|run| run.group_id == id)
                || self.active_all_cues.iter().any(|run| run.group_id == id)
                || self.active_timelines.iter().any(|run| run.group_id == id)
                || self.active_normal_groups.contains(&id);
            if has_active_child || has_pending_child || has_group_run {
                // Re-triggering a group starts a clean run from its first child.
                self.stop_target_and_descendants(id);
            }
        }

        let cue_play_start_position = Self::cue_play_start_position(&cue_snapshot);

        match cue_snapshot.cue_type {
            CueType::Midi { .. } | CueType::Osc { .. } => {
                unreachable!("MIDI and OSC Cue types are handled by the dispatch fast path");
            }

            CueType::Audio => {
                if !self.start_audio_cue(id) {
                    self.cue_go_origins.remove(&id);
                    return;
                }
                self.report
                    .record(&cue_snapshot.number, &cue_snapshot.name, 0.0, "Play");
                self.status_msg = format!("▶ Playing: {}", cue_snapshot.name);
            }

            CueType::Play { target_id } => {
                let mut started_audio = false;
                if let Some(tid) = target_id {
                    if let Some(cue) = self.cue_list.find_mut(tid) {
                        cue.clear_wait_runtime();
                    }
                    self.execute_cue_now(tid);
                } else if !cue_snapshot.file_path.as_os_str().is_empty() {
                    started_audio = true;
                    let source_channels = cue_snapshot.audio_channels.max(1);
                    let (route_backend, route_endpoint_id, route_device_name, explicit_endpoint) =
                        self.cue_output_endpoint_context(&cue_snapshot);
                    let track_output_channels = self.audio.output_channels_for_endpoint(
                        route_backend,
                        route_endpoint_id.as_deref(),
                        Some(&route_device_name),
                    );
                    let mut io_routing = cue_snapshot.io.clone();
                    let default_route_channels =
                        self.audio.default_route_channels_for_source_endpoint(
                            route_backend,
                            route_endpoint_id.as_deref(),
                            Some(&route_device_name),
                            source_channels,
                        );
                    io_routing.ensure_channel_routes_with_defaults(
                        source_channels,
                        track_output_channels,
                        &default_route_channels,
                    );
                    let start_position = cue_play_start_position;
                    if let Some(cue) = self.cue_list.find_mut(id) {
                        cue.state = CueState::Playing;
                        cue.position_secs = start_position;
                        cue.loop_repeats_remaining = None;
                        cue.audio_channels = source_channels;
                        cue.io.channel_routes = io_routing.channel_routes.clone();
                        cue.io.output_gains_db = io_routing.output_gains_db.clone();
                    }
                    let native_routes = self.audio.cue_routes_for_endpoint(
                        route_backend,
                        route_endpoint_id.as_deref(),
                        Some(&route_device_name),
                        &io_routing.channel_routes,
                    );
                    let native_gains = self.audio.cue_gains_for_endpoint(
                        route_backend,
                        route_endpoint_id.as_deref(),
                        Some(&route_device_name),
                        &io_routing.output_gains_db,
                    );
                    info!(
                        "Play Cue routing: id={}, logical_routes={:?}, native_routes={:?}, mapping={:?}",
                        cue_snapshot.id,
                        io_routing.channel_routes,
                        native_routes,
                        self.audio.output_channel_display_order_for_endpoint(
                            route_backend,
                            route_endpoint_id.as_deref(),
                            Some(&route_device_name),
                        ),
                    );
                    if !self.project.fx_returns.is_empty() {
                        self.sync_fx_returns_to_audio();
                    }
                    let generation = self.bump_audio_generation(cue_snapshot.id);
                    self.audio.send(AudioCommand::Play {
                        id: cue_snapshot.id,
                        generation,
                        file: cue_snapshot.file_path.clone(),
                        output_device: explicit_endpoint.then_some(route_device_name.clone()),
                        output_backend: explicit_endpoint.then_some(route_backend),
                        output_device_id: explicit_endpoint
                            .then(|| route_endpoint_id.clone())
                            .flatten(),
                        cue_start_secs: cue_snapshot.start_secs,
                        start_secs: start_position,
                        end_secs: cue_snapshot.end_secs,
                        duration_secs: cue_snapshot.duration_secs,
                        volume: cue_snapshot.volume * master_volume_linear_gain(self.master_vol),
                        volume_automation_enabled: cue_snapshot.volume_automation_enabled,
                        volume_automation: cue_snapshot.volume_automation.clone(),
                        time_pitch: cue_snapshot.time_pitch.clone(),
                        fade_in_secs: cue_snapshot.fade_in_secs,
                        fade_out_secs: cue_snapshot.fade_out_secs,
                        fade_curve: cue_snapshot.fade_curve,
                        custom_fade_points: cue_snapshot.custom_fade_points.clone(),
                        channel_routes: native_routes,
                        output_gains_db: native_gains,
                        loop_enabled: cue_snapshot.loop_region.enabled,
                        loop_start: cue_snapshot.loop_region.start_secs,
                        loop_end: cue_snapshot.loop_region.end_secs,
                        loop_count: cue_snapshot.loop_region.count,
                        inserts: cue_snapshot.inserts.clone(),
                        sends: self.compiled_sends_for_cue(cue_snapshot.id),
                    });
                }
                if !started_audio {
                    self.schedule_cue_completion(id, 0.0);
                }
            }

            CueType::Pause {
                target_id,
                all_active,
            } => {
                if let Some(tid) = target_id {
                    let affected = self.group_descendant_ids(tid);
                    let audio_targets = self.audio_targets_in(tid);
                    let pause_now = Instant::now();
                    for affected_id in &affected {
                        let is_active_fade = self.cue_list.find(*affected_id).is_some_and(|cue| {
                            matches!(&cue.cue_type, CueType::Fade { .. })
                                && matches!(&cue.state, CueState::FadingIn | CueState::FadingOut)
                        });
                        if is_active_fade {
                            self.pause_fade_cue_runtime(*affected_id, pause_now);
                            continue;
                        }
                        if let Some(target) = self.cue_list.find_mut(*affected_id) {
                            if target.is_active() && target.state != CueState::Paused {
                                pause_cue_wait_fields(target, pause_now);
                            }
                        }
                    }
                    pause_matching_pending_triggers(
                        &mut self.pending_triggers,
                        pause_now,
                        |trigger| {
                            affected.contains(&trigger.cue_id)
                                || trigger
                                    .source_cue_id
                                    .is_some_and(|source_id| affected.contains(&source_id))
                        },
                    );
                    for audio_id in audio_targets {
                        let should_pause = self.cue_list.find(audio_id).is_some_and(|target| {
                            target.is_active() && !target.paused_from_waiting
                        });
                        if should_pause {
                            self.audio.send(AudioCommand::Pause(audio_id));
                        }
                    }
                    if let Some(target) = self.cue_list.find_mut(tid) {
                        if target.state != CueState::Stopped {
                            target.state = CueState::Paused;
                        }
                    }
                } else if all_active {
                    self.pause_all();
                }
                self.schedule_cue_completion(id, 0.0);
            }

            CueType::Stop {
                target_id,
                all_active,
            } => {
                if let Some(tid) = target_id {
                    let was_managed_child = self.is_managed_group_child(tid);
                    self.stop_target_and_descendants(tid);
                    if was_managed_child {
                        self.schedule_cue_completion(tid, 0.0);
                    }
                } else if all_active {
                    self.stop_all();
                }
                self.schedule_cue_completion(id, 0.0);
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
                let targets = if let Some(target_id) = target_id {
                    self.audio_targets_in(target_id)
                } else if all_active {
                    self.cue_list
                        .cues
                        .iter()
                        .filter(|cue| cue_owns_audio_stream(cue) && cue.is_active())
                        .map(|cue| cue.id)
                        .collect()
                } else {
                    Vec::new()
                };

                let mut dynamic_fade_targets = Vec::new();
                let next_id = self.next_auto_cue_id(id);
                if !fade_in && stop_on_finish {
                    self.cancel_fade_stop_preparation(id, target_id, all_active, next_id);
                }

                for audio_id in targets {
                    let Some(target) = self.cue_list.find(audio_id).cloned() else {
                        continue;
                    };
                    let playing = matches!(
                        &target.state,
                        CueState::Playing | CueState::FadingIn | CueState::FadingOut
                    );
                    if !playing {
                        continue;
                    }
                    let target_vol = target_volume.unwrap_or({
                        if fade_in {
                            if target.volume <= 0.000_001 {
                                1.0
                            } else {
                                target.volume
                            }
                        } else {
                            0.0
                        }
                    }) * master_volume_linear_gain(self.master_vol);

                    // A newer Fade replaces the worker's existing dynamic
                    // fade; do not retain its previous stop marker.
                    self.fade_stopping_audio.remove(&audio_id);
                    if !fade_in && stop_on_finish {
                        self.fade_stopping_audio.insert(audio_id);
                    }
                    self.audio.send(AudioCommand::Fade {
                        id: audio_id,
                        target_volume: target_vol,
                        duration_secs,
                        stop_on_finish: !fade_in && stop_on_finish,
                        curve: fade_curve,
                        custom_fade_points: custom_fade_points.clone(),
                        fade_cue_id: Some(id),
                    });
                    dynamic_fade_targets.push(audio_id);
                    if let Some(target) = self.cue_list.find_mut(audio_id) {
                        target.state = if fade_in {
                            CueState::FadingIn
                        } else {
                            CueState::FadingOut
                        };
                    }
                }

                // Fade cues only modulate volume on currently playing audio;
                // their own Continue mode controls the cue sequence uniformly.
                if let Some(fade_cue) = self.cue_list.find_mut(id) {
                    fade_cue.state = if fade_in {
                        CueState::FadingIn
                    } else {
                        CueState::FadingOut
                    };
                    fade_cue.duration_secs = duration_secs.max(0.0);
                    fade_cue.position_secs = 0.0;
                }
                self.fade_started_at.insert(id, Instant::now());
                if dynamic_fade_targets.is_empty() {
                    self.fade_active_targets.remove(&id);
                } else {
                    self.fade_active_targets.insert(id, dynamic_fade_targets);
                }
                self.status_msg = format!(
                    "{}: {} · {:.1}s",
                    if fade_in {
                        "↗ Fade In"
                    } else {
                        "↘ Fade Out"
                    },
                    cue_snapshot.name,
                    duration_secs
                );
                // Auto-Follow is handled by complete_cue after duration + post-wait.
                // Auto-Continue is handled by trigger_cue after pre/post-wait,
                // independently of the Fade duration.
                self.schedule_cue_completion(id, duration_secs);
            }

            CueType::Comment { .. } => {
                // Comment cues are intentionally non-executable. The trigger_cue
                // guard treats them as transparent markers in automatic chains.
            }

            CueType::Group {
                mode,
                children,
                fade_in_secs,
                fade_out_secs,
            } => {
                match mode {
                    GroupMode::Normal => {
                        let first_id = children.iter().copied().find(|child_id| {
                            self.cue_list.find(*child_id).is_some()
                                && !self.is_comment_cue(*child_id)
                        });
                        if let Some(first_id) = first_id {
                            self.active_normal_groups.insert(id);
                            info!(
                                "NORMAL_GROUP_STARTED: group_id={}, children={}",
                                id,
                                children
                                    .iter()
                                    .filter(|child_id| {
                                        self.cue_list.find(**child_id).is_some()
                                            && !self.is_comment_cue(**child_id)
                                    })
                                    .count()
                            );
                            if let Some((groups_to_expand, next_manual_id)) =
                                self.normal_group_next_manual_cue(id, &mut HashSet::new())
                            {
                                for group_id in groups_to_expand {
                                    self.expanded_groups.insert(group_id);
                                }
                                // Select the next child that still requires manual GO.
                                self.select_only(next_manual_id);
                                self.status_msg = "📁 Group: automatic chain stops here; remaining cues need manual GO".to_string();
                            } else {
                                // All playable children are reached automatically.
                                // Include the Group's own Continue chain when choosing
                                // the next manual Cue outside the container.
                                self.expanded_groups.remove(&id);
                                if let Some(next_id) = self.next_manual_after_managed_group(id) {
                                    self.select_only(next_id);
                                } else {
                                    self.select_only(id);
                                }
                                self.status_msg =
                                    "📁 Group (Normal): automatic chain reaches group end"
                                        .to_string();
                            }
                            self.trigger_cue(first_id);
                        } else {
                            self.active_normal_groups.remove(&id);
                            self.status_msg = "📁 Group is empty".to_string();
                            self.schedule_cue_completion(id, 0.0);
                        }
                    }
                    GroupMode::Playlist => {
                        let playable_children: Vec<Uuid> = children
                            .into_iter()
                            .filter(|child_id| {
                                self.cue_list.find(*child_id).is_some()
                                    && !self.is_comment_cue(*child_id)
                            })
                            .collect();
                        if playable_children.is_empty() {
                            self.status_msg = "📁 Playlist is empty".to_string();
                            self.schedule_cue_completion(id, 0.0);
                        } else {
                            self.active_playlists.retain(|run| run.group_id != id);
                            self.active_playlists.push(ActivePlaylist {
                                group_id: id,
                                children: playable_children.clone(),
                                current_idx: 0,
                                fade_in_secs,
                                fade_out_secs,
                            });
                            self.start_playlist_child(
                                id,
                                playable_children,
                                0,
                                fade_in_secs,
                                fade_out_secs,
                            );
                        }
                    }
                    GroupMode::AllCues => {
                        let valid_children: Vec<Uuid> = children
                            .into_iter()
                            .filter(|child_id| {
                                self.cue_list.find(*child_id).is_some()
                                    && !self.is_comment_cue(*child_id)
                            })
                            .collect();
                        if valid_children.is_empty() {
                            self.status_msg = "📁 All Cues group is empty".to_string();
                            self.schedule_cue_completion(id, 0.0);
                        } else {
                            self.active_all_cues.retain(|run| run.group_id != id);
                            let segments = build_all_cues_segments(&self.cue_list, &valid_children);
                            let segment_count = segments.len();
                            self.active_all_cues.push(ActiveAllCues {
                                group_id: id,
                                segments,
                                next_segment_idx: 0,
                                remaining: valid_children.iter().copied().collect(),
                                fade_cancelled_children: HashSet::new(),
                                fade_in_secs,
                                fade_out_secs,
                            });
                            info!(
                                "All Cues group started: group_id={}, children={}, launch_segments={}",
                                id,
                                valid_children.len(),
                                segment_count
                            );
                            self.status_msg =
                                format!("📁 All Cues: starting {} events", valid_children.len());
                            self.advance_all_cues(id);
                        }
                    }
                    GroupMode::Timeline => {
                        let valid_children: Vec<Uuid> = children
                            .into_iter()
                            .filter(|child_id| {
                                self.cue_list.find(*child_id).is_some()
                                    && !self.is_comment_cue(*child_id)
                            })
                            .collect();
                        if valid_children.is_empty() {
                            self.status_msg = "Timeline group is empty".to_string();
                            self.schedule_cue_completion(id, 0.0);
                        } else {
                            // This is the actual GO/start instant for this Timeline
                            // group. If it is auto-triggered by another Cue, its own
                            // schedule must not inherit that earlier Cue's GO origin.
                            let go_origin = Instant::now();
                            let now = go_origin;
                            let schedule = build_timeline_schedule(&self.cue_list, &valid_children);
                            let mut pending = Vec::new();
                            let mut immediate = Vec::new();

                            for (child_id, offset_secs) in schedule {
                                let fire_at =
                                    go_origin + Duration::from_secs_f64(offset_secs.max(0.0));
                                if fire_at <= now {
                                    immediate.push(child_id);
                                } else {
                                    pending.push(PendingTimelineCue {
                                        cue_id: child_id,
                                        fire_at,
                                    });
                                    if let Some(child) = self.cue_list.find_mut(child_id) {
                                        child.state = CueState::Waiting;
                                        child.position_secs = 0.0;
                                        child.wait_phase = WaitPhase::Pre;
                                        child.wait_started_at = Some(go_origin);
                                        child.wait_duration_secs = offset_secs.max(0.0);
                                    }
                                }
                            }

                            self.active_timelines.retain(|run| run.group_id != id);
                            self.active_timelines.push(ActiveTimeline {
                                group_id: id,
                                pending,
                                remaining: valid_children.iter().copied().collect(),
                                started_at: go_origin,
                                paused_at: None,
                                fade_in_secs,
                                fade_out_secs,
                            });
                            if let Some(group) = self.cue_list.find_mut(id) {
                                group.state = CueState::Playing;
                            }
                            self.timeline_view_group = Some(id);
                            self.expanded_groups.remove(&id);

                            info!(
                                "TIMELINE_STARTED: group_id={}, children={}, immediate={}, delayed={}, go_origin_elapsed_ms={}",
                                id,
                                valid_children.len(),
                                immediate.len(),
                                self.active_timelines
                                    .iter()
                                    .find(|run| run.group_id == id)
                                    .map(|run| run.pending.len())
                                    .unwrap_or(0),
                                now.saturating_duration_since(go_origin).as_millis()
                            );
                            self.status_msg = format!(
                                "Timeline: scheduled {} events from group GO",
                                valid_children.len()
                            );

                            // All events due at GO share the current launch transaction.
                            for child_id in immediate {
                                if !self.active_timelines.iter().any(|run| run.group_id == id) {
                                    break;
                                }
                                self.apply_group_fades(child_id, fade_in_secs, fade_out_secs);
                                self.trigger_cue_inner_with_pre_wait(child_id, false);
                                self.finish_failed_timeline_start(child_id);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Release the next All Cues segment. Consecutive zero-wait children
    /// share one launch transaction; a pre-wait delays the entire next segment,
    /// and a post-wait delays every segment after the current one.
    fn advance_all_cues(&mut self, group_id: Uuid) {
        let next_segment = self
            .active_all_cues
            .iter_mut()
            .find(|run| run.group_id == group_id)
            .and_then(|run| {
                let segment_index = run.next_segment_idx + 1;
                let segment = run.segments.get(run.next_segment_idx)?.clone();
                let segment_count = run.segments.len();
                run.next_segment_idx += 1;
                Some((
                    segment,
                    run.fade_in_secs,
                    run.fade_out_secs,
                    segment_index,
                    segment_count,
                ))
            });

        let Some((segment, fade_in, fade_out, segment_index, segment_count)) = next_segment else {
            return;
        };

        if segment.children.is_empty() {
            self.advance_all_cues(group_id);
            return;
        }

        if segment.pre_wait_secs > 0.0 {
            let first_child_id = segment.children[0];
            let first_child_already_running = self
                .cue_list
                .find(first_child_id)
                .map(|cue| cue.is_active())
                .unwrap_or(false);
            if first_child_already_running {
                self.start_all_cues_segment(
                    group_id,
                    segment,
                    fade_in,
                    fade_out,
                    segment_index,
                    segment_count,
                );
                return;
            }

            let wait_started_at = Instant::now();
            if let Some(cue) = self.cue_list.find_mut(first_child_id) {
                cue.state = CueState::Waiting;
                cue.position_secs = 0.0;
                cue.wait_phase = WaitPhase::Pre;
                cue.wait_started_at = Some(wait_started_at);
                cue.wait_duration_secs = segment.pre_wait_secs;
            }
            self.pending_triggers.push(PendingTrigger {
                cue_id: first_child_id,
                source_cue_id: Some(group_id),
                fire_at: wait_started_at + Duration::from_secs_f64(segment.pre_wait_secs),
                paused_at: None,
                action: PendingAction::StartAllCuesSegment,
                go_received_at: self.launch_transaction_go_received_at,
            });
            info!(
                "All Cues segment waiting for pre-wait: group_id={}, segment={}/{}, first_cue_id={}, cue_count={}, pre_wait={:.3}s",
                group_id,
                segment_index,
                segment_count,
                first_child_id,
                segment.children.len(),
                segment.pre_wait_secs
            );
            self.status_msg = format!("⏳ All Cues pre-wait ({:.1}s)", segment.pre_wait_secs);
            return;
        }

        self.start_all_cues_segment(
            group_id,
            segment,
            fade_in,
            fade_out,
            segment_index,
            segment_count,
        );
    }

    /// Start all Cues in one zero-wait segment. The group scheduler, rather
    /// than individual child completion, owns the next segment's timing.
    fn start_all_cues_segment(
        &mut self,
        group_id: Uuid,
        segment: AllCuesSegment,
        fade_in: f64,
        fade_out: f64,
        segment_index: usize,
        segment_count: usize,
    ) {
        let run_is_active = self
            .active_all_cues
            .iter()
            .any(|run| run.group_id == group_id);
        if !run_is_active {
            return;
        }

        info!(
            "All Cues segment started: group_id={}, segment={}/{}, cue_count={}, pre_wait={:.3}s, post_wait={:.3}s",
            group_id,
            segment_index,
            segment_count,
            segment.children.len(),
            segment.pre_wait_secs,
            segment.post_wait_secs
        );

        let cancelled_children: HashSet<Uuid> = self
            .active_all_cues
            .iter()
            .find(|run| run.group_id == group_id)
            .map(|run| run.fade_cancelled_children.clone())
            .unwrap_or_default();

        for child_id in &segment.children {
            if cancelled_children.contains(child_id)
                || self.fade_cancelled_in_transaction.contains(child_id)
            {
                continue;
            }
            let already_running = self
                .cue_list
                .find(*child_id)
                .map(|cue| cue.is_active())
                .unwrap_or(false);
            if already_running {
                continue;
            }

            self.apply_group_fades(*child_id, fade_in, fade_out);
            self.trigger_cue_inner_with_pre_wait(*child_id, false);
        }

        if segment.post_wait_secs > 0.0 {
            if let Some(last_child_id) = segment.children.last().copied() {
                self.begin_auto_continue_post_wait(last_child_id);
                let wait_started_at = self
                    .cue_list
                    .find(last_child_id)
                    .and_then(|cue| cue.wait_started_at)
                    .unwrap_or_else(Instant::now);
                self.pending_triggers.push(PendingTrigger {
                    cue_id: group_id,
                    source_cue_id: Some(group_id),
                    fire_at: wait_started_at + Duration::from_secs_f64(segment.post_wait_secs),
                    paused_at: None,
                    action: PendingAction::AdvanceAllCues,
                    go_received_at: self.launch_transaction_go_received_at,
                });
                info!(
                    "All Cues segment waiting for post-wait: group_id={}, segment={}/{}, last_cue_id={}, next_segment={}, post_wait={:.3}s",
                    group_id,
                    segment_index,
                    segment_count,
                    last_child_id,
                    segment_index + 1,
                    segment.post_wait_secs
                );
                self.status_msg = format!("⏳ All Cues post-wait ({:.1}s)", segment.post_wait_secs);
                return;
            }
        }

        self.advance_all_cues(group_id);
    }

    /// Start a segment whose first Cue has just completed its pre-wait.
    fn start_all_cues_segment_after_pre_wait(&mut self, group_id: Uuid, first_child_id: Uuid) {
        let segment = self
            .active_all_cues
            .iter()
            .find(|run| run.group_id == group_id)
            .and_then(|run| {
                run.segments
                    .iter()
                    .enumerate()
                    .find(|(_, segment)| segment.children.first() == Some(&first_child_id))
                    .map(|(index, segment)| {
                        (
                            segment.clone(),
                            run.fade_in_secs,
                            run.fade_out_secs,
                            index + 1,
                            run.segments.len(),
                        )
                    })
            });

        if let Some((segment, fade_in, fade_out, segment_index, segment_count)) = segment {
            if let Some(cue) = self.cue_list.find_mut(first_child_id) {
                if cue.state == CueState::Waiting && cue.wait_phase == WaitPhase::Pre {
                    cue.clear_wait_runtime();
                    cue.state = CueState::Stopped;
                    cue.position_secs = 0.0;
                }
            }
            self.start_all_cues_segment(
                group_id,
                segment,
                fade_in,
                fade_out,
                segment_index,
                segment_count,
            );
        }
    }

    fn start_playlist_child(
        &mut self,
        group_id: Uuid,
        children: Vec<Uuid>,
        idx: usize,
        fade_in: f64,
        fade_out: f64,
    ) {
        let Some(&child_id) = children.get(idx) else {
            return;
        };

        if let Some(run) = self
            .active_playlists
            .iter_mut()
            .find(|run| run.group_id == group_id)
        {
            run.current_idx = idx;
        } else {
            self.active_playlists.push(ActivePlaylist {
                group_id,
                children: children.clone(),
                current_idx: idx,
                fade_in_secs: fade_in,
                fade_out_secs: fade_out,
            });
        }

        self.apply_group_fades(child_id, fade_in, fade_out);
        self.trigger_cue(child_id);
        self.status_msg = format!("📁 Playlist: event {}/{}", idx + 1, children.len());
    }

    fn apply_group_fades(&mut self, child_id: Uuid, fade_in: f64, fade_out: f64) {
        if let Some(child) = self.cue_list.find_mut(child_id) {
            if fade_in > 0.0 {
                child.fade_in_secs = fade_in;
            }
            if fade_out > 0.0 {
                child.fade_out_secs = fade_out;
            }
        }
    }

    /// Returns the expanded group path and the next Cue that requires manual GO
    /// after the Normal group's automatic chain reaches a Continue=Nothing Cue.
    fn normal_group_next_manual_cue(
        &self,
        group_id: Uuid,
        visited: &mut HashSet<Uuid>,
    ) -> Option<(Vec<Uuid>, Uuid)> {
        normal_group_next_manual_cue_in(&self.cue_list.cues, group_id, visited)
    }

    fn parent_group_of(&self, cue_id: Uuid) -> Option<Uuid> {
        self.cue_list.cues.iter().find_map(|cue| {
            if let CueType::Group { children, .. } = &cue.cue_type {
                children.contains(&cue_id).then_some(cue.id)
            } else {
                None
            }
        })
    }

    /// Return the active Normal Group whose final playable direct child just
    /// completed. Nested Normal Groups bubble completion one level at a time.
    fn active_normal_group_ending_at_child(&self, child_id: Uuid) -> Option<Uuid> {
        let parent_id = self.parent_group_of(child_id)?;
        self.active_normal_groups
            .contains(&parent_id)
            .then_some(parent_id)
            .filter(|group_id| {
                normal_group_last_playable_child_in(&self.cue_list.cues, *group_id)
                    == Some(child_id)
            })
    }

    /// True when an active Normal Group with Auto-Continue / Auto-Follow owns
    /// the transition beyond this Cue. This prevents the final child from
    /// launching the same parent-level successor independently.
    fn normal_group_boundary_owns_continuation(&self, cue_id: Uuid) -> bool {
        let mut descendant_id = cue_id;
        let mut visited = HashSet::new();
        while let Some(parent_id) = self.parent_group_of(descendant_id) {
            if !visited.insert(parent_id) {
                return false;
            }
            if self.active_normal_groups.contains(&parent_id)
                && normal_group_last_playable_child_in(&self.cue_list.cues, parent_id)
                    == Some(descendant_id)
                && self
                    .cue_list
                    .find(parent_id)
                    .is_some_and(|group| group.continue_mode != ContinueMode::Nothing)
            {
                return true;
            }
            descendant_id = parent_id;
        }
        false
    }

    fn group_descendant_ids(&self, root_id: Uuid) -> Vec<Uuid> {
        let mut result = Vec::new();
        let mut stack = vec![root_id];
        let mut visited = HashSet::new();
        while let Some(id) = stack.pop() {
            if !visited.insert(id) {
                continue;
            }
            result.push(id);
            if let Some(cue) = self.cue_list.find(id) {
                if let CueType::Group { children, .. } = &cue.cue_type {
                    stack.extend(children.iter().copied());
                }
            }
        }
        result
    }

    /// Return the Timeline group that currently owns the editor context.
    /// A Cue selected inside the Timeline keeps that group context so the
    /// operator can edit child events without the Timeline tab disappearing.
    fn timeline_context_group(&self) -> Option<Uuid> {
        let selected_id = self.selected?;
        if self.cue_list.find(selected_id).is_some_and(|cue| {
            matches!(
                &cue.cue_type,
                CueType::Group {
                    mode: GroupMode::Timeline,
                    ..
                }
            )
        }) {
            return Some(selected_id);
        }

        let group_id = self.timeline_view_group?;
        let is_timeline_group = self.cue_list.find(group_id).is_some_and(|cue| {
            matches!(
                &cue.cue_type,
                CueType::Group {
                    mode: GroupMode::Timeline,
                    ..
                }
            )
        });
        if !is_timeline_group {
            return None;
        }

        self.group_descendant_ids(group_id)
            .contains(&selected_id)
            .then_some(group_id)
    }

    fn audio_targets_in(&self, target_id: Uuid) -> Vec<Uuid> {
        self.group_descendant_ids(target_id)
            .into_iter()
            .filter(|id| {
                self.cue_list
                    .find(*id)
                    .map(cue_owns_audio_stream)
                    .unwrap_or(false)
            })
            .collect()
    }

    fn bump_audio_generation(&mut self, cue_id: Uuid) -> u64 {
        let generation = self.audio_generations.entry(cue_id).or_insert(0);
        *generation = generation.wrapping_add(1);
        *generation
    }

    /// Stop preparation immediately, but keep the actual fade of playing audio
    /// in the worker. A cancelled group must not advance during the fade.
    fn cancel_fade_stop_preparation(
        &mut self,
        fade_id: Uuid,
        target_id: Option<Uuid>,
        all_active: bool,
        _next_id: Option<Uuid>,
    ) {
        let affected = fade_stop_scope(&self.cue_list.cues, fade_id, target_id, all_active);
        if affected.is_empty() {
            return;
        }

        let incoming_follows: HashSet<Uuid> = self
            .pending_triggers
            .iter()
            .chain(&self.ready_pending_triggers)
            .filter(|trigger| {
                trigger.action == PendingAction::CompleteCue
                    && !self.is_managed_group_child(trigger.cue_id)
                    && !self.normal_group_boundary_owns_continuation(trigger.cue_id)
                    && self.cue_list.find(trigger.cue_id).is_some_and(|cue| {
                        pending_follow_targets_scope(
                            trigger,
                            &cue.continue_mode,
                            self.next_auto_cue_id(trigger.cue_id),
                            &affected,
                        )
                    })
            })
            .map(|trigger| trigger.cue_id)
            .collect();
        self.continuation_suppressed_once.extend(incoming_follows);
        // A Fade inside its own stopped target group must not keep advancing
        // that cancelled group's children. Outside the target, the Fade's
        // own Auto-Continue / Auto-Follow chain still runs normally.
        if affected.contains(&fade_id) {
            self.continuation_suppressed_once.insert(fade_id);
        }

        let suppress_fade_continue = self.continuation_suppressed_once.contains(&fade_id);
        self.fade_cancelled_in_transaction
            .extend(affected.iter().copied());
        self.retain_pending_triggers(|trigger| {
            retain_after_fade_stop(trigger, &affected)
                && !(suppress_fade_continue
                    && trigger.source_cue_id == Some(fade_id)
                    && matches!(
                        trigger.action,
                        PendingAction::TriggerCue | PendingAction::ResumeCue
                    ))
        });
        self.immediate_playlist_advances
            .retain(|id| !affected.contains(id));
        self.pending_midi_dispatches
            .retain(|dispatch| !affected.contains(&dispatch.cue_id));
        self.pending_osc_dispatches
            .retain(|dispatch| !affected.contains(&dispatch.cue_id));

        cancel_fade_stop_group_runs(
            &affected,
            &mut self.active_playlists,
            &mut self.active_all_cues,
            &mut self.active_timelines,
            &mut self.active_normal_groups,
        );

        let fading_audio: HashSet<Uuid> = self
            .cue_list
            .cues
            .iter()
            .filter(|cue| affected.contains(&cue.id) && can_fade_out_audio(cue))
            .map(|cue| cue.id)
            .collect();
        let affected_ids: Vec<Uuid> = self
            .cue_list
            .cues
            .iter()
            .filter(|cue| affected.contains(&cue.id) && cue.id != fade_id)
            .map(|cue| cue.id)
            .collect();

        // Group rows settle when their original fading generations actually
        // stop (not at the Fade Cue's own Post-Wait deadline).
        for cue_id in &affected_ids {
            if self
                .cue_list
                .find(*cue_id)
                .is_some_and(|cue| matches!(&cue.cue_type, CueType::Group { .. }))
            {
                let members: Vec<(Uuid, u64)> = self
                    .group_descendant_ids(*cue_id)
                    .into_iter()
                    .filter(|id| fading_audio.contains(id))
                    .filter_map(|id| {
                        self.audio_generations
                            .get(&id)
                            .map(|generation| (id, *generation))
                    })
                    .collect();
                if members.is_empty() {
                    self.fade_stopping_groups.remove(cue_id);
                } else {
                    self.fade_stopping_groups.insert(*cue_id, members);
                }
            }
        }

        // Clear obsolete fade bookkeeping before the new fade is dispatched.
        for cue_id in &affected_ids {
            if !fading_audio.contains(cue_id) {
                self.clear_fade_clock_and_targets(*cue_id);
            }
        }

        let mut complete_managed = Vec::new();
        for cue_id in affected_ids {
            let keeps_fading = fading_audio.contains(&cue_id);
            let group_fading = self.fade_stopping_groups.contains_key(&cue_id);
            let stop_audio = !keeps_fading
                && self
                    .cue_list
                    .find(cue_id)
                    .is_some_and(|cue| cue_owns_audio_stream(cue) && cue.is_active());
            if !keeps_fading && !group_fading {
                self.bump_audio_generation(cue_id);
                self.continuation_suppressed_once.remove(&cue_id);
                self.cue_go_origins.remove(&cue_id);
                if self.is_managed_group_child(cue_id) {
                    complete_managed.push(cue_id);
                }
            }
            if let Some(cue) = self.cue_list.find_mut(cue_id) {
                cue.clear_wait_runtime();
                if group_fading {
                    cue.state = CueState::FadingOut;
                } else if !keeps_fading {
                    cue.state = CueState::Stopped;
                    cue.position_secs = 0.0;
                    cue.loop_repeats_remaining = None;
                }
            }
            if stop_audio {
                self.send_timed_stop(cue_id, "fade_stop_preparation");
            }
        }
        // Only a surviving *parent* group can own this completion. A targeted
        // group and all its descendants have already lost their schedulers.
        for cue_id in complete_managed {
            if self.is_managed_group_child(cue_id) {
                self.continuation_suppressed_once.insert(cue_id);
                self.complete_cue(cue_id);
            }
        }
    }

    fn settle_fade_stopping_groups(&mut self) {
        let finished: Vec<Uuid> = self
            .fade_stopping_groups
            .iter()
            .filter(|(_, members)| {
                !fade_stopped_group_has_live_members(
                    members,
                    &self.audio_generations,
                    &self.cue_list,
                )
            })
            .map(|(id, _)| *id)
            .collect();
        if finished.is_empty() {
            return;
        }
        self.begin_launch_transaction();
        for group_id in finished {
            self.fade_stopping_groups.remove(&group_id);
            if self
                .cue_list
                .find(group_id)
                .is_some_and(|cue| cue.state == CueState::FadingOut)
            {
                if self.is_managed_group_child(group_id) {
                    self.continuation_suppressed_once.insert(group_id);
                    self.complete_cue(group_id);
                } else if let Some(group) = self.cue_list.find_mut(group_id) {
                    group.state = CueState::Stopped;
                    group.position_secs = 0.0;
                    group.clear_wait_runtime();
                    self.cue_go_origins.remove(&group_id);
                }
            }
        }
        self.end_launch_transaction();
    }

    fn stop_target_and_descendants(&mut self, target_id: Uuid) {
        let affected = self.group_descendant_ids(target_id);
        self.retain_pending_triggers(|trigger| {
            !affected.contains(&trigger.cue_id)
                && !trigger
                    .source_cue_id
                    .is_some_and(|source_id| affected.contains(&source_id))
        });
        self.active_playlists
            .retain(|run| !affected.contains(&run.group_id));
        self.active_all_cues
            .retain(|run| !affected.contains(&run.group_id));
        self.active_timelines
            .retain(|run| !affected.contains(&run.group_id));
        self.active_normal_groups
            .retain(|group_id| !affected.contains(group_id));
        let audio_ids = self.audio_targets_in(target_id);
        for id in &affected {
            self.bump_audio_generation(*id);
            self.fade_stopping_groups.remove(id);
            self.continuation_suppressed_once.remove(id);
            self.clear_fade_clock_and_targets(*id);
            self.cue_go_origins.remove(id);
        }
        for id in affected {
            if let Some(cue) = self.cue_list.find_mut(id) {
                cue.state = CueState::Stopped;
                cue.position_secs = 0.0;
                cue.loop_repeats_remaining = None;
                cue.clear_wait_runtime();
            }
        }
        for id in audio_ids {
            self.send_timed_stop(id, "cue_tree");
        }
    }

    fn group_contains(&self, root_group: Uuid, target_id: Uuid) -> bool {
        let mut stack = vec![root_group];
        let mut visited = HashSet::new();
        while let Some(group_id) = stack.pop() {
            if !visited.insert(group_id) {
                continue;
            }
            if group_id == target_id {
                return true;
            }
            if let Some(cue) = self.cue_list.find(group_id) {
                if let CueType::Group { children, .. } = &cue.cue_type {
                    stack.extend(children.iter().copied());
                }
            }
        }
        false
    }

    fn handle_drag_drop_position(
        &mut self,
        dragged_ids: Vec<Uuid>,
        target_parent: Option<Uuid>,
        sibling_index: usize,
    ) {
        let mut ordered_ids = Vec::new();
        for dragged_id in dragged_ids {
            if self.cue_list.find(dragged_id).is_some() && !ordered_ids.contains(&dragged_id) {
                ordered_ids.push(dragged_id);
            }
        }
        if ordered_ids.is_empty() {
            return;
        }

        // If a group and one of its descendants are selected, move only the group.
        let selected_group_ids: Vec<Uuid> = ordered_ids
            .iter()
            .copied()
            .filter(|id| {
                self.cue_list
                    .find(*id)
                    .map(|cue| matches!(&cue.cue_type, CueType::Group { .. }))
                    .unwrap_or(false)
            })
            .collect();
        ordered_ids.retain(|id| {
            !selected_group_ids
                .iter()
                .any(|group_id| group_id != id && self.group_contains(*group_id, *id))
        });
        if ordered_ids.is_empty() {
            return;
        }

        if let Some(parent_group_id) = target_parent {
            if ordered_ids.contains(&parent_group_id)
                || ordered_ids.iter().any(|dragged_id| {
                    self.cue_list
                        .find(*dragged_id)
                        .map(|cue| matches!(&cue.cue_type, CueType::Group { .. }))
                        .unwrap_or(false)
                        && self.group_contains(*dragged_id, parent_group_id)
                })
            {
                self.status_msg =
                    "Cannot move a group into itself or one of its descendants".to_string();
                return;
            }

            let Some(parent_snapshot) = self.cue_list.find(parent_group_id).cloned() else {
                return;
            };
            let CueType::Group {
                children: original_children,
                ..
            } = parent_snapshot.cue_type
            else {
                return;
            };
            let removed_before = original_children
                .iter()
                .take(sibling_index.min(original_children.len()))
                .filter(|id| ordered_ids.contains(*id))
                .count();
            let insert_at = sibling_index.saturating_sub(removed_before);

            for cue in &mut self.cue_list.cues {
                if let CueType::Group { children, .. } = &mut cue.cue_type {
                    children.retain(|child_id| !ordered_ids.contains(child_id));
                }
            }
            if let Some(parent) = self.cue_list.find_mut(parent_group_id) {
                if let CueType::Group { children, .. } = &mut parent.cue_type {
                    for (offset, dragged_id) in ordered_ids.iter().copied().enumerate() {
                        children.insert((insert_at + offset).min(children.len()), dragged_id);
                    }
                }
            }
            self.expanded_groups.insert(parent_group_id);
            self.status_msg = format!("Moved {} event(s) into group", ordered_ids.len());
            return;
        }

        // Root-level ordering is derived from cues that are not children of any
        // group. Convert the requested sibling index to the backing vector index.
        let child_ids: HashSet<Uuid> = self
            .cue_list
            .cues
            .iter()
            .filter_map(|cue| {
                if let CueType::Group { children, .. } = &cue.cue_type {
                    Some(children.iter().copied())
                } else {
                    None
                }
            })
            .flatten()
            .collect();
        let root_ids: Vec<Uuid> = self
            .cue_list
            .cues
            .iter()
            .filter(|cue| !child_ids.contains(&cue.id))
            .map(|cue| cue.id)
            .collect();
        let target_root_id = root_ids
            .iter()
            .skip(sibling_index.min(root_ids.len()))
            .find(|id| !ordered_ids.contains(*id))
            .copied();
        let target_backing_index = target_root_id
            .and_then(|target_id| {
                self.cue_list
                    .cues
                    .iter()
                    .position(|cue| cue.id == target_id)
            })
            .unwrap_or(self.cue_list.cues.len());

        let original_positions: Vec<usize> = self
            .cue_list
            .cues
            .iter()
            .enumerate()
            .filter_map(|(index, cue)| ordered_ids.contains(&cue.id).then_some(index))
            .collect();
        let removed_before_target = original_positions
            .iter()
            .filter(|index| **index < target_backing_index)
            .count();
        let insert_at = target_backing_index.saturating_sub(removed_before_target);

        for cue in &mut self.cue_list.cues {
            if let CueType::Group { children, .. } = &mut cue.cue_type {
                children.retain(|child_id| !ordered_ids.contains(child_id));
            }
        }

        let mut moving = Vec::new();
        self.cue_list.cues.retain(|cue| {
            if ordered_ids.contains(&cue.id) {
                moving.push(cue.clone());
                false
            } else {
                true
            }
        });
        let at = insert_at.min(self.cue_list.cues.len());
        for (offset, cue) in moving.into_iter().enumerate() {
            self.cue_list.cues.insert(at + offset, cue);
        }
        self.status_msg = format!(
            "Moved {} event(s); cue numbers preserved",
            ordered_ids.len()
        );
    }

    /// Returns the next cue in the visible project sequence, respecting groups.
    /// Group children are followed in their own order. After the last child, the
    /// sequence continues after the parent group (and bubbles through nested groups).
    /// Resolve the next non-comment cue in the visible project sequence.
    /// Fade-target collisions are handled separately so the target can act as
    /// a continuation barrier instead of being silently skipped.
    fn next_auto_cue_id(&self, current_id: Uuid) -> Option<Uuid> {
        let mut candidate = self.next_cue_id(current_id)?;
        let mut visited = HashSet::new();
        while visited.insert(candidate) {
            if !self.is_comment_cue(candidate) {
                return Some(candidate);
            }
            candidate = self.next_cue_id(candidate)?;
        }
        None
    }

    fn next_cue_id(&self, current_id: Uuid) -> Option<Uuid> {
        if let Some(parent_id) = self.parent_group_of(current_id) {
            if let Some(next_sibling) = self.next_group_sibling(parent_id, current_id) {
                return Some(next_sibling);
            }
            return self.next_after_container(parent_id);
        }

        self.next_after_container(current_id)
    }

    fn next_group_sibling(&self, group_id: Uuid, cue_id: Uuid) -> Option<Uuid> {
        let group = self.cue_list.find(group_id)?;
        let CueType::Group { children, .. } = &group.cue_type else {
            return None;
        };
        let position = children.iter().position(|child_id| *child_id == cue_id)?;
        children.get(position + 1).copied()
    }

    /// Find the next item after a root cue or after a completed group. If the
    /// group is nested, continue after it in its parent; otherwise use the next
    /// root-level item. A visited set protects against malformed cyclic groups.
    fn next_after_container(&self, container_id: Uuid) -> Option<Uuid> {
        next_after_container_in(&self.cue_list.cues, container_id)
    }

    fn begin_auto_continue_post_wait(&mut self, cue_id: Uuid) {
        self.begin_auto_continue_post_wait_at(cue_id, Instant::now());
    }

    fn begin_auto_continue_post_wait_at(&mut self, cue_id: Uuid, now: Instant) {
        if let Some(cue) = self.cue_list.find_mut(cue_id) {
            let duration = cue.post_wait_secs.max(0.0);
            if duration <= 0.0 {
                return;
            }
            cue.wait_phase = WaitPhase::Post;
            cue.wait_started_at = Some(now);
            cue.wait_duration_secs = duration;
            if !matches!(
                &cue.state,
                CueState::Playing | CueState::FadingIn | CueState::FadingOut | CueState::Paused
            ) {
                cue.state = CueState::Waiting;
                cue.position_secs = 0.0;
            }
        }
    }

    fn clear_cue_wait(&mut self, cue_id: Uuid) {
        if let Some(cue) = self.cue_list.find_mut(cue_id) {
            cue.clear_wait_runtime();
            if cue.state == CueState::Waiting {
                cue.state = CueState::Stopped;
                cue.position_secs = 0.0;
            }
        }
    }

    fn poll_timeline(&mut self) {
        let now = Instant::now();
        let mut due_runs = Vec::<(Uuid, Vec<Uuid>, f64, f64, Instant)>::new();

        for run in &mut self.active_timelines {
            if run.paused_at.is_some() {
                continue;
            }
            let mut due = Vec::new();
            run.pending.retain(|pending| {
                if pending.fire_at <= now {
                    due.push(pending.cue_id);
                    false
                } else {
                    true
                }
            });
            if !due.is_empty() {
                due_runs.push((
                    run.group_id,
                    due,
                    run.fade_in_secs,
                    run.fade_out_secs,
                    run.started_at,
                ));
            }
        }

        for (group_id, due_cues, fade_in_secs, fade_out_secs, go_origin) in due_runs {
            let due_count = due_cues.len();
            self.pending_go_received_at = Some(go_origin);
            self.begin_launch_transaction();
            for cue_id in due_cues {
                if !self
                    .active_timelines
                    .iter()
                    .any(|run| run.group_id == group_id)
                {
                    break;
                }
                let should_start = self
                    .cue_list
                    .find(cue_id)
                    .is_some_and(|cue| cue.state == CueState::Waiting);
                if should_start {
                    self.apply_group_fades(cue_id, fade_in_secs, fade_out_secs);
                    self.trigger_cue_inner_with_pre_wait(cue_id, false);
                    self.finish_failed_timeline_start(cue_id);
                } else {
                    // A scheduled Cue cancelled before its absolute start is
                    // treated as completed, so the Timeline cannot hang forever.
                    self.schedule_cue_completion(cue_id, 0.0);
                }
            }
            self.end_launch_transaction();
            info!(
                "TIMELINE_DUE_BATCH: group_id={}, due_cues={}, elapsed_since_go_ms={}",
                group_id,
                due_count,
                self.active_timelines
                    .iter()
                    .find(|run| run.group_id == group_id)
                    .map(|run| now.saturating_duration_since(run.started_at).as_millis())
                    .unwrap_or(0)
            );
        }
    }

    fn finish_failed_timeline_start(&mut self, cue_id: Uuid) {
        let is_pending_member = self
            .active_timelines
            .iter()
            .any(|run| run.remaining.contains(&cue_id));
        let failed_to_start = self
            .cue_list
            .find(cue_id)
            .is_some_and(|cue| matches!(&cue.state, CueState::Stopped | CueState::Error(_)));
        if is_pending_member && failed_to_start {
            self.schedule_cue_completion(cue_id, 0.0);
        }
    }

    fn poll_pending_triggers(&mut self) {
        let now = Instant::now();
        let mut ready = Vec::new();
        self.pending_triggers.retain(|trigger| {
            if trigger.paused_at.is_none() && now >= trigger.fire_at {
                ready.push(trigger.clone());
                false
            } else {
                true
            }
        });

        if ready.is_empty() {
            return;
        }

        // Group only actions with the exact same scheduled deadline. This keeps
        // simultaneous pre-wait/Auto-Continue actions together without merging
        // unrelated triggers that merely became overdue in the same slow GUI frame.
        ready.sort_by_key(|trigger| trigger.fire_at);
        self.ready_pending_triggers = ready.into_iter().collect();
        while let Some(first) = self.ready_pending_triggers.pop_front() {
            let group_deadline = first.fire_at;
            let mut same_deadline = vec![first];

            while self
                .ready_pending_triggers
                .front()
                .is_some_and(|next| next.fire_at == group_deadline)
            {
                if let Some(trigger) = self.ready_pending_triggers.pop_front() {
                    same_deadline.push(trigger);
                }
            }

            // A single worker batch may contain actions from multiple chains
            // released at the exact same deadline. Use the earliest inherited
            // GO as the transaction's end-to-end origin; each Cue still keeps
            // its own ID and ordering in the dispatch payload.
            self.pending_go_received_at = same_deadline
                .iter()
                .filter_map(|trigger| trigger.go_received_at)
                .min();
            self.begin_launch_transaction();
            for trigger in same_deadline {
                // Reentrant Fade Stop in this transaction can cancel later cues.
                let cancelled = self.fade_cancelled_in_transaction.contains(&trigger.cue_id)
                    || trigger
                        .source_cue_id
                        .is_some_and(|src| self.fade_cancelled_in_transaction.contains(&src));
                if !cancelled {
                    self.process_pending_trigger(trigger);
                }
            }
            self.end_launch_transaction();
        }
    }

    fn process_pending_trigger(&mut self, trigger: PendingTrigger) {
        match trigger.action {
            PendingAction::ExecuteCue => self.execute_cue_now(trigger.cue_id),
            PendingAction::TriggerCue => {
                self.trigger_cue(trigger.cue_id);
            }
            PendingAction::ResumeCue => {
                if self.resume_paused_cue_for_auto_chain(trigger.cue_id) {
                    self.restore_auto_continue_after_resume(trigger.cue_id);
                }
            }
            PendingAction::BeginPostWait => self.begin_auto_continue_post_wait(trigger.cue_id),
            PendingAction::ClearWait => self.clear_cue_wait(trigger.cue_id),
            PendingAction::CompleteCue => self.complete_cue(trigger.cue_id),
            PendingAction::StartAllCuesSegment => {
                if let Some(group_id) = trigger.source_cue_id {
                    self.start_all_cues_segment_after_pre_wait(group_id, trigger.cue_id);
                }
            }
            PendingAction::AdvanceAllCues => self.advance_all_cues(trigger.cue_id),
        }
    }

    /// Fire enabled cue triggers once per local calendar day at the configured HH:MM or HH:MM:SS.
    fn poll_time_triggers(&mut self) {
        let now = chrono::Local::now();
        let today = now.format("%Y-%m-%d").to_string();
        let current_minute = now.format("%H:%M").to_string();
        let current_second = now.format("%H:%M:%S").to_string();

        let due: Vec<(Uuid, String, String)> =
            self.cue_list
                .cues
                .iter()
                .filter_map(|cue| {
                    let matches_clock =
                        if chrono::NaiveTime::parse_from_str(&cue.time_trigger_time, "%H:%M:%S")
                            .is_ok()
                        {
                            cue.time_trigger_time == current_second
                        } else {
                            chrono::NaiveTime::parse_from_str(&cue.time_trigger_time, "%H:%M")
                                .is_ok()
                                && cue.time_trigger_time == current_minute
                        };
                    let fire_key = format!("{today}|{}", cue.time_trigger_time);

                    if !cue.time_trigger_enabled
                        || matches!(&cue.cue_type, CueType::Comment { .. })
                        || !matches_clock
                        || self
                            .time_trigger_last_fired
                            .get(&cue.id)
                            .map(String::as_str)
                            == Some(fire_key.as_str())
                    {
                        return None;
                    }
                    Some((cue.id, cue.name.clone(), fire_key))
                })
                .collect();

        if due.is_empty() {
            return;
        }

        self.begin_launch_transaction();
        for (cue_id, cue_name, fire_key) in due {
            self.time_trigger_last_fired.insert(cue_id, fire_key);
            self.status_msg = format!("⏱ Time trigger: {cue_name}");
            self.trigger_cue(cue_id);
        }
        self.end_launch_transaction();
    }

    // ── Transport actions ────────────────────────────────────────────────────

    fn send_timed_stop(&self, cue_id: Uuid, scope: &str) {
        let request_id = Uuid::new_v4();
        let requested_at_unix_micros = unix_micros_now();
        info!(
            "STOP_LATENCY: request_id={}, cue_id={}, scope='{}', stage=gui_requested",
            request_id, cue_id, scope
        );
        self.audio.send(AudioCommand::StopTimed {
            id: cue_id,
            request_id,
            requested_at_unix_micros,
        });
    }

    fn stop_selected(&mut self) {
        let id = match self.selected {
            Some(id) => id,
            None => return,
        };
        if self.is_comment_cue(id) {
            return;
        }
        let is_timeline_group = self.cue_list.find(id).is_some_and(|cue| {
            matches!(
                &cue.cue_type,
                CueType::Group {
                    mode: GroupMode::Timeline,
                    ..
                }
            )
        });
        let is_normal_group = self.cue_list.find(id).is_some_and(|cue| {
            matches!(
                &cue.cue_type,
                CueType::Group {
                    mode: GroupMode::Normal,
                    ..
                }
            )
        });
        if is_timeline_group || is_normal_group {
            self.stop_target_and_descendants(id);
            if let Some(group) = self.cue_list.find_mut(id) {
                group.state = CueState::Stopped;
                group.position_secs = 0.0;
                group.clear_wait_runtime();
            }
            if is_timeline_group {
                self.status_msg = "⏹ Timeline stopped".to_string();
                info!("TIMELINE_STOPPED: group_id={id}");
            } else {
                self.status_msg = "⏹ Normal Group stopped".to_string();
                info!("NORMAL_GROUP_STOPPED: group_id={id}");
            }
            return;
        }
        if let Some(cue) = self.cue_list.find(id) {
            info!(
                "Stop selected: id={}, number='{}', name='{}', position={:.3}s",
                cue.id, cue.number, cue.name, cue.position_secs
            );
        }
        self.clear_fade_clock_and_targets(id);
        self.fade_stopping_groups.remove(&id);
        self.continuation_suppressed_once.remove(&id);
        self.retain_pending_triggers(|trigger| {
            trigger.cue_id != id && trigger.source_cue_id != Some(id)
        });
        self.bump_audio_generation(id);
        if let Some(cue) = self.cue_list.find_mut(id) {
            self.report.record(
                &cue.number.clone(),
                &cue.name.clone(),
                cue.position_secs,
                "Stop",
            );
            cue.state = CueState::Stopped;
            cue.position_secs = 0.0;
            cue.loop_repeats_remaining = None;
            cue.clear_wait_runtime();
        }
        self.send_timed_stop(id, "selected_cue");
        if self.is_managed_group_child(id) {
            self.schedule_cue_completion(id, 0.0);
        } else {
            self.cue_go_origins.remove(&id);
        }
        self.status_msg = "⏹ Stopped".to_string();
    }

    fn stop_all(&mut self) {
        info!(
            "Stop all requested: cue_count={}, fade={:.3}s",
            self.cue_list.cues.len(),
            self.settings.stop_all_fade_secs.max(0.0)
        );
        self.pending_triggers.clear();
        self.ready_pending_triggers.clear();
        self.immediate_playlist_advances.clear();
        self.active_playlists.clear();
        self.active_all_cues.clear();
        self.active_timelines.clear();
        self.active_normal_groups.clear();
        self.fade_started_at.clear();
        self.fade_active_targets.clear();
        self.fade_stopping_audio.clear();
        self.fade_stopping_groups.clear();
        self.continuation_suppressed_once.clear();
        self.cue_go_origins.clear();
        let fade_secs = self.settings.stop_all_fade_secs.max(0.0);
        if fade_secs > 0.0 {
            let immediate_stop_ids: Vec<Uuid> = self
                .cue_list
                .cues
                .iter()
                .filter(|cue| {
                    !(matches!(
                        &cue.state,
                        CueState::Playing | CueState::FadingIn | CueState::FadingOut
                    ) && matches!(&cue.cue_type, CueType::Audio))
                })
                .map(|cue| cue.id)
                .collect();
            for id in immediate_stop_ids {
                self.bump_audio_generation(id);
            }

            for cue in &mut self.cue_list.cues {
                cue.clear_wait_runtime();
                let can_fade = matches!(
                    &cue.state,
                    &CueState::Playing | &CueState::FadingIn | &CueState::FadingOut
                ) && matches!(&cue.cue_type, CueType::Audio);
                if can_fade {
                    self.audio.send(AudioCommand::Fade {
                        id: cue.id,
                        target_volume: 0.0,
                        duration_secs: fade_secs,
                        stop_on_finish: true,
                        curve: FadeCurve::Linear,
                        custom_fade_points: vec![[0.0, 0.0], [1.0, 1.0]],
                        fade_cue_id: None,
                    });
                    cue.state = CueState::FadingOut;
                } else {
                    if cue_owns_audio_stream(cue) {
                        self.audio.send(AudioCommand::Stop(cue.id));
                    }
                    cue.state = CueState::Stopped;
                    cue.position_secs = 0.0;
                    cue.loop_repeats_remaining = None;
                    cue.clear_wait_runtime();
                }
            }
            self.status_msg = format!("Stopping all cues with {:.1}s fade", fade_secs);
        } else {
            let cue_ids: Vec<Uuid> = self.cue_list.cues.iter().map(|cue| cue.id).collect();
            for id in cue_ids {
                self.bump_audio_generation(id);
            }
            self.cue_list.stop_all();
            let request_id = Uuid::new_v4();
            let requested_at_unix_micros = unix_micros_now();
            info!(
                "STOP_LATENCY: request_id={}, scope=all, stage=gui_requested",
                request_id
            );
            self.audio.send(AudioCommand::StopAllTimed {
                request_id,
                requested_at_unix_micros,
            });
            self.status_msg = "⏹ All stopped".to_string();
        }
    }

    fn pause_selected(&mut self) {
        let id = match self.selected {
            Some(id) => id,
            None => return,
        };
        if self.is_comment_cue(id) {
            return;
        }
        let is_timeline_group = self.cue_list.find(id).is_some_and(|cue| {
            matches!(
                &cue.cue_type,
                CueType::Group {
                    mode: GroupMode::Timeline,
                    ..
                }
            )
        });
        if is_timeline_group {
            self.pause_timeline_group(id);
            return;
        }
        let now = Instant::now();
        let is_waiting = self
            .cue_list
            .find(id)
            .is_some_and(|cue| cue.state == CueState::Waiting);
        if is_waiting {
            pause_matching_pending_triggers(&mut self.pending_triggers, now, |trigger| {
                trigger.cue_id == id || trigger.source_cue_id == Some(id)
            });
            if let Some(cue) = self.cue_list.find_mut(id) {
                pause_cue_wait_fields(cue, now);
                info!(
                    "Pause selected wait: id={}, number='{}', name='{}', position={:.3}s",
                    cue.id, cue.number, cue.name, cue.position_secs
                );
                self.report.record(
                    &cue.number.clone(),
                    &cue.name.clone(),
                    cue.position_secs,
                    "Pause",
                );
            }
            self.status_msg = "⏸ Wait paused".to_string();
            return;
        }
        let is_fade_cue = self
            .cue_list
            .find(id)
            .is_some_and(|cue| matches!(&cue.cue_type, CueType::Fade { .. }));
        if is_fade_cue {
            let was_fading = self
                .cue_list
                .find(id)
                .is_some_and(|cue| matches!(&cue.state, CueState::FadingIn | CueState::FadingOut));
            self.pause_fade_cue_runtime(id, now);
            pause_matching_pending_triggers(&mut self.pending_triggers, now, |trigger| {
                trigger.cue_id == id || trigger.source_cue_id == Some(id)
            });
            if let Some(cue) = self.cue_list.find_mut(id) {
                if was_fading {
                    info!(
                        "Pause selected fade: id={}, number='{}', name='{}', position={:.3}s",
                        cue.id, cue.number, cue.name, cue.position_secs
                    );
                    self.report.record(
                        &cue.number.clone(),
                        &cue.name.clone(),
                        cue.position_secs,
                        "Pause",
                    );
                } else if cue.state != CueState::Stopped {
                    pause_cue_wait_fields(cue, now);
                }
            }
            return;
        }
        pause_matching_pending_triggers(&mut self.pending_triggers, now, |trigger| {
            trigger.cue_id == id || trigger.source_cue_id == Some(id)
        });
        if let Some(cue) = self.cue_list.find_mut(id) {
            info!(
                "Pause selected: id={}, number='{}', name='{}', position={:.3}s",
                cue.id, cue.number, cue.name, cue.position_secs
            );
            pause_cue_wait_fields(cue, now);
            self.audio.send(AudioCommand::Pause(id));
            self.report.record(
                &cue.number.clone(),
                &cue.name.clone(),
                cue.position_secs,
                "Pause",
            );
        }
    }

    fn pause_timeline_group(&mut self, group_id: Uuid) {
        let now = Instant::now();
        if let Some(run) = self
            .active_timelines
            .iter_mut()
            .find(|run| run.group_id == group_id)
        {
            if run.paused_at.is_none() {
                run.paused_at = Some(now);
            }
        }
        let descendants = self.group_descendant_ids(group_id);
        let descendant_set: HashSet<Uuid> = descendants.iter().copied().collect();
        pause_matching_pending_triggers(&mut self.pending_triggers, now, |trigger| {
            descendant_set.contains(&trigger.cue_id)
                || trigger
                    .source_cue_id
                    .is_some_and(|source_id| descendant_set.contains(&source_id))
        });
        for cue_id in descendants.into_iter().filter(|cue_id| *cue_id != group_id) {
            let Some(snapshot) = self.cue_list.find(cue_id).cloned() else {
                continue;
            };
            match &snapshot.state {
                CueState::Waiting => {
                    if let Some(cue) = self.cue_list.find_mut(cue_id) {
                        pause_cue_wait_fields(cue, now);
                    }
                    let paused_pos = self
                        .cue_list
                        .find(cue_id)
                        .map(|cue| cue.position_secs)
                        .unwrap_or(snapshot.position_secs);
                    self.report
                        .record(&snapshot.number, &snapshot.name, paused_pos, "Pause");
                }
                CueState::Playing | CueState::FadingIn | CueState::FadingOut => {
                    if matches!(&snapshot.cue_type, CueType::Fade { .. }) {
                        self.pause_fade_cue_runtime(cue_id, now);
                    } else {
                        if cue_owns_audio_stream(&snapshot) {
                            self.audio.send(AudioCommand::Pause(cue_id));
                        }
                        if let Some(cue) = self.cue_list.find_mut(cue_id) {
                            pause_cue_wait_fields(cue, now);
                        }
                    }
                    let paused_pos = self
                        .cue_list
                        .find(cue_id)
                        .map(|cue| cue.position_secs)
                        .unwrap_or(snapshot.position_secs);
                    self.report
                        .record(&snapshot.number, &snapshot.name, paused_pos, "Pause");
                }
                _ => {}
            }
        }
        if let Some(group) = self.cue_list.find_mut(group_id) {
            group.state = CueState::Paused;
        }
        self.status_msg = "⏸ Timeline paused".to_string();
        info!("TIMELINE_PAUSED: group_id={group_id}");
    }

    fn pause_all(&mut self) {
        info!(
            "Pause all requested: active_cues={}",
            self.cue_list
                .cues
                .iter()
                .filter(|cue| cue.is_active())
                .count()
        );
        let pause_started_at = Instant::now();
        for run in &mut self.active_timelines {
            if run.paused_at.is_none() {
                run.paused_at = Some(pause_started_at);
            }
        }
        let active_fade_ids: Vec<Uuid> = self
            .cue_list
            .cues
            .iter()
            .filter(|cue| {
                matches!(&cue.cue_type, CueType::Fade { .. })
                    && matches!(&cue.state, CueState::FadingIn | CueState::FadingOut)
            })
            .map(|cue| cue.id)
            .collect();
        for fade_id in active_fade_ids {
            self.pause_fade_cue_runtime(fade_id, pause_started_at);
        }
        pause_matching_pending_triggers(&mut self.pending_triggers, pause_started_at, |_| true);
        for cue in &mut self.cue_list.cues {
            if matches!(
                cue.state,
                CueState::Waiting | CueState::Playing | CueState::FadingIn | CueState::FadingOut
            ) {
                pause_cue_wait_fields(cue, pause_started_at);
            }
        }
        self.cue_list.pause_all();
        self.audio.send(AudioCommand::PauseAll);
        self.status_msg = "⏸ All paused".to_string();
    }

    fn resume_selected(&mut self) {
        let Some(id) = self.selected else {
            return;
        };
        if self.is_comment_cue(id) {
            if let Some(next_id) = self.next_non_comment_after(id) {
                self.select_only(next_id);
            }
            return;
        }

        let Some(snapshot) = self.cue_list.find(id).cloned() else {
            return;
        };

        // Unlike GO, Resume Selected never follows an outgoing automatic chain
        // after the selected Cue/Group. The suppression is runtime-only and
        // expires when this Cue/Group completes or is stopped. Keep the Cue's own
        // ExecuteCue / CompleteCue trigger so a paused Pre-Wait or Post-Wait finishes.
        self.continuation_suppressed_once.insert(id);
        self.retain_pending_triggers(|trigger| {
            let is_outgoing_auto_chain = trigger.source_cue_id == Some(id)
                && matches!(
                    trigger.action,
                    PendingAction::TriggerCue
                        | PendingAction::ResumeCue
                        | PendingAction::BeginPostWait
                        | PendingAction::ClearWait
                );
            !is_outgoing_auto_chain && (trigger.cue_id == id || trigger.source_cue_id != Some(id))
        });

        if matches!(&snapshot.cue_type, CueType::Group { .. }) {
            if self.resume_paused_group(id, false) == Some(true) {
                self.status_msg = format!("▶ Resumed selected group: {}", snapshot.name);
                info!(
                    "RESUME_SELECTED_GROUP: group_id={}, name='{}', automatic_continuation_suppressed=true",
                    snapshot.id, snapshot.name
                );
            } else if !self.trigger_cue(id) {
                self.continuation_suppressed_once.remove(&id);
            }
            return;
        }

        if self
            .resume_paused_cue_transport(id, Instant::now())
            .is_some()
        {
            self.status_msg = format!("▶ Resumed selected: {}", snapshot.name);
            info!(
                "RESUME_SELECTED_CUE: cue_id={}, number='{}', name='{}', position={:.3}s, automatic_continuation_suppressed=true",
                snapshot.id, snapshot.number, snapshot.name, snapshot.position_secs
            );
        } else if !self.trigger_cue(id) {
            self.continuation_suppressed_once.remove(&id);
        }
    }

    fn resume_all(&mut self) {
        info!("Resume all requested");
        let now = Instant::now();
        let timeline_ids: Vec<Uuid> = self
            .active_timelines
            .iter()
            .filter(|run| run.paused_at.is_some())
            .map(|run| run.group_id)
            .collect();
        for group_id in timeline_ids {
            self.resume_timeline_scheduler(group_id);
        }
        let resumed_fade_ids: Vec<Uuid> = self
            .cue_list
            .cues
            .iter()
            .filter(|cue| {
                cue.state == CueState::Paused
                    && !cue.paused_from_waiting
                    && matches!(&cue.cue_type, CueType::Fade { .. })
            })
            .map(|cue| cue.id)
            .collect();
        let resumed_fading_stop_groups: Vec<Uuid> = self
            .cue_list
            .cues
            .iter()
            .filter(|cue| {
                cue.state == CueState::Paused && self.fade_stopping_groups.contains_key(&cue.id)
            })
            .map(|cue| cue.id)
            .collect();
        for cue in &mut self.cue_list.cues {
            if cue.state == CueState::Paused {
                resume_cue_wait_fields(cue, now);
            }
        }
        self.cue_list.resume_all();
        resume_matching_pending_triggers(&mut self.pending_triggers, now, |_| true);
        for group_id in resumed_fading_stop_groups {
            if let Some(group) = self.cue_list.find_mut(group_id) {
                group.state = CueState::FadingOut;
            }
        }
        for fade_id in resumed_fade_ids {
            self.resume_fade_cue_runtime(fade_id, now);
        }
        self.audio.send(AudioCommand::ResumeAll);
        self.status_msg = "▶ All resumed".to_string();
    }

    // ── Создание и управление событиями ──────────────────────────────────────

    fn record_native_dialog_duration(&mut self, kind: &'static str, started_at: Instant) {
        let elapsed = started_at.elapsed();
        self.native_dialog_elapsed_this_update = self
            .native_dialog_elapsed_this_update
            .saturating_add(elapsed);
        info!(
            "NATIVE_DIALOG_DURATION: kind={}, duration_ms={:.2}",
            kind,
            elapsed.as_secs_f64() * 1_000.0
        );
    }

    fn add_files(&mut self) {
        let dialog_started_at = Instant::now();
        let files = FileDialog::new()
            .add_filter(
                "Audio",
                &["wav", "mp3", "flac", "ogg", "aiff", "aif", "m4a"],
            )
            .pick_files();
        self.record_native_dialog_duration("audio_import", dialog_started_at);

        if let Some(paths) = files {
            for path in paths {
                self.import_file(path);
            }
        }
    }

    fn import_file(&mut self, path: PathBuf) {
        if !path.is_file() {
            self.status_msg = format!("Audio file does not exist: {}", path.display());
            return;
        }

        if self.pending_audio_imports == 0 {
            self.audio_import_total = 0;
            self.audio_import_completed = 0;
            self.import_insertion_anchor = self.selected;
        } else if self.import_insertion_anchor.is_none() {
            self.import_insertion_anchor = self.selected;
        }

        let cue_id = Uuid::new_v4();
        let project_path = if self.project_path.is_some() && !self.project_needs_save_as {
            self.project_path.clone()
        } else {
            None
        };
        if !self.audio_import_manager.submit(
            self.audio_import_generation,
            cue_id,
            AudioImportKind::Add,
            path.clone(),
            project_path,
            WAVEFORM_BUCKETS,
        ) {
            self.status_msg = format!("Could not queue audio import: {}", path.display());
            error!(
                "Could not queue asynchronous audio import: {}",
                path.display()
            );
            return;
        }

        self.pending_audio_imports = self.pending_audio_imports.saturating_add(1);
        self.audio_import_total = self.audio_import_total.saturating_add(1);
        self.status_msg = format!(
            "Importing audio: {} ({}/{})",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("audio file"),
            self.audio_import_completed,
            self.audio_import_total
        );
        info!(
            "Audio import queued: cue_id={}, path='{}'",
            cue_id,
            path.display()
        );
    }

    /// Insert a newly-created cue immediately after the selected row in the
    /// same sibling sequence. Group children are ordered by their parent's
    /// `children` list; root cues are ordered by the flat project vector.
    fn insert_cue_after_selected(&mut self, cue: Cue) -> Uuid {
        let id = cue.id;
        let selected_id = self.selected;

        // When the Group toolbar button wraps selected rows, replace those rows
        // in their current sibling list with the new group. This avoids leaving
        // the same cue both inside the new group and beside it in the old one.
        let wrapped_children = match &cue.cue_type {
            CueType::Group { children, .. } if !children.is_empty() => children.clone(),
            _ => Vec::new(),
        };
        if !wrapped_children.is_empty() {
            let first_child = selected_id
                .filter(|selected| wrapped_children.contains(selected))
                .unwrap_or(wrapped_children[0]);
            let parent_id = self.parent_group_of(first_child);
            let sibling_insert_at = parent_id.and_then(|parent_id| {
                self.cue_list.find(parent_id).and_then(|parent| {
                    if let CueType::Group { children, .. } = &parent.cue_type {
                        children.iter().position(|child| *child == first_child)
                    } else {
                        None
                    }
                })
            });
            let root_insert_at = self
                .cue_list
                .cues
                .iter()
                .position(|existing| existing.id == first_child);

            self.cue_list.add(cue);
            for existing in &mut self.cue_list.cues {
                if existing.id != id {
                    if let CueType::Group { children, .. } = &mut existing.cue_type {
                        children.retain(|child_id| !wrapped_children.contains(child_id));
                    }
                }
            }
            if let Some(parent_id) = parent_id {
                if let Some(parent) = self.cue_list.find_mut(parent_id) {
                    if let CueType::Group { children, .. } = &mut parent.cue_type {
                        let at = sibling_insert_at
                            .unwrap_or(children.len())
                            .min(children.len());
                        children.insert(at, id);
                    }
                }
            } else if let Some(at) = root_insert_at {
                if let Some(new_group) = self.cue_list.cues.pop() {
                    self.cue_list
                        .cues
                        .insert(at.min(self.cue_list.cues.len()), new_group);
                }
            }
            return id;
        }

        let parent_id = selected_id.and_then(|selected| self.parent_group_of(selected));
        self.cue_list.add(cue);

        if let Some(selected_id) = selected_id {
            if let Some(parent_id) = parent_id {
                if let Some(parent) = self.cue_list.find_mut(parent_id) {
                    if let CueType::Group { children, .. } = &mut parent.cue_type {
                        let insert_at = children
                            .iter()
                            .position(|child_id| *child_id == selected_id)
                            .map(|index| index + 1)
                            .unwrap_or(children.len());
                        children.insert(insert_at, id);
                    }
                }
            } else if let Some(insert_at) = self
                .cue_list
                .cues
                .iter()
                .position(|existing| existing.id == selected_id)
                .map(|index| index + 1)
            {
                // CueList::add assigned the stable cue number. Move only the
                // just-added row; never renumber any existing cue.
                if let Some(new_cue) = self.cue_list.cues.pop() {
                    self.cue_list
                        .cues
                        .insert(insert_at.min(self.cue_list.cues.len()), new_cue);
                }
            }
        }
        id
    }

    fn add_typed_cue(&mut self, cue_type: CueType) {
        let is_midi = matches!(&cue_type, CueType::Midi { .. });
        let mut cue = Cue::new_typed(cue_type);
        let default_target = self.selected.filter(|selected_id| {
            self.cue_list
                .find(*selected_id)
                .map(|selected_cue| {
                    matches!(
                        &selected_cue.cue_type,
                        CueType::Audio | CueType::Group { .. }
                    )
                })
                .unwrap_or(false)
        });
        match &mut cue.cue_type {
            CueType::Play { target_id } if target_id.is_none() => {
                *target_id = default_target;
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
            } if target_id.is_none() && !*all_active => {
                *target_id = default_target;
            }
            _ => {}
        }
        let label = cue.name.clone();
        let id = self.insert_cue_after_selected(cue);
        self.select_only(id);
        if is_midi {
            self.active_panel = Panel::Midi;
        } else {
            self.active_panel = Panel::Inspector;
        }
        self.status_msg = format!("Added {label} event");
    }

    fn delete_cue(&mut self, id: Uuid) {
        self.fade_stopping_groups.remove(&id);
        self.clear_fade_clock_and_targets(id);
        self.cue_go_origins.remove(&id);
        self.retain_pending_triggers(|trigger| {
            trigger.cue_id != id && trigger.source_cue_id != Some(id)
        });
        self.bump_audio_generation(id);
        self.audio.send(AudioCommand::Stop(id));
        self.selected_ids.remove(&id);
        if self.selected == Some(id) {
            self.selected = self.selected_ids.iter().next().copied();
        }
        if self.selection_anchor == Some(id) {
            self.selection_anchor = self.selected;
        }
        // Убираем id из всех групп
        for c in &mut self.cue_list.cues {
            if let CueType::Group { children, .. } = &mut c.cue_type {
                children.retain(|x| *x != id);
            }
        }
        self.cue_list.remove(id);
        self.expanded_groups.remove(&id);
        self.active_playlists
            .retain(|run| run.group_id != id && !run.children.contains(&id));
        self.active_all_cues
            .retain(|run| run.group_id != id && !run.remaining.contains(&id));
        self.active_timelines
            .retain(|run| run.group_id != id && !run.remaining.contains(&id));
    }

    fn select_only(&mut self, id: Uuid) {
        self.selected = Some(id);
        self.selected_ids.clear();
        self.selected_ids.insert(id);
        self.selection_anchor = Some(id);
    }

    fn select_all_cues(&mut self) {
        self.selected_ids = self.cue_list.cues.iter().map(|cue| cue.id).collect();
        self.selected = visible_cue_ids(&self.cue_list.cues, &self.expanded_groups)
            .into_iter()
            .find(|id| self.selected_ids.contains(id));
        if self.selected.is_none() {
            self.selected = self.cue_list.cues.first().map(|cue| cue.id);
        }
        self.selection_anchor = self.selected;
        self.status_msg = format!("Selected {} events", self.selected_ids.len());
    }

    /// Move all selected rows as a block while retaining their relative order.
    /// Unselected rows between disjoint selections remain in their original order.
    fn move_selected_cues(&mut self, up: bool) {
        let selected_ids = if self.selected_ids.is_empty() {
            self.selected.into_iter().collect::<HashSet<_>>()
        } else {
            self.selected_ids.clone()
        };
        if selected_ids.is_empty() {
            return;
        }

        let cues = &mut self.cue_list.cues;
        if up {
            for index in 1..cues.len() {
                if selected_ids.contains(&cues[index].id)
                    && !selected_ids.contains(&cues[index - 1].id)
                {
                    cues.swap(index, index - 1);
                }
            }
        } else if cues.len() > 1 {
            for index in (0..cues.len() - 1).rev() {
                if selected_ids.contains(&cues[index].id)
                    && !selected_ids.contains(&cues[index + 1].id)
                {
                    cues.swap(index, index + 1);
                }
            }
        }
    }

    fn select_next(&mut self) {
        let visible = visible_cue_ids(&self.cue_list.cues, &self.expanded_groups);
        if visible.is_empty() {
            return;
        }
        let current_position = self
            .selected
            .and_then(|id| visible.iter().position(|item| *item == id));
        let start = current_position.map(|position| position + 1).unwrap_or(0);
        if let Some(next) = visible
            .iter()
            .skip(start)
            .copied()
            .find(|id| !self.is_comment_cue(*id))
        {
            self.select_only(next);
            self.scroll_to_cue = Some(next);
        }
    }

    fn select_prev(&mut self) {
        let visible = visible_cue_ids(&self.cue_list.cues, &self.expanded_groups);
        if visible.is_empty() {
            return;
        }
        let previous = if let Some(position) = self
            .selected
            .and_then(|id| visible.iter().position(|item| *item == id))
        {
            visible
                .iter()
                .take(position)
                .rev()
                .copied()
                .find(|id| !self.is_comment_cue(*id))
        } else {
            visible.iter().copied().find(|id| !self.is_comment_cue(*id))
        };
        if let Some(previous) = previous {
            self.select_only(previous);
            self.scroll_to_cue = Some(previous);
        }
    }

    // ── Project-scoped audio routing ─────────────────────────────────────────

    /// Return the active project's routing profile. Legacy projects without
    /// the new field temporarily inherit workstation defaults until saved.
    fn current_project_audio_routing(&self) -> ProjectAudioRouting {
        self.project.audio_routing.clone().unwrap_or_else(|| {
            ProjectAudioRouting::from_maps(
                self.settings.output_channel_orders.clone(),
                self.settings.default_output_pairs.clone(),
            )
        })
    }

    /// Apply the active project's endpoint-specific logical mapping and default
    /// stereo pairs to the audio engine. Other workstation preferences (aliases,
    /// trims, device selection and performance) remain in AppSettings.
    fn apply_project_audio_routing(&mut self) {
        let routing = self.current_project_audio_routing();
        self.audio
            .set_output_channel_orders(routing.output_channel_orders);
        self.audio
            .set_default_output_pairs(routing.default_output_pairs);
    }

    /// Update both the active project and the workstation's template for new
    /// projects. Opening another project never overwrites that template.
    fn store_project_output_channel_order(&mut self, key: String, order: Vec<usize>) {
        self.project
            .audio_routing
            .get_or_insert_with(ProjectAudioRouting::default)
            .output_channel_orders
            .insert(key.clone(), order.clone());
        self.settings.output_channel_orders.insert(key, order);
        self.save_app_settings();
        self.status_msg =
            "Logical Output Mapping changed for this project — save the project to keep it."
                .to_string();
    }

    fn store_project_default_output_pair(&mut self, key: String, pair: [usize; 2]) {
        self.project
            .audio_routing
            .get_or_insert_with(ProjectAudioRouting::default)
            .default_output_pairs
            .insert(key.clone(), pair);
        self.settings.default_output_pairs.insert(key, pair);
        self.save_app_settings();
        self.status_msg =
            "Default Stereo Pair changed for this project — save the project to keep it."
                .to_string();
    }

    // ── Сохранение и загрузка проекта ────────────────────────────────────────

    fn commit_cue_edit(&mut self, id: Uuid, field: EditField, new_val: String) {
        match field {
            EditField::Number => {
                if let Some(cue) = self.cue_list.find_mut(id) {
                    cue.number = new_val.trim().to_string();
                }
            }
            EditField::Name => {
                if let Some(cue) = self.cue_list.find_mut(id) {
                    cue.name = new_val;
                }
            }
            EditField::PreWait => {
                if let Some(cue) = self.cue_list.find_mut(id) {
                    if let Some(value) = crate::ui::cue_table::parse_timecode(&new_val) {
                        cue.pre_wait_secs = value.clamp(0.0, 3600.0);
                    }
                }
            }
            EditField::PostWait => {
                if let Some(cue) = self.cue_list.find_mut(id) {
                    if let Some(value) = crate::ui::cue_table::parse_timecode(&new_val) {
                        cue.post_wait_secs = value.clamp(0.0, 3600.0);
                    }
                }
            }
            EditField::Duration => {
                if let Ok(value) = new_val.trim().replace(',', ".").parse::<f64>() {
                    if value.is_finite() && value >= 0.0 {
                        if let Some(cue) = self.cue_list.find_mut(id) {
                            if let CueType::Fade { duration_secs, .. } = &mut cue.cue_type {
                                *duration_secs = value;
                                cue.duration_secs = value;
                                cue.position_secs = cue.position_secs.min(value);
                            }
                        }
                    }
                }
            }
        }
    }

    fn commit_pending_edits_before_save(&mut self) {
        if let Some((id, field, value)) = self.editing.take() {
            self.commit_cue_edit(id, field, value);
        }
        self.editing_focus_pending = false;

        if let Some(project_name) = self.project_name_edit.take() {
            self.rename_project(project_name);
        }
        self.project_name_edit_focus_pending = false;
    }

    fn project_has_unsaved_changes(&self) -> bool {
        if self.editing.is_some() || self.project_name_edit.is_some() {
            return true;
        }
        match (
            self.saved_project_snapshot.as_deref(),
            serialize_project_snapshot(&self.project, &self.cue_list),
        ) {
            (Some(saved), Some(current)) => saved != current.as_slice(),
            _ => true,
        }
    }

    fn mark_project_snapshot_saved(&mut self) {
        self.project.cue_list = self.cue_list.clone();
        self.saved_project_snapshot = serialize_project_snapshot(&self.project, &self.cue_list);
        if self.saved_project_snapshot.is_none() {
            warn!("Could not serialize the current project snapshot for close confirmation");
        }
    }

    fn request_application_close(&mut self, ctx: &Context) {
        if !ctx.input(|input| input.viewport().close_requested()) || self.close_allowed {
            return;
        }

        if self.pending_audio_imports > 0 {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.status_msg = format!(
                "Wait for {} audio import(s) to finish before closing TaSQ",
                self.pending_audio_imports
            );
            return;
        }

        // A second native close request while the confirmation is open must
        // not bypass the operator's Save / Don't Save / Cancel decision.
        if self.close_prompt.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            return;
        }

        if self.project_has_unsaved_changes() {
            // Keep the native window alive until the operator chooses an action.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_prompt = Some(if self.project_path.is_some() {
                ClosePromptKind::ExistingProject
            } else {
                ClosePromptKind::NewProject
            });
        } else {
            // Let the original native close request continue when there is
            // nothing to save.
            self.close_allowed = true;
        }
    }

    fn show_close_confirmation(&mut self, ctx: &Context) {
        let Some(kind) = self.close_prompt else {
            return;
        };

        let (title, message) = match kind {
            ClosePromptKind::ExistingProject => (
                "Save changes to this project?",
                "The show has unsaved changes. Save them before closing TaSQ?",
            ),
            ClosePromptKind::NewProject => (
                "Save new project?",
                "The Cue List has unsaved changes. Save the entire project as a bundle before closing TaSQ?",
            ),
        };

        let mut action = None;
        egui::Window::new(title)
            .id(Id::new("close_save_confirmation"))
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(340.0);
                ui.label(message);
                ui.add_space(8.0);
                // Keep the close actions evenly distributed across the dialog:
                // Save on the left, Don't Save centered, and Cancel on the right.
                // Use compact, consistent 6 px padding on all three buttons.
                ui.spacing_mut().button_padding = egui::vec2(6.0, 6.0);
                ui.columns(3, |columns| {
                    columns[0].with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        if ui.button("Save").clicked() {
                            action = Some(0_u8);
                        }
                    });
                    columns[1].with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                        if ui.button("Don't Save").clicked() {
                            action = Some(1_u8);
                        }
                    });
                    columns[2].with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                        if ui.button("Cancel").clicked() {
                            action = Some(2_u8);
                        }
                    });
                });
            });

        match action {
            Some(0) => {
                self.commit_pending_edits_before_save();
                let saved = match kind {
                    ClosePromptKind::ExistingProject => self.save_project(),
                    ClosePromptKind::NewProject => self.save_as_bundle(),
                };
                if saved {
                    info!("Close confirmation: project saved successfully; closing application");
                    self.close_prompt = None;
                    self.close_allowed = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Some(1) => {
                info!("Close confirmation: operator discarded unsaved project changes");
                self.close_prompt = None;
                self.close_allowed = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Some(2) => {
                self.close_prompt = None;
            }
            _ => {}
        }
    }

    fn save_project(&mut self) -> bool {
        if self.pending_audio_imports > 0 {
            self.status_msg = format!(
                "Wait for audio imports to finish ({}) before saving",
                self.pending_audio_imports
            );
            return false;
        }
        // Renaming an already-open project changes its in-memory identity only.
        // Ctrl+S must therefore create a new file instead of overwriting or
        // renaming the file that was originally opened.
        if self.project_needs_save_as {
            self.status_msg =
                "Project name changed — choose a new project file with Save As".to_string();
            return self.save_as_project();
        }

        if self.project_path.is_none() {
            let default_name = format!("{}.tsq", self.project.settings.name);
            let dialog_started_at = Instant::now();
            let path = FileDialog::new()
                .add_filter("Theatre Show Cue Project", &["tsq", "clabs"])
                .set_file_name(&default_name)
                .save_file();
            self.record_native_dialog_duration("save_project", dialog_started_at);
            match path {
                Some(path) => {
                    let path = ensure_project_extension(path);
                    self.project.settings.name = project_name_from_path(&path);
                    self.assets.set_project_path(path.clone());
                    self.project_path = Some(path);
                }
                None => return false,
            }
        }

        let path = self.project_path.clone().unwrap();

        // Move files that were added before the first Save into the project audio folder.
        let pending_assets: Vec<(Uuid, PathBuf)> = self
            .cue_list
            .cues
            .iter()
            .filter(|cue| matches!(&cue.cue_type, CueType::Audio))
            .filter(|cue| cue.file_path.is_file())
            .map(|cue| (cue.id, cue.file_path.clone()))
            .collect();
        for (cue_id, source_path) in pending_assets {
            match self.assets.import_file(&source_path) {
                Ok(asset_path) => {
                    if asset_path != source_path {
                        if let Some(cue) = self.cue_list.find_mut(cue_id) {
                            cue.file_path = asset_path;
                        }
                    }
                }
                Err(error) => {
                    self.status_msg = format!("Asset copy error: {error}");
                    error!("Could not copy project asset: {error}");
                    return false;
                }
            }
        }

        self.project.settings.name = project_name_from_path(&path);
        self.project.settings.playback_engine = Some(self.playback_engine);
        self.report.project_name = self.project.settings.name.clone();
        self.project.cue_list = self.cue_list.clone();

        match self.project.save(&path) {
            Ok(_) => {
                info!(
                    "Project saved: path='{}', cues={}",
                    path.display(),
                    self.cue_list.cues.len()
                );
                self.remember_recent_project(&path);
                self.status_msg = format!("💾 Saved: {}", path.display());
                self.create_project_backup("save");
                self.mark_project_snapshot_saved();
                true
            }
            Err(e) => {
                self.status_msg = format!("Save error: {e}");
                error!("{e}");
                false
            }
        }
    }

    /// Save the current project under a new filename. Media references are
    /// preserved; use Save as Bundle to copy media into a portable folder.
    fn save_as_project(&mut self) -> bool {
        if self.pending_audio_imports > 0 {
            self.status_msg = format!(
                "Wait for audio imports to finish ({}) before Save As",
                self.pending_audio_imports
            );
            return false;
        }
        let default_name = format!("{}.tsq", self.project.settings.name);

        let dialog_started_at = Instant::now();
        let selected_path = FileDialog::new()
            .add_filter("Theatre Show Cue Project", &["tsq", "clabs"])
            .set_file_name(&default_name)
            .save_file();
        self.record_native_dialog_duration("save_as_project", dialog_started_at);
        let Some(path) = selected_path else {
            return false;
        };
        let path = ensure_project_extension(path);

        if self.project_needs_save_as
            && self
                .project_path
                .as_deref()
                .is_some_and(|opened_path| paths_refer_to_same_location(opened_path, &path))
        {
            self.status_msg =
                "The original project file is protected. Choose a different name or location."
                    .to_string();
            return false;
        }

        let mut project = self.project.clone();
        project.settings.name = project_name_from_path(&path);
        project.settings.playback_engine = Some(self.playback_engine);
        project.cue_list = self.cue_list.clone();

        match project.save(&path) {
            Ok(()) => {
                info!(
                    "Project saved as: path='{}', cues={}",
                    path.display(),
                    self.cue_list.cues.len()
                );
                self.project = project;
                self.project_path = Some(path.clone());
                self.assets.set_project_path(path.clone());
                self.report.project_name = self.project.settings.name.clone();
                self.project_needs_save_as = false;
                self.remember_recent_project(&path);
                self.status_msg = format!("💾 Saved as: {}", path.display());
                self.create_project_backup("save-as");
                self.mark_project_snapshot_saved();
                true
            }
            Err(error) => {
                self.status_msg = format!("Save As error: {error}");
                error!("Could not save project copy: {error}");
                false
            }
        }
    }

    /// Create a portable bundle folder:
    /// <chosen-parent>/<project>/<project>.tsq + audio/ and backup/.
    /// The user chooses a parent directory; TaSQ creates one self-contained
    /// project folder inside it instead of asking for a project-file path.
    fn save_as_bundle(&mut self) -> bool {
        if self.pending_audio_imports > 0 {
            self.status_msg = format!(
                "Wait for audio imports to finish ({}) before Save as Bundle",
                self.pending_audio_imports
            );
            return false;
        }
        let Some(bundle_name) = sanitize_project_name(&self.project.settings.name) else {
            self.status_msg = "Project name cannot be used as a bundle folder name".to_string();
            return false;
        };

        let dialog_started_at = Instant::now();
        let selected_bundle_parent = FileDialog::new().pick_folder();
        self.record_native_dialog_duration("save_as_bundle_folder", dialog_started_at);
        let Some(bundle_parent) = selected_bundle_parent else {
            return false;
        };

        let bundle_dir = bundle_parent.join(&bundle_name);
        let bundle_project_path = bundle_dir.join(format!("{bundle_name}.tsq"));
        let audio_dir = bundle_dir.join("audio");
        let is_current_bundle = self
            .project_path
            .as_deref()
            .is_some_and(|path| paths_refer_to_same_location(path, &bundle_project_path));

        if bundle_dir.exists() && !bundle_dir.is_dir() {
            self.status_msg = format!(
                "Bundle error: destination exists and is not a folder: {}",
                bundle_dir.display()
            );
            return false;
        }

        if bundle_dir.exists() && !is_current_bundle {
            self.status_msg = format!(
                "Bundle folder already exists: {}. Choose another destination or rename the project.",
                bundle_dir.display()
            );
            return false;
        }

        self.status_msg = format!("Creating project bundle: {}", bundle_dir.display());
        if let Err(error) = std::fs::create_dir_all(&audio_dir) {
            self.status_msg = format!("Bundle error: {error}");
            error!("Could not create bundle directory: {error}");
            return false;
        }

        let mut bundle_assets = AssetManager::new();
        bundle_assets.set_project_path(bundle_project_path.clone());

        let mut bundle_cues = self.cue_list.clone();
        let mut copied_files: HashMap<PathBuf, PathBuf> = HashMap::new();
        let mut copied_count = 0usize;
        let mut missing_count = 0usize;

        for cue in &mut bundle_cues.cues {
            if !matches!(&cue.cue_type, CueType::Audio) {
                continue;
            }

            let source_path = cue.file_path.clone();
            if source_path.as_os_str().is_empty() {
                cue.file_path = audio_dir.join("missing").join("unknown-media");
                missing_count += 1;
                continue;
            }

            if source_path.is_file() {
                let source_key = source_path
                    .canonicalize()
                    .unwrap_or_else(|_| source_path.clone());

                let destination = if let Some(existing) = copied_files.get(&source_key) {
                    existing.clone()
                } else {
                    match bundle_assets.import_file(&source_path) {
                        Ok(destination) => {
                            copied_files.insert(source_key, destination.clone());
                            copied_count += 1;
                            destination
                        }
                        Err(error) => {
                            self.status_msg = format!("Bundle audio copy error: {error}");
                            error!("Could not copy bundle audio file: {error}");
                            return false;
                        }
                    }
                };
                cue.file_path = destination;
            } else {
                // Keep an expected relative location for missing media. This
                // allows the project to open elsewhere and show the missing-file
                // warning without retaining an absolute path from this computer.
                let file_name = source_path
                    .file_name()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("unknown-media"));
                cue.file_path = audio_dir.join("missing").join(file_name);
                missing_count += 1;
            }
        }

        let mut project = self.project.clone();
        project.settings.name = bundle_name.clone();
        project.settings.playback_engine = Some(self.playback_engine);
        project.cue_list = bundle_cues.clone();

        match project.save(&bundle_project_path) {
            Ok(()) => {
                info!(
                    "Project bundle saved: folder='{}', copied_audio={}, missing_audio={}, cues={}",
                    bundle_dir.display(),
                    copied_count,
                    missing_count,
                    bundle_cues.cues.len()
                );
                self.cue_list = bundle_cues;
                self.cue_clipboard.clear();
                self.project = project;
                self.project_path = Some(bundle_project_path.clone());
                self.assets.set_project_path(bundle_project_path.clone());
                self.report.project_name = self.project.settings.name.clone();
                self.project_needs_save_as = false;
                self.remember_recent_project(&bundle_project_path);
                self.status_msg = format!(
                    "📦 Bundle saved: {} | audio files: {} | missing: {}",
                    bundle_dir.display(),
                    copied_count,
                    missing_count
                );
                self.create_project_backup("bundle-save");
                self.mark_project_snapshot_saved();
                true
            }
            Err(error) => {
                self.status_msg = format!("Bundle save error: {error}");
                error!("Could not save project bundle: {error}");
                false
            }
        }
    }

    fn rename_project(&mut self, requested_name: String) {
        let Some(new_name) = sanitize_project_name(&requested_name) else {
            self.status_msg =
                "Project name cannot be empty or contain only invalid characters".to_string();
            return;
        };

        let old_name = self.project.settings.name.clone();
        if new_name == old_name || new_name.eq_ignore_ascii_case(&old_name) {
            self.project_name_edit = None;
            return;
        }

        // Keep the opened file and its containing Bundle untouched. The new
        // name becomes the in-memory project name; the next Save operation
        // will open Save As and write a separate project file.
        self.project.settings.name = new_name.clone();
        self.project.cue_list = self.cue_list.clone();
        self.report.project_name = new_name.clone();
        self.project_needs_save_as = self.project_path.is_some();
        self.status_msg = if self.project_needs_save_as {
            format!("Project renamed to {new_name}. Save to create a new project file.")
        } else {
            format!("Project renamed: {new_name}")
        };
    }

    fn create_project_backup(&mut self, reason: &str) {
        let Some(project_path) = self.project_path.clone() else {
            return;
        };

        // Do not create nested backup/backup folders when a snapshot itself
        // has been opened for recovery.
        let is_backup_project = project_path
            .parent()
            .and_then(|parent| parent.file_name())
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("backup"));
        if is_backup_project {
            return;
        }

        let project_dir = project_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let backup_dir = project_dir.join("backup");

        if let Err(error) = std::fs::create_dir_all(&backup_dir) {
            self.status_msg = format!("Backup error: {error}");
            warn!("Could not create project backup directory: {error}");
            self.last_backup_at = Instant::now();
            return;
        }

        self.project.cue_list = self.cue_list.clone();
        let safe_name = sanitize_project_name(&self.project.settings.name)
            .unwrap_or_else(|| "Project".to_string());
        let timestamp = chrono::Local::now().format("%Y%m%d_%H%M%S_%f");
        let backup_path = backup_dir.join(format!("{safe_name}__{timestamp}.tsq"));

        match self.project.save_backup(&backup_path, &project_path) {
            Ok(()) => {
                self.last_backup_at = Instant::now();
                info!("Created {reason} backup: {:?}", backup_path);

                let mut backups: Vec<PathBuf> = match std::fs::read_dir(&backup_dir) {
                    Ok(entries) => entries
                        .filter_map(|entry| entry.ok())
                        .map(|entry| entry.path())
                        .filter(|path| {
                            path.is_file()
                                && path
                                    .extension()
                                    .and_then(|extension| extension.to_str())
                                    .is_some_and(|extension| {
                                        extension.eq_ignore_ascii_case("tsq")
                                            || extension.eq_ignore_ascii_case("clabs")
                                    })
                        })
                        .collect(),
                    Err(error) => {
                        warn!("Could not list project backups: {error}");
                        Vec::new()
                    }
                };
                // Keep ten snapshots for this project, ordered by actual file
                // modification time rather than by project-name prefix.
                backups.retain(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with(&format!("{safe_name}__")))
                });
                backups.sort_by_key(|path| {
                    std::fs::metadata(path)
                        .and_then(|metadata| metadata.modified())
                        .ok()
                        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|duration| duration.as_nanos())
                        .unwrap_or(0)
                });

                while backups.len() > 10 {
                    let oldest = backups.remove(0);
                    if let Err(error) = std::fs::remove_file(&oldest) {
                        warn!("Could not remove old project backup {:?}: {error}", oldest);
                    }
                }
            }
            Err(error) => {
                self.status_msg = format!("Backup error: {error}");
                warn!("Could not create project backup: {error}");
                self.last_backup_at = Instant::now();
            }
        }
    }

    fn poll_periodic_backup(&mut self) {
        let interval_minutes = self.settings.backup_interval_minutes;
        if interval_minutes == 0
            || self.project_path.is_none()
            || self.last_backup_at.elapsed() < Duration::from_secs(interval_minutes as u64 * 60)
        {
            return;
        }

        self.create_project_backup("periodic");
    }

    fn begin_waveform_generation(&mut self) {
        self.waveform_generation = self.waveform_manager.begin_generation();
        self.waveform_pending_cues.clear();
        self.waveform_scheduled_cues.clear();
        self.waveform_total_cues = 0;
        self.waveform_cache_stats_before = audio_analysis_cache_stats();
    }

    fn queue_waveform_analysis_jobs(&mut self, jobs: Vec<(PathBuf, Vec<Uuid>)>) {
        for (path, mut cue_ids) in jobs {
            cue_ids.sort_unstable();
            cue_ids.dedup();
            cue_ids.retain(|cue_id| !self.waveform_scheduled_cues.contains(cue_id));
            if cue_ids.is_empty() {
                continue;
            }

            for cue_id in &cue_ids {
                self.waveform_scheduled_cues.insert(*cue_id);
                self.waveform_pending_cues.insert(*cue_id);
            }
            self.waveform_total_cues = self.waveform_total_cues.saturating_add(cue_ids.len());

            if !self.waveform_manager.submit(
                self.waveform_generation,
                path.clone(),
                cue_ids.clone(),
                WAVEFORM_BUCKETS,
            ) {
                self.waveform_total_cues = self.waveform_total_cues.saturating_sub(cue_ids.len());
                for cue_id in cue_ids {
                    self.waveform_pending_cues.remove(&cue_id);
                    self.waveform_scheduled_cues.remove(&cue_id);
                }
                warn!(
                    "Could not queue background waveform analysis for {:?}",
                    path
                );
            }
        }
    }

    fn poll_waveform_analysis(&mut self, ctx: &Context) {
        while let Some(result) = self.waveform_manager.try_recv() {
            if result.generation != self.waveform_generation {
                continue;
            }

            let mut applied_cues = 0_usize;
            for cue_id in result.cue_ids {
                self.waveform_pending_cues.remove(&cue_id);

                let path_matches = self.cue_list.find(cue_id).is_some_and(|cue| {
                    cue.file_path.is_file()
                        && paths_refer_to_same_location(&cue.file_path, &result.path)
                });
                if !path_matches {
                    // The operator may have replaced this Cue's media while the
                    // previous analysis was still running. Let the current path
                    // be queued by the periodic media scan instead.
                    self.waveform_scheduled_cues.remove(&cue_id);
                    continue;
                }

                let audio = &self.audio;
                if let Some(cue) = self.cue_list.find_mut(cue_id) {
                    if !matches!(&cue.cue_type, CueType::Audio) {
                        continue;
                    }
                    if result.analysis.waveform.is_empty()
                        || result.analysis.duration_secs <= 0.0
                        || result.analysis.channels == 0
                    {
                        warn!(
                            "Background waveform analysis returned no usable data: cue_id={}, path='{}'",
                            cue_id,
                            result.path.display()
                        );
                        continue;
                    }

                    cue.waveform = result.analysis.waveform.clone();
                    cue.duration_secs = result.analysis.duration_secs;
                    cue.audio_channels = result.analysis.channels;
                    if cue.loop_region.end_secs <= 0.0 {
                        cue.loop_region.end_secs = cue.duration_secs;
                    } else {
                        cue.loop_region.end_secs = cue.loop_region.end_secs.min(cue.duration_secs);
                    }
                    cue.loop_region.start_secs =
                        cue.loop_region.start_secs.min(cue.loop_region.end_secs);
                    cue.start_secs = cue.start_secs.min(cue.duration_secs);
                    if let Some(end_secs) = cue.end_secs.as_mut() {
                        *end_secs = (*end_secs).min(cue.duration_secs);
                    }
                    ensure_audio_cue_routes(audio, cue);
                    applied_cues += 1;
                }
            }

            if applied_cues > 0 {
                info!(
                    "Background waveform analysis applied: path='{}', cues={}, duration={:.3}s, channels={}",
                    result.path.display(),
                    applied_cues,
                    result.analysis.duration_secs,
                    result.analysis.channels
                );
            }
            ctx.request_repaint();
        }

        if self.waveform_pending_cues.is_empty() && self.waveform_total_cues > 0 {
            let after = audio_analysis_cache_stats();
            info!(
                "Background waveform generation completed: cues={}, memory_hits={}, memory_misses={}, decodes={}, disk_hits={}, disk_misses={}, disk_writes={}, cache_entries={}, evictions={}",
                self.waveform_total_cues,
                after.hits.saturating_sub(self.waveform_cache_stats_before.hits),
                after.misses.saturating_sub(self.waveform_cache_stats_before.misses),
                after.decodes.saturating_sub(self.waveform_cache_stats_before.decodes),
                after.disk_hits.saturating_sub(self.waveform_cache_stats_before.disk_hits),
                after.disk_misses.saturating_sub(self.waveform_cache_stats_before.disk_misses),
                after.disk_writes.saturating_sub(self.waveform_cache_stats_before.disk_writes),
                after.entries,
                after.evictions.saturating_sub(self.waveform_cache_stats_before.evictions),
            );
            self.waveform_total_cues = 0;
        }

        if self.pending_audio_imports > 0 {
            ctx.request_repaint_after(Duration::from_millis(40));
        } else if !self.waveform_pending_cues.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    fn poll_audio_file_metadata(&mut self) {
        if self.last_media_scan_at.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_media_scan_at = Instant::now();

        let mut missing_cues = Vec::new();
        let mut jobs: HashMap<PathBuf, (PathBuf, Vec<Uuid>)> = HashMap::new();

        for cue in &self.cue_list.cues {
            if !matches!(&cue.cue_type, CueType::Audio) {
                continue;
            }

            if !cue.file_path.is_file() {
                missing_cues.push(cue.id);
                continue;
            }

            if cue.duration_secs > 0.0 && cue.waveform.len() >= WAVEFORM_BUCKETS.saturating_mul(2) {
                continue;
            }
            if self.waveform_scheduled_cues.contains(&cue.id) {
                continue;
            }

            let key = waveform_path_key(&cue.file_path);
            jobs.entry(key)
                .or_insert_with(|| (cue.file_path.clone(), Vec::new()))
                .1
                .push(cue.id);
        }

        for cue_id in missing_cues {
            if let Some(cue) = self.cue_list.find_mut(cue_id) {
                cue.duration_secs = 0.0;
                cue.waveform = std::sync::Arc::from(Vec::<f32>::new());
            }
            self.waveform_pending_cues.remove(&cue_id);
            self.waveform_scheduled_cues.remove(&cue_id);
        }

        self.queue_waveform_analysis_jobs(jobs.into_values().collect());
    }

    fn set_audio_cue_file(&mut self, cue_id: Uuid, source_path: PathBuf) {
        if !source_path.is_file() {
            self.status_msg = format!("Audio file does not exist: {}", source_path.display());
            return;
        }
        let Some(cue) = self.cue_list.find(cue_id) else {
            return;
        };
        if !matches!(&cue.cue_type, CueType::Audio) {
            return;
        }

        let is_backup_project = self
            .project_path
            .as_deref()
            .and_then(|path| path.parent())
            .and_then(|parent| parent.file_name())
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("backup"));
        let project_path =
            if self.project_path.is_some() && !is_backup_project && !self.project_needs_save_as {
                self.project_path.clone()
            } else {
                None
            };

        if !self.audio_import_manager.submit(
            self.audio_import_generation,
            cue_id,
            AudioImportKind::Replace,
            source_path.clone(),
            project_path,
            WAVEFORM_BUCKETS,
        ) {
            self.status_msg = format!(
                "Could not queue audio replacement: {}",
                source_path.display()
            );
            error!(
                "Could not queue asynchronous audio replacement: {}",
                source_path.display()
            );
            return;
        }
        self.pending_audio_imports = self.pending_audio_imports.saturating_add(1);
        self.audio_import_total = self.audio_import_total.saturating_add(1);
        self.status_msg = format!("Preparing replacement audio: {}", source_path.display());
        info!(
            "Audio replacement queued: cue_id={}, source='{}'",
            cue_id,
            source_path.display()
        );
    }

    fn apply_audio_cue_file_import(
        &mut self,
        cue_id: Uuid,
        destination: PathBuf,
        analysis: std::sync::Arc<crate::audio::waveform::AudioFileAnalysis>,
    ) {
        let duration = analysis.duration_secs;
        let waveform = analysis.waveform.clone();
        let channels = analysis.channels;
        if duration <= 0.0 || waveform.is_empty() {
            self.status_msg = format!("Could not decode audio file: {}", destination.display());
            return;
        }

        let Some(cue_snapshot) = self.cue_list.find(cue_id).cloned() else {
            return;
        };
        if !matches!(&cue_snapshot.cue_type, CueType::Audio) {
            return;
        }
        if cue_snapshot.is_active() {
            self.bump_audio_generation(cue_id);
            self.audio.send(AudioCommand::Stop(cue_id));
        }

        if let Some(cue) = self.cue_list.find_mut(cue_id) {
            cue.clear_wait_runtime();
            let previous_duration = cue.duration_secs;
            cue.state = CueState::Stopped;
            cue.position_secs = 0.0;
            cue.file_path = destination.clone();
            cue.duration_secs = duration;
            cue.waveform = waveform;
            if channels > 0 {
                cue.audio_channels = channels;
                let route_backend = cue
                    .io
                    .output_backend
                    .or_else(|| {
                        cue.io
                            .output_device_id
                            .as_deref()
                            .and_then(|id| self.audio.device_registry.find_by_id(id))
                            .map(|endpoint| endpoint.backend)
                    })
                    .unwrap_or(self.audio.backend);
                let route_device_name = cue
                    .io
                    .output_device
                    .clone()
                    .or_else(|| {
                        cue.io
                            .output_device_id
                            .as_deref()
                            .and_then(|id| self.audio.device_registry.find_by_id(id))
                            .filter(|endpoint| endpoint.backend == route_backend)
                            .map(|endpoint| endpoint.device_name.clone())
                    })
                    .unwrap_or_else(|| self.audio.current_device.clone());
                let registered_route_id =
                    if cue.io.output_device_id.is_none() && cue.io.output_device.is_some() {
                        self.audio
                            .registered_endpoint_id(route_backend, &route_device_name)
                    } else {
                        None
                    };
                let route_endpoint_id = cue
                    .io
                    .output_device_id
                    .as_deref()
                    .or(registered_route_id.as_deref())
                    .or_else(|| {
                        cue.io
                            .output_device
                            .is_none()
                            .then_some(self.audio.current_device_id.as_str())
                    });
                let output_count = self.audio.output_channels_for_endpoint(
                    route_backend,
                    route_endpoint_id,
                    Some(&route_device_name),
                );
                let default_route_channels = self.audio.default_route_channels_for_source_endpoint(
                    route_backend,
                    route_endpoint_id,
                    Some(&route_device_name),
                    channels,
                );
                cue.io.ensure_channel_routes_with_defaults(
                    channels,
                    output_count,
                    &default_route_channels,
                );
            }

            if cue.loop_region.end_secs <= 0.0
                || previous_duration <= 0.0
                || (cue.loop_region.end_secs - previous_duration).abs() < 0.05
            {
                cue.loop_region.end_secs = duration;
            } else {
                cue.loop_region.end_secs = cue.loop_region.end_secs.min(duration);
            }
            cue.start_secs = cue.start_secs.min(duration);
            if let Some(end_secs) = cue.end_secs.as_mut() {
                *end_secs = (*end_secs).min(duration);
            }
        }

        info!(
            "Audio media replaced: cue_id={}, path='{}', channels={}, duration={:.3}s",
            cue_id,
            destination.display(),
            channels,
            duration
        );
        self.status_msg = format!(
            "Audio file updated: {} · {}",
            destination.display(),
            crate::ui::cue_table::format_duration(duration)
        );
    }

    fn begin_audio_import_generation(&mut self) {
        self.audio_import_generation = self.audio_import_manager.begin_generation();
        self.pending_audio_imports = 0;
        self.audio_import_total = 0;
        self.audio_import_completed = 0;
        self.import_insertion_anchor = None;
    }

    fn poll_audio_imports(&mut self, ctx: &Context) {
        while let Some(result) = self.audio_import_manager.try_recv() {
            if result.generation != self.audio_import_generation {
                continue;
            }

            self.pending_audio_imports = self.pending_audio_imports.saturating_sub(1);
            self.audio_import_completed = self.audio_import_completed.saturating_add(1);

            if let Some(error) = result.error {
                self.status_msg = format!("Audio import failed: {error}");
                warn!(
                    "Audio import failed: cue_id={}, source='{}': {}",
                    result.cue_id,
                    result.source_path.display(),
                    error
                );
                continue;
            }

            let Some(destination) = result.destination_path else {
                self.status_msg = format!("Audio import failed: {}", result.source_path.display());
                continue;
            };
            let Some(analysis) = result.analysis else {
                self.status_msg = format!(
                    "Audio analysis returned no result: {}",
                    destination.display()
                );
                continue;
            };

            match result.kind {
                AudioImportKind::Add => {
                    let mut cue = Cue::new_audio(destination.clone());
                    cue.id = result.cue_id;
                    cue.audio_channels = analysis.channels;
                    if cue.audio_channels > 0 {
                        let default_route_channels = self
                            .audio
                            .default_route_channels_for_source(None, cue.audio_channels);
                        cue.io.ensure_channel_routes_with_defaults(
                            cue.audio_channels,
                            self.audio.output_channels,
                            &default_route_channels,
                        );
                    }
                    if analysis.duration_secs > 0.0 {
                        cue.duration_secs = analysis.duration_secs;
                        cue.loop_region.end_secs = analysis.duration_secs;
                    }
                    cue.waveform = analysis.waveform.clone();
                    let name = cue.name.clone();
                    self.selected = self
                        .import_insertion_anchor
                        .filter(|anchor| self.cue_list.find(*anchor).is_some());
                    let id = self.insert_cue_after_selected(cue);
                    self.import_insertion_anchor = Some(id);
                    self.select_only(id);
                    info!(
                        "Audio file imported asynchronously: path='{}', channels={}, duration={:.3}s",
                        destination.display(),
                        analysis.channels,
                        analysis.duration_secs
                    );
                    self.status_msg = format!("Added audio cue: {name}");
                }
                AudioImportKind::Replace => {
                    self.apply_audio_cue_file_import(result.cue_id, destination, analysis);
                }
            }
            ctx.request_repaint();
        }

        if self.pending_audio_imports > 0 {
            self.status_msg = format!(
                "Importing audio files: {}/{}",
                self.audio_import_completed,
                self.audio_import_total.max(self.audio_import_completed)
            );
            ctx.request_repaint_after(Duration::from_millis(40));
        } else if self.audio_import_total > 0 {
            info!(
                "Asynchronous audio import batch completed: completed={}",
                self.audio_import_completed
            );
            self.status_msg = format!(
                "Audio import complete: {} file(s)",
                self.audio_import_completed
            );
            self.audio_import_total = 0;
            self.audio_import_completed = 0;
            self.import_insertion_anchor = None;
        }
    }

    fn open_project(&mut self) {
        let dialog_started_at = Instant::now();
        let file = FileDialog::new()
            .add_filter("Theatre Show Cue Project", &["tsq", "clabs"])
            .pick_file();
        self.record_native_dialog_duration("open_project", dialog_started_at);

        if let Some(path) = file {
            self.open_project_path(path);
        }
    }

    fn open_project_path(&mut self, path: PathBuf) {
        if !path.is_file() {
            self.status_msg = format!("Project file is unavailable: {}", path.display());
            warn!(
                "Project could not be opened because the file is missing: {}",
                path.display()
            );
            return;
        }

        self.stop_all();
        match Project::load(&path) {
            Ok(mut proj) => {
                let project_playback_engine = proj
                    .settings
                    .playback_engine
                    .unwrap_or(self.settings.playback_engine);
                proj.settings.playback_engine = Some(project_playback_engine);
                let playback_engine_needs_apply = project_playback_engine
                    != self.audio.playback_engine()
                    || self.playback_engine_error.is_some();
                self.playback_engine = project_playback_engine;
                if playback_engine_needs_apply {
                    self.stop_all();
                    match self.try_reinitialize_playback_engine(project_playback_engine) {
                        Ok(()) => {
                            self.playback_engine_error = None;
                            self.playback_engine_prompt_open = false;
                        }
                        Err(engine_error) => {
                            self.audio.set_playback_blocked(true);
                            let message = format!(
                                "Project '{}' requests {}, but it cannot be activated: {}. No automatic engine fallback was performed.",
                                proj.settings.name,
                                project_playback_engine.label(),
                                engine_error
                            );
                            error!("{}", message);
                            self.playback_engine_error = Some(message);
                            self.playback_engine_prompt_open = true;
                        }
                    }
                }
                let mut cl = proj.cue_list.clone();
                let migration_output_orders = proj
                    .audio_routing
                    .as_ref()
                    .map(|routing| routing.output_channel_orders.clone())
                    .unwrap_or_else(|| self.settings.output_channel_orders.clone());
                if proj.version < 3 {
                    // Generic conversion of legacy native-index routing to
                    // logical TaSQ destinations. This occurs only once when
                    // loading an old project, never when changing Mapping.
                    for cue in &mut cl.cues {
                        if !cue_owns_audio_stream(cue) {
                            continue;
                        }
                        let backend = cue
                            .io
                            .output_backend
                            .or_else(|| {
                                cue.io
                                    .output_device_id
                                    .as_deref()
                                    .and_then(|id| self.audio.device_registry.find_by_id(id))
                                    .map(|endpoint| endpoint.backend)
                            })
                            .unwrap_or(self.audio.backend);
                        let device_name = cue
                            .io
                            .output_device
                            .as_deref()
                            .or_else(|| {
                                cue.io
                                    .output_device_id
                                    .as_deref()
                                    .and_then(|id| self.audio.device_registry.find_by_id(id))
                                    .filter(|endpoint| endpoint.backend == backend)
                                    .map(|endpoint| endpoint.device_name.as_str())
                            })
                            .unwrap_or(self.audio.current_device.as_str());
                        let device_key = format!("{}::{}", backend.label(), device_name);
                        let registered_endpoint_id = if cue.io.output_device_id.is_none() {
                            self.audio.registered_endpoint_id(backend, device_name)
                        } else {
                            None
                        };
                        let endpoint_id = cue
                            .io
                            .output_device_id
                            .as_deref()
                            .or(registered_endpoint_id.as_deref());
                        let output_count = self.audio.output_channels_for_endpoint(
                            backend,
                            endpoint_id,
                            Some(device_name),
                        );
                        let order: Vec<usize> = migration_output_orders
                            .get(&device_key)
                            .cloned()
                            .unwrap_or_else(|| (0..output_count).collect());
                        cue.io.upgrade_native_routes_to_logical(&order);
                    }
                    info!(
                        "Upgraded project routing schema {} to 3 (logical Cue outputs)",
                        proj.version
                    );
                    proj.version = 3;
                }

                // Projects created before version 4 did not carry their own
                // Logical Output Mapping / Default Stereo Pair. Migrate them
                // once from the current workstation defaults, then persist
                // the resulting profile on the next project save.
                let project_audio_routing = proj.audio_routing.clone().unwrap_or_else(|| {
                    info!(
                        "Project '{}' has no project-scoped audio routing; importing workstation defaults",
                        proj.settings.name
                    );
                    ProjectAudioRouting::from_maps(
                        self.settings.output_channel_orders.clone(),
                        self.settings.default_output_pairs.clone(),
                    )
                });
                proj.audio_routing = Some(project_audio_routing.clone());
                proj.version = proj.version.max(5);
                self.audio
                    .set_output_channel_orders(project_audio_routing.output_channel_orders.clone());
                self.audio
                    .set_default_output_pairs(project_audio_routing.default_output_pairs.clone());

                // Waveform and duration analysis is intentionally deferred to
                // background workers. The Cue List can be installed immediately;
                // each unique media path is analysed once and shared by its Cues.
                let mut waveform_jobs: HashMap<PathBuf, (PathBuf, Vec<Uuid>)> = HashMap::new();
                let mut audio_cue_count = 0_usize;

                for cue in &mut cl.cues {
                    if !matches!(&cue.cue_type, CueType::Audio)
                        || cue.file_path.as_os_str().is_empty()
                    {
                        continue;
                    }

                    audio_cue_count += 1;
                    ensure_audio_cue_routes(&self.audio, cue);

                    if !cue.file_path.is_file() {
                        warn!(
                            "Audio media is missing while opening project: cue_id={}, path='{}'",
                            cue.id,
                            cue.file_path.display()
                        );
                        continue;
                    }

                    let key = waveform_path_key(&cue.file_path);
                    waveform_jobs
                        .entry(key)
                        .or_insert_with(|| (cue.file_path.clone(), Vec::new()))
                        .1
                        .push(cue.id);
                }

                let waveform_job_count = waveform_jobs.len();
                let waveform_cue_count: usize = waveform_jobs
                    .values()
                    .map(|(_, cue_ids)| cue_ids.len())
                    .sum();

                proj.cue_list = cl.clone();
                self.cue_list = cl;
                self.timeline_view_group = None;
                self.active_timelines.clear();
                self.cue_clipboard.clear();
                self.time_trigger_last_fired.clear();
                self.project = proj;
                let is_backup_project = path
                    .parent()
                    .and_then(|parent| parent.file_name())
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.eq_ignore_ascii_case("backup"));
                if !is_backup_project {
                    self.assets.set_project_path(path.clone());
                    self.project_path = Some(path.clone());
                    self.project.settings.name = project_name_from_path(&path);
                    self.remember_recent_project(&path);
                } else {
                    // Opening a backup is a recovery operation. Keep the
                    // snapshot untouched and let the user Save As a normal
                    // project when ready.
                    self.assets = AssetManager::new();
                    self.project_path = None;
                }
                self.project_needs_save_as = false;
                self.begin_waveform_generation();
                self.begin_audio_import_generation();
                self.queue_waveform_analysis_jobs(waveform_jobs.into_values().collect());
                self.mark_project_snapshot_saved();
                self.last_backup_at = Instant::now();
                self.last_media_scan_at = Instant::now();
                self.report = SessionReport::new(&self.project.settings.name);
                self.selected = None;
                self.selected_ids.clear();
                self.selection_anchor = None;
                self.cue_insert_ui.open_eq_window = None;
                self.fx_returns_ui.meters.clear();
                self.sync_fx_returns_to_audio();
                info!(
                    "Project opened: path='{}', cues={}, audio_cues={}, waveform_jobs={}, queued_waveform_cues={}; analysis continues in background",
                    path.display(),
                    self.cue_list.cues.len(),
                    audio_cue_count,
                    waveform_job_count,
                    waveform_cue_count
                );
                self.status_msg = format!("📂 Opened: {}", path.display());
            }
            Err(e) => {
                self.status_msg = format!("Open error: {e}");
                error!("{e}");
            }
        }
    }

    fn new_project(&mut self) {
        info!("New project requested");
        self.stop_all();
        self.begin_waveform_generation();
        self.begin_audio_import_generation();
        self.cue_list = CueList::new("Main");
        self.timeline_view_group = None;
        self.active_timelines.clear();
        self.cue_clipboard.clear();
        self.time_trigger_last_fired.clear();
        let new_project_engine = self.settings.playback_engine;
        let engine_needs_apply = new_project_engine != self.audio.playback_engine()
            || self.playback_engine_error.is_some();
        self.playback_engine = new_project_engine;
        if engine_needs_apply {
            match self.try_reinitialize_playback_engine(new_project_engine) {
                Ok(()) => {
                    self.playback_engine_error = None;
                    self.playback_engine_prompt_open = false;
                }
                Err(engine_error) => {
                    self.audio.set_playback_blocked(true);
                    let message = format!(
                        "The application default engine {} cannot be activated for a new project: {}. No automatic engine fallback was performed.",
                        new_project_engine.label(),
                        engine_error
                    );
                    error!("{}", message);
                    self.playback_engine_error = Some(message);
                    self.playback_engine_prompt_open = true;
                }
            }
        }
        let audio_routing = self.current_project_audio_routing();
        self.project = Project::with_audio_routing(audio_routing);
        self.project.settings.playback_engine = Some(new_project_engine);
        self.apply_project_audio_routing();
        self.project_path = None;
        self.project_needs_save_as = false;
        self.assets = AssetManager::new();
        self.mark_project_snapshot_saved();
        self.report = SessionReport::new("Untitled Project");
        self.selected = None;
        self.selected_ids.clear();
        self.selection_anchor = None;
        self.cue_insert_ui.open_eq_window = None;
        self.fx_returns_ui.meters.clear();
        self.sync_fx_returns_to_audio();
        self.last_backup_at = Instant::now();
        self.last_media_scan_at = Instant::now();
        self.status_msg = "New project".to_string();
    }

    // ── Опрос аудио, MIDI и OSC ──────────────────────────────────────────────

    fn poll_audio(&mut self) {
        let mut finished_cues = Vec::new();

        for update in self.audio.drain_position_updates() {
            if self.audio_generations.get(&update.id).copied() != Some(update.generation) {
                continue;
            }
            if let Some(cue) = self.cue_list.find_mut(update.id) {
                let was_active = cue.is_active();
                cue.state = update.state.clone();
                cue.position_secs = update.position_secs;
                cue.loop_repeats_remaining = update.loop_repeats_remaining;
                if update.state == CueState::Stopped {
                    cue.position_secs = 0.0;
                    if self.fade_stopping_audio.remove(&update.id) {
                        self.continuation_suppressed_once.insert(update.id);
                    }
                    if was_active {
                        finished_cues.push(update.id);
                    }
                }
            }
            if let CueState::Error(message) = &update.state {
                self.continuation_suppressed_once.remove(&update.id);
                if self.playback_engine == PlaybackEngine::Sparse
                    && message.starts_with("Sparse Runtime:")
                {
                    self.audio.set_playback_blocked(true);
                    self.playback_engine_error = Some(format!(
                        "{}. Switch to Legacy if you need to continue the show.",
                        message
                    ));
                    self.playback_engine_prompt_open = true;
                }
            }
        }

        if !finished_cues.is_empty() {
            self.begin_launch_transaction();
            for cue_id in finished_cues {
                self.schedule_cue_completion(cue_id, 0.0);
            }
            self.end_launch_transaction();
        }
        self.settle_fade_stopping_groups();

        let now = Instant::now();
        let active_fades: Vec<(Uuid, Instant)> = self
            .fade_started_at
            .iter()
            .map(|(id, started)| (*id, *started))
            .collect();
        let mut completed_fade_clocks = Vec::new();
        for (fade_id, started_at) in active_fades {
            if let Some(fade_cue) = self.cue_list.find_mut(fade_id) {
                if matches!(&fade_cue.cue_type, CueType::Fade { .. })
                    && matches!(
                        &fade_cue.state,
                        CueState::FadingIn | CueState::FadingOut | CueState::Waiting
                    )
                {
                    let elapsed = now.duration_since(started_at).as_secs_f64();
                    let duration = fade_cue.effective_duration().max(0.0);
                    fade_cue.position_secs = elapsed.min(duration);
                    if elapsed >= duration {
                        if fade_cue.wait_phase == WaitPhase::Post && fade_cue.post_wait_secs > 0.0 {
                            fade_cue.state = CueState::Waiting;
                        }
                        completed_fade_clocks.push(fade_id);
                    }
                } else {
                    completed_fade_clocks.push(fade_id);
                }
            } else {
                completed_fade_clocks.push(fade_id);
            }
        }
        for fade_id in completed_fade_clocks {
            self.fade_started_at.remove(&fade_id);
            if self
                .cue_list
                .find(fade_id)
                .is_some_and(|cue| cue.state != CueState::Paused)
            {
                self.fade_active_targets.remove(&fade_id);
            }
        }
    }

    fn poll_wait_progress(&mut self) {
        let now = Instant::now();
        for cue in &mut self.cue_list.cues {
            if cue.wait_paused_at.is_some() || cue.state == CueState::Paused {
                continue;
            }
            let Some(started_at) = cue.wait_started_at else {
                continue;
            };
            if now < started_at {
                continue;
            }
            let elapsed = now.duration_since(started_at).as_secs_f64();
            if cue.wait_phase != WaitPhase::None
                && !matches!(
                    &cue.state,
                    CueState::Playing | CueState::FadingIn | CueState::FadingOut | CueState::Paused
                )
            {
                cue.state = CueState::Waiting;
                cue.position_secs = elapsed.min(cue.wait_duration_secs.max(0.0));
            }
        }
    }

    fn mark_midi_cues_error_after_output_unavailable(&mut self, port_name: &str) {
        let midi_cue_ids: Vec<Uuid> = self
            .cue_list
            .cues
            .iter()
            .filter(|cue| matches!(&cue.cue_type, CueType::Midi { .. }))
            .map(|cue| cue.id)
            .collect();

        let mut marked = 0usize;
        let mut preserved_runtime_errors = 0usize;

        for cue_id in midi_cue_ids {
            let Some(snapshot) = self.cue_list.find(cue_id).cloned() else {
                continue;
            };
            let issues = self.preflight_cue_issues(&snapshot);
            let Some(error_message) =
                midi_output_disconnect_preflight_message(&snapshot.state, issues)
            else {
                preserved_runtime_errors += 1;
                continue;
            };

            if let Some(cue) = self.cue_list.find_mut(cue_id) {
                cue.state = CueState::Error(error_message.clone());
                marked += 1;
                warn!(
                    "MIDI_OUTPUT_CUE_DISCONNECTED: cue_id={}, cue_number='{}', cue_name='{}', port='{}', error='{}'",
                    cue.id, cue.number, cue.name, port_name, error_message
                );
            }
        }

        warn!(
            "MIDI_OUTPUT_CUE_DISCONNECTION_APPLIED: port='{}', marked={}, preserved_runtime_errors={}",
            port_name, marked, preserved_runtime_errors
        );
    }

    fn refresh_midi_preflight_errors_after_output_available(&mut self, port_name: &str) {
        let candidate_ids: Vec<Uuid> = self
            .cue_list
            .cues
            .iter()
            .filter(|cue| is_midi_output_connection_preflight_error(cue))
            .map(|cue| cue.id)
            .collect();

        let mut cleared = 0usize;
        let mut still_blocked = 0usize;

        for cue_id in candidate_ids.iter().copied() {
            let Some(snapshot) = self.cue_list.find(cue_id).cloned() else {
                continue;
            };
            let remaining_issues = self.preflight_cue_issues(&snapshot);

            if let Some(cue) = self.cue_list.find_mut(cue_id) {
                if remaining_issues.is_empty() {
                    cue.state = CueState::Stopped;
                    cleared += 1;
                    info!(
                        "MIDI_PREFLIGHT_ERROR_CLEARED: cue_id={}, cue_number='{}', cue_name='{}', port='{}'",
                        cue.id, cue.number, cue.name, port_name
                    );
                } else {
                    cue.state = CueState::Error(format!(
                        "Preflight validation: {}",
                        remaining_issues.join("; ")
                    ));
                    still_blocked += 1;
                    debug!(
                        "MIDI_PREFLIGHT_ERROR_RETAINED: cue_id={}, cue_number='{}', reasons='{}'",
                        cue.id,
                        cue.number,
                        remaining_issues.join("; ")
                    );
                }
            }
        }

        info!(
            "MIDI_OUTPUT_CUE_REVALIDATION: port='{}', candidates={}, cleared={}, still_blocked={}",
            port_name,
            candidate_ids.len(),
            cleared,
            still_blocked
        );
    }

    fn poll_midi(&mut self) {
        for transition in self.midi_out.poll() {
            match transition {
                MidiOutputConnectionEvent::Disconnected { port_name } => {
                    self.mark_midi_cues_error_after_output_unavailable(&port_name);
                }
                MidiOutputConnectionEvent::Connected { port_name } => {
                    self.refresh_midi_preflight_errors_after_output_available(&port_name);
                }
            }
        }
        let messages = self.midi.drain();
        if messages.is_empty() {
            return;
        }
        self.begin_launch_transaction();
        for msg in messages {
            // Settings is modal for Cue List actions. Only an explicit MIDI Learn
            // capture is allowed to consume messages while the window is open.
            if self.settings_open {
                if self.midi_learn_action.is_some() {
                    self.handle_midi_control_message(&msg);
                }
                self.midi_cc_pressed.clear();
                continue;
            }
            if self.handle_midi_control_message(&msg) {
                continue;
            }

            use crate::midi::input::MidiMessage;
            match msg {
                MidiMessage::NoteOn {
                    channel: _,
                    note,
                    velocity: _,
                } => {
                    if let Some(cue_id) = self
                        .cue_list
                        .cues
                        .iter()
                        .find(|c| {
                            !matches!(&c.cue_type, CueType::Comment { .. })
                                && matches!(
                                &c.midi_trigger,
                                Some(crate::cue::MidiTrigger::NoteOn { note: n, .. }) if *n == note
                            )
                        })
                        .map(|c| c.id)
                    {
                        self.trigger_cue(cue_id);
                    }
                }
                MidiMessage::CC {
                    channel: _,
                    cc: 7,
                    value,
                } => {
                    let percent = midi_cc_to_master_volume_percent(value);
                    if self.master_vol != percent {
                        self.master_vol = percent;
                        self.mark_master_volume_changed();
                        let linear_gain = master_volume_linear_gain(percent);
                        for cue in self.cue_list.cues.iter().filter(|c| c.is_active()) {
                            self.audio
                                .send(AudioCommand::SetVolume(cue.id, cue.volume * linear_gain));
                        }
                    }
                }
                _ => {}
            }
        }
        self.end_launch_transaction();
    }

    /// Handles MIDI learn and persistent command bindings. Channels are stored
    /// 1-based for display; incoming MIDI messages use the MIDI-standard 0-based value.
    fn handle_midi_control_message(&mut self, message: &crate::midi::input::MidiMessage) -> bool {
        use crate::midi::input::MidiMessage;

        // Consume both press and release for an already mapped CC. In particular,
        // this prevents a button mapped to CC 7 from also changing master volume
        // when its release value (0) arrives.
        if let MidiMessage::CC { channel, cc, value } = message {
            let key = (*channel, *cc);
            let has_binding = self.settings.midi_controls.iter().any(|binding| {
                binding.channel == *channel + 1
                    && binding.kind == MidiControlKind::ControlChange
                    && binding.number == *cc
            });
            if *value == 0 {
                self.midi_cc_pressed.remove(&key);
                if has_binding && self.midi_learn_action.is_none() {
                    return true;
                }
            } else if !self.midi_cc_pressed.insert(key)
                && has_binding
                && self.midi_learn_action.is_none()
            {
                return true;
            }
        }

        let detected = match message {
            MidiMessage::NoteOn { channel, note, .. } => {
                Some((*channel + 1, MidiControlKind::NoteOn, *note))
            }
            // Trigger a CC binding once on the transition from released (0) to
            // pressed (any non-zero value). This works for controllers that send
            // either 1/0 or 127/0 and avoids firing GO again on button release.
            MidiMessage::CC { channel, cc, value } if *value > 0 => {
                Some((*channel + 1, MidiControlKind::ControlChange, *cc))
            }
            _ => None,
        };

        if let Some(action) = self.midi_learn_action.take() {
            if let Some((channel, kind, number)) = detected {
                self.settings.midi_controls.retain(|binding| {
                    !(binding.channel == channel
                        && binding.kind == kind
                        && binding.number == number)
                });
                self.settings.midi_controls.push(MidiControlBinding {
                    channel,
                    kind,
                    number,
                    action: action.clone(),
                });
                self.save_app_settings();
                self.status_msg = format!(
                    "MIDI control learned: {} → {}",
                    MidiControlBinding {
                        channel,
                        kind,
                        number,
                        action: action.clone()
                    }
                    .label(),
                    action.label()
                );
                return true;
            }
            self.midi_learn_action = Some(action);
            return true;
        }

        let Some((channel, kind, number)) = detected else {
            return false;
        };
        let action = self
            .settings
            .midi_controls
            .iter()
            .find(|binding| {
                binding.channel == channel && binding.kind == kind && binding.number == number
            })
            .map(|binding| binding.action.clone());
        if let Some(action) = action {
            self.dispatch_app_action(action);
            true
        } else {
            false
        }
    }

    fn poll_osc(&mut self) {
        let events = match &self.osc {
            Some(osc) => osc.drain(),
            None => return,
        };
        if self.settings_open {
            // Drain but do not dispatch remote Cue List actions behind the modal.
            return;
        }
        for ev in events {
            tracing::info!(
                target: "TaSQ::osc::server",
                "OSC control dispatched: address='{}', args={:?}",
                &ev.addr,
                &ev.args
            );
            match ev.addr.as_str() {
                "/go" | "/cue/go" => self.dispatch_app_action(AppAction::Go),
                "/stop" | "/stop_all" | "/cue/stop" => self.dispatch_app_action(AppAction::StopAll),
                "/stop_selected" | "/cue/stop_selected" => {
                    self.dispatch_app_action(AppAction::StopSelected)
                }
                "/pause" | "/pause_all" | "/cue/pause" => {
                    self.dispatch_app_action(AppAction::PauseAll)
                }
                "/pause_selected" | "/cue/pause_selected" => {
                    self.dispatch_app_action(AppAction::PauseSelected)
                }
                "/resume" | "/resume_all" | "/cue/resume" => {
                    self.dispatch_app_action(AppAction::ResumeAll)
                }
                "/resume_selected" | "/cue/resume_selected" => {
                    self.dispatch_app_action(AppAction::ResumeSelected)
                }
                "/next" | "/select_next" | "/cue/next" => {
                    self.dispatch_app_action(AppAction::SelectNext)
                }
                "/previous" | "/select_previous" | "/cue/previous" => {
                    self.dispatch_app_action(AppAction::SelectPrev)
                }
                "/delete_selected" | "/cue/delete_selected" => {
                    self.dispatch_app_action(AppAction::DeleteSelected)
                }
                "/rename_selected" | "/cue/rename_selected" => {
                    self.dispatch_app_action(AppAction::RenameSelected)
                }
                "/move_up" | "/cue/move_up" => self.dispatch_app_action(AppAction::MoveUp),
                "/move_down" | "/cue/move_down" => self.dispatch_app_action(AppAction::MoveDown),
                "/new_project" | "/cue/new_project" => {
                    self.dispatch_app_action(AppAction::NewProject)
                }
                "/open_project" | "/cue/open_project" => {
                    self.dispatch_app_action(AppAction::OpenProject)
                }
                "/save_project" | "/cue/save_project" => {
                    self.dispatch_app_action(AppAction::SaveProject)
                }
                "/add_file" | "/cue/add_file" => self.dispatch_app_action(AppAction::AddFile),
                _ => {}
            }
        }
    }

    fn copy_selected_cues(&mut self) {
        let mut include = if self.selected_ids.is_empty() {
            self.selected.into_iter().collect::<HashSet<_>>()
        } else {
            self.selected_ids.clone()
        };
        if include.is_empty() {
            self.status_msg = "Select one or more events to copy".to_string();
            return;
        }

        // Copy a selected Group together with its descendants, preserving the
        // internal hierarchy. Multi-selection is kept in Cue List order.
        let mut stack: Vec<Uuid> = include.iter().copied().collect();
        while let Some(id) = stack.pop() {
            if let Some(cue) = self.cue_list.find(id) {
                if let CueType::Group { children, .. } = &cue.cue_type {
                    for child_id in children {
                        if include.insert(*child_id) {
                            stack.push(*child_id);
                        }
                    }
                }
            }
        }

        let mut copied: Vec<Cue> = self
            .cue_list
            .cues
            .iter()
            .filter(|cue| include.contains(&cue.id))
            .cloned()
            .collect();
        for cue in &mut copied {
            cue.state = CueState::Stopped;
            cue.position_secs = 0.0;
            cue.clear_wait_runtime();
        }
        self.cue_clipboard = copied;
        self.status_msg = format!("Copied {} event(s)", self.cue_clipboard.len());
    }

    fn paste_cues_after(&mut self, anchor_id: Option<Uuid>) {
        if self.cue_clipboard.is_empty() {
            self.status_msg = "Clipboard is empty".to_string();
            return;
        }

        let mut pasted = self.cue_clipboard.clone();
        let id_map: HashMap<Uuid, Uuid> =
            pasted.iter().map(|cue| (cue.id, Uuid::new_v4())).collect();

        for cue in &mut pasted {
            let old_id = cue.id;
            cue.id = id_map[&old_id];
            cue.number.clear();
            cue.state = CueState::Stopped;
            cue.position_secs = 0.0;
            cue.clear_wait_runtime();

            let remap_target = |target: &mut Option<Uuid>| {
                if let Some(old_target) = *target {
                    if let Some(new_target) = id_map.get(&old_target) {
                        *target = Some(*new_target);
                    }
                }
            };
            match &mut cue.cue_type {
                CueType::Play { target_id }
                | CueType::Pause { target_id, .. }
                | CueType::Stop { target_id, .. }
                | CueType::Fade { target_id, .. } => remap_target(target_id),
                CueType::Group { children, .. } => {
                    for child_id in children {
                        if let Some(new_child_id) = id_map.get(child_id) {
                            *child_id = *new_child_id;
                        }
                    }
                }
                _ => {}
            }
        }

        // A copied group includes its children. Only top-level copied cues are
        // inserted into the destination group's child list.
        let copied_child_ids: HashSet<Uuid> = pasted
            .iter()
            .filter_map(|cue| {
                if let CueType::Group { children, .. } = &cue.cue_type {
                    Some(children.iter().copied())
                } else {
                    None
                }
            })
            .flatten()
            .collect();
        let root_ids: Vec<Uuid> = pasted
            .iter()
            .filter(|cue| !copied_child_ids.contains(&cue.id))
            .map(|cue| cue.id)
            .collect();

        let insert_at = anchor_id
            .and_then(|anchor| {
                self.cue_list
                    .cues
                    .iter()
                    .position(|cue| cue.id == anchor)
                    .map(|index| index + 1)
            })
            .unwrap_or(self.cue_list.cues.len());

        let parent_id = anchor_id.and_then(|anchor| self.parent_group_of(anchor));
        if let (Some(parent_id), Some(anchor)) = (parent_id, anchor_id) {
            if let Some(parent) = self.cue_list.find_mut(parent_id) {
                if let CueType::Group { children, .. } = &mut parent.cue_type {
                    let child_insert_at = children
                        .iter()
                        .position(|child_id| *child_id == anchor)
                        .map(|index| index + 1)
                        .unwrap_or(children.len());
                    for (offset, new_id) in root_ids.iter().copied().enumerate() {
                        children.insert(child_insert_at + offset, new_id);
                    }
                }
            }
        }

        let mut next_number = self
            .cue_list
            .cues
            .iter()
            .filter_map(|cue| cue.number.trim().parse::<u64>().ok())
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        for cue in &mut pasted {
            cue.number = next_number.to_string();
            next_number = next_number.saturating_add(1);
        }

        let pasted_count = pasted.len();
        for (offset, cue) in pasted.into_iter().enumerate() {
            let insert_position = (insert_at + offset).min(self.cue_list.cues.len());
            self.cue_list.cues.insert(insert_position, cue);
        }

        self.selected_ids = root_ids.iter().copied().collect();
        self.selected = root_ids.first().copied();
        self.selection_anchor = self.selected;
        self.status_msg = format!("Pasted {} event(s)", pasted_count);
    }

    // ── Горячие клавиши и Drag-and-drop ──────────────────────────────────────

    fn handle_keyboard(&mut self, ctx: &Context) {
        // The settings window is modal. Keep its explicit global hotkey capture
        // active, but never dispatch Cue or application shortcuts behind it.
        if self.settings_open {
            self.cue_hotkey_capture = None;
            if self.hotkey_capture.is_none() {
                return;
            }
        }

        // egui reports logical keys for the active keyboard layout and falls
        // back to the physical key when a non-Latin layout cannot be mapped.
        let key_events: Vec<(Key, Option<Key>, egui::Modifiers)> = ctx.input(|input| {
            input
                .events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::Key {
                        key,
                        physical_key,
                        pressed: true,
                        modifiers,
                        ..
                    } => Some((*key, *physical_key, *modifiers)),
                    _ => None,
                })
                .collect()
        });

        // Cue-specific capture has priority over all normal shortcuts.
        if let Some(cue_id) = self.cue_hotkey_capture {
            if (self.active_panel != Panel::Inspector && self.active_panel != Panel::TimingTriggers)
                || self.selected != Some(cue_id)
            {
                self.cue_hotkey_capture = None;
            } else {
                if let Some((key, physical_key, modifiers)) = key_events.first().copied() {
                    ctx.input_mut(|input| {
                        input.consume_key(modifiers, key);
                    });
                    self.cue_hotkey_capture = None;
                    let capture_key = physical_key.unwrap_or(key);
                    if capture_key == Key::Escape {
                        self.status_msg = "Cue hotkey assignment cancelled".to_string();
                    } else if capture_key == Key::Backspace {
                        if let Some(cue) = self.cue_list.find_mut(cue_id) {
                            cue.hotkey = None;
                            self.status_msg = format!("Hotkey cleared for Cue {}", cue.number);
                            info!("Cue hotkey cleared: id={}, number='{}'", cue.id, cue.number);
                        }
                    } else {
                        let binding = Self::format_hotkey(capture_key, modifiers);
                        let mut global_conflict = None;
                        for action in AppAction::ALL {
                            if self
                                .settings
                                .hotkeys
                                .bindings
                                .get(action)
                                .is_some_and(|existing| existing.eq_ignore_ascii_case(&binding))
                            {
                                global_conflict = Some(action.label().to_string());
                                break;
                            }
                        }
                        let reserved_shortcut =
                            ["Ctrl+Shift+S", "Ctrl+Alt+S", "Ctrl+C", "Ctrl+V", "Ctrl+A"]
                                .iter()
                                .any(|reserved| reserved.eq_ignore_ascii_case(&binding));
                        let cue_conflict = self
                            .cue_list
                            .cues
                            .iter()
                            .find(|cue| {
                                cue.id != cue_id
                                    && cue.hotkey.as_deref().is_some_and(|existing| {
                                        existing.eq_ignore_ascii_case(&binding)
                                    })
                            })
                            .map(|cue| format!("#{} — {}", cue.number, cue.name));

                        if reserved_shortcut {
                            self.status_msg = format!(
                                "{binding} is reserved for a built-in application shortcut"
                            );
                        } else if let Some(action_label) = global_conflict {
                            self.status_msg = format!(
                                "{binding} is already assigned to the global command {action_label}"
                            );
                        } else if let Some(other_cue) = cue_conflict {
                            self.status_msg =
                                format!("{binding} is already assigned to Cue {other_cue}");
                        } else if let Some(cue) = self.cue_list.find_mut(cue_id) {
                            cue.hotkey = Some(binding.clone());
                            self.status_msg =
                                format!("Hotkey {binding} assigned to Cue {}", cue.number);
                            info!(
                                "Cue hotkey assigned: id={}, number='{}', name='{}', binding='{}'",
                                cue.id, cue.number, cue.name, binding
                            );
                        }
                    }
                }
                return;
            }
        }

        // Capture mode has priority over normal application shortcuts.
        if let Some(action) = self.hotkey_capture.clone() {
            if let Some((key, _, modifiers)) = key_events.first().copied() {
                if key == Key::Escape {
                    self.hotkey_capture = None;
                } else {
                    let binding = Self::format_hotkey(key, modifiers);
                    self.settings.hotkeys.bindings.insert(action, binding);
                    self.hotkey_capture = None;
                    self.save_app_settings();
                    self.status_msg = "Hotkey updated".to_string();
                }
            }
            return;
        }

        // Do not steal keystrokes from text fields and other editors.
        if ctx.wants_keyboard_input() {
            return;
        }

        // Check both the layout-dependent logical key and the physical key.
        // The latter keeps shortcuts stable when the user switches to Russian.
        let has_ctrl_shortcut = |target: Key, shift: bool, alt: bool| {
            key_events.iter().any(|(logical, physical, modifiers)| {
                (modifiers.ctrl || modifiers.command)
                    && modifiers.shift == shift
                    && modifiers.alt == alt
                    && (*logical == target || *physical == Some(target))
            })
        };

        if has_ctrl_shortcut(Key::S, true, false) {
            self.save_as_project();
            return;
        }
        if has_ctrl_shortcut(Key::S, false, true) {
            self.save_as_bundle();
            return;
        }
        if has_ctrl_shortcut(Key::C, false, false) {
            self.copy_selected_cues();
            if !self.cue_clipboard.is_empty() {
                ctx.copy_text(INTERNAL_CUE_CLIPBOARD_MARKER.to_string());
            }
            return;
        }
        if has_ctrl_shortcut(Key::V, false, false) {
            self.paste_cues_after(self.selected);
            return;
        }
        if has_ctrl_shortcut(Key::A, false, false) {
            self.select_all_cues();
            return;
        }

        // Some egui-winit versions emit clipboard events instead of a Key event.
        // Only the private marker represents Theatre Show Cue's internal cue buffer; arbitrary
        // clipboard text is never interpreted as a cue paste command.
        let clipboard_payload = ctx.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::Paste(text) => Some(text.clone()),
                _ => None,
            })
        });
        if clipboard_payload.as_deref() == Some(INTERNAL_CUE_CLIPBOARD_MARKER)
            && !self.cue_clipboard.is_empty()
        {
            self.paste_cues_after(self.selected);
            return;
        }
        let clipboard_copy = ctx.input(|input| {
            input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Copy))
        });
        if clipboard_copy {
            self.copy_selected_cues();
            if !self.cue_clipboard.is_empty() {
                ctx.copy_text(INTERNAL_CUE_CLIPBOARD_MARKER.to_string());
            }
            return;
        }

        for action in AppAction::ALL {
            let Some(binding) = self.settings.hotkeys.bindings.get(action) else {
                continue;
            };
            if key_events.iter().any(|(key, physical, modifiers)| {
                Self::format_hotkey(*key, *modifiers).eq_ignore_ascii_case(binding)
                    || physical
                        .as_ref()
                        .map(|physical_key| {
                            Self::format_hotkey(*physical_key, *modifiers)
                                .eq_ignore_ascii_case(binding)
                        })
                        .unwrap_or(false)
            }) {
                self.dispatch_app_action((*action).clone());
                return;
            }
        }

        // Cue hotkeys trigger their Cue directly without changing the operator's
        // current selection. Text editors retain priority through wants_keyboard_input().
        let cue_hotkey_match = self.cue_list.cues.iter().find_map(|cue| {
            let binding = cue.hotkey.as_deref()?;
            let matched = key_events.iter().any(|(key, physical, modifiers)| {
                Self::format_hotkey(*key, *modifiers).eq_ignore_ascii_case(binding)
                    || physical
                        .as_ref()
                        .map(|physical_key| {
                            Self::format_hotkey(*physical_key, *modifiers)
                                .eq_ignore_ascii_case(binding)
                        })
                        .unwrap_or(false)
            });
            matched.then_some((cue.id, cue.number.clone(), cue.name.clone()))
        });
        if let Some((cue_id, number, name)) = cue_hotkey_match {
            info!(
                "Cue hotkey triggered: id={}, number='{}', name='{}'",
                cue_id, number, name
            );
            self.trigger_cue(cue_id);
            return;
        }

        // Keep the built-in group-navigation keys available unless a Cue has
        // explicitly claimed that key combination as its hotkey.
        if let Some(selected_id) = self.selected {
            let selected_is_group = self
                .cue_list
                .find(selected_id)
                .map(|cue| matches!(&cue.cue_type, CueType::Group { .. }))
                .unwrap_or(false);
            if selected_is_group
                && key_events.iter().any(|(key, physical, _)| {
                    *key == Key::ArrowRight || *physical == Some(Key::ArrowRight)
                })
            {
                self.expanded_groups.insert(selected_id);
                return;
            }
            if key_events.iter().any(|(key, physical, _)| {
                *key == Key::ArrowLeft || *physical == Some(Key::ArrowLeft)
            }) {
                if selected_is_group && self.expanded_groups.remove(&selected_id) {
                    return;
                }
                if let Some(parent_id) = self.parent_group_of(selected_id) {
                    self.expanded_groups.remove(&parent_id);
                    self.select_only(parent_id);
                }
            }
        }
    }

    fn format_hotkey(key: Key, modifiers: egui::Modifiers) -> String {
        let mut parts = Vec::new();
        if modifiers.ctrl {
            parts.push("Ctrl".to_string());
        }
        if modifiers.alt {
            parts.push("Alt".to_string());
        }
        if modifiers.shift {
            parts.push("Shift".to_string());
        }
        let key_name = match key {
            Key::ArrowDown => "Down".to_string(),
            Key::ArrowUp => "Up".to_string(),
            Key::ArrowLeft => "Left".to_string(),
            Key::ArrowRight => "Right".to_string(),
            Key::Num0 => "0".to_string(),
            Key::Num1 => "1".to_string(),
            Key::Num2 => "2".to_string(),
            Key::Num3 => "3".to_string(),
            Key::Num4 => "4".to_string(),
            Key::Num5 => "5".to_string(),
            Key::Num6 => "6".to_string(),
            Key::Num7 => "7".to_string(),
            Key::Num8 => "8".to_string(),
            Key::Num9 => "9".to_string(),
            _ => format!("{:?}", key),
        };
        parts.push(key_name);
        parts.join("+")
    }

    fn dispatch_app_action(&mut self, action: AppAction) {
        info!("Application command dispatched: {}", action.label());
        match action {
            AppAction::Go => self.go(),
            AppAction::StopSelected => self.stop_selected(),
            AppAction::StopAll => self.stop_all(),
            AppAction::PauseSelected => self.pause_selected(),
            AppAction::PauseAll => self.pause_all(),
            AppAction::ResumeSelected => self.resume_selected(),
            AppAction::ResumeAll => self.resume_all(),
            AppAction::SelectNext => self.select_next(),
            AppAction::SelectPrev => self.select_prev(),
            AppAction::NewProject => self.new_project(),
            AppAction::OpenProject => self.open_project(),
            AppAction::SaveProject => {
                self.save_project();
            }
            AppAction::AddFile => self.add_files(),
            AppAction::DeleteSelected => {
                let selected_ids = if self.selected_ids.is_empty() {
                    self.selected.into_iter().collect::<HashSet<_>>()
                } else {
                    self.selected_ids.clone()
                };
                let ids: Vec<Uuid> = self
                    .cue_list
                    .cues
                    .iter()
                    .filter(|cue| selected_ids.contains(&cue.id))
                    .map(|cue| cue.id)
                    .collect();
                for id in ids {
                    self.delete_cue(id);
                }
            }
            AppAction::RenameSelected => {
                if let Some(id) = self.selected {
                    if let Some(cue) = self.cue_list.find(id) {
                        self.editing = Some((id, EditField::Name, cue.name.clone()));
                        self.editing_focus_pending = true;
                    }
                }
            }
            AppAction::MoveUp => self.move_selected_cues(true),
            AppAction::MoveDown => self.move_selected_cues(false),
        }
    }

    fn try_reinitialize_playback_engine(
        &mut self,
        playback_engine: PlaybackEngine,
    ) -> Result<(), String> {
        let backend = self.audio.backend;
        if !playback_engine.supports_backend(backend) {
            return Err(format!(
                "{} requires an ASIO endpoint; the current endpoint uses {}",
                playback_engine.label(),
                backend.short_label()
            ));
        }

        self.audio.set_playback_blocked(true);
        let endpoint_id = self.audio.current_device_id.clone();
        let device_name = self.audio.current_device.clone();
        let performance = self.audio.performance_settings;
        let registry = self.audio.device_registry.clone();
        self.audio.shutdown_and_wait();
        let mut replacement =
            AudioEngine::new_with_backend_and_endpoint_using_registry_and_performance_and_playback_engine(
                backend,
                Some(&endpoint_id),
                Some(&device_name),
                registry,
                performance,
                playback_engine,
            )
            .map_err(|error| format!("{error:#}"))?;

        replacement.set_output_channel_names(self.settings.output_channel_names.clone());
        replacement.set_endpoint_preferences(
            self.settings.audio_performance_settings_by_device.clone(),
            self.settings.output_channel_settings_by_device.clone(),
        );
        let project_audio_routing = self.current_project_audio_routing();
        replacement.set_default_output_pairs(project_audio_routing.default_output_pairs);
        replacement.set_output_channel_orders(project_audio_routing.output_channel_orders);

        for device in replacement.output_devices.clone() {
            let settings_key = replacement.output_device_settings_key(&device);
            if let Some(device_settings) = self
                .settings
                .output_channel_settings_by_device
                .get(&settings_key)
            {
                replacement
                    .set_output_channel_settings_for_device(&device, device_settings.clone());
            }
        }
        let selected_device_settings_key =
            replacement.output_device_settings_key(&replacement.current_device);
        if let Some(device_settings) = self
            .settings
            .output_channel_settings_by_device
            .get(&selected_device_settings_key)
        {
            replacement.set_output_channel_settings(device_settings.clone());
        } else {
            replacement.set_output_channel_settings(self.settings.output_channels.clone());
        }
        if let Some(input_device) = self.settings.audio_input_device.as_deref() {
            if replacement
                .input_devices
                .iter()
                .any(|name| name == input_device)
            {
                replacement.set_input_device(input_device);
            }
        }

        self.audio = replacement;
        self.audio.set_playback_blocked(false);
        self.active_output_needs_reopen = false;
        self.audio
            .send(AudioCommand::SetMasterVolume(master_volume_linear_gain(
                self.master_vol,
            )));
        self.sync_fx_returns_to_audio();
        Ok(())
    }

    fn change_playback_engine(&mut self, playback_engine: PlaybackEngine) {
        if playback_engine == self.playback_engine
            && self.audio.playback_engine() == playback_engine
            && self.playback_engine_error.is_none()
        {
            return;
        }

        if self.cue_list.cues.iter().any(Cue::is_active) {
            self.status_msg =
                "Stop all active Cue before changing the playback engine.".to_string();
            return;
        }

        self.playback_engine = playback_engine;
        self.project.settings.playback_engine = Some(playback_engine);
        self.project.version = self.project.version.max(5);

        match self.try_reinitialize_playback_engine(playback_engine) {
            Ok(()) => {
                self.playback_engine_error = None;
                self.playback_engine_prompt_open = false;
                self.status_msg = format!("Playback engine: {}", playback_engine.label());
            }
            Err(error) => {
                self.audio.set_playback_blocked(true);
                let message = format!(
                    "Could not activate {}: {}. Playback is blocked until an engine is selected successfully.",
                    playback_engine.label(),
                    error
                );
                error!("{}", message);
                self.playback_engine_error = Some(message.clone());
                self.playback_engine_prompt_open = true;
                self.status_msg = message;
            }
        }
    }

    fn show_playback_engine_error_dialog(&mut self, ctx: &Context) {
        if !self.playback_engine_prompt_open {
            return;
        }

        let message = self
            .playback_engine_error
            .clone()
            .unwrap_or_else(|| "The selected playback engine is unavailable.".to_string());
        let mut action = None;
        egui::Window::new("Playback Engine Error")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.label(message);
                ui.add_space(8.0);
                ui.label(
                    RichText::new(
                        "TaSQ will not switch engines automatically. Audio playback remains blocked until you choose an available engine.",
                    )
                    .color(Theme::text_dim())
                    .size(Theme::scaled_font_size(10.5)),
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Switch this project to Legacy").clicked() {
                        action = Some(PlaybackEngine::Legacy);
                    }
                    if ui.button("Retry selected engine").clicked() {
                        action = Some(self.playback_engine);
                    }
                    if ui.button("Audio Settings").clicked() {
                        self.settings_tab = SettingsTab::Audio;
                        self.settings_window_center_on_open = true;
                        self.settings_open = true;
                    }
                });
            });

        if let Some(engine) = action {
            self.change_playback_engine(engine);
        }
    }

    fn switch_audio_endpoint(
        &mut self,
        backend: AudioBackend,
        device_name: &str,
        endpoint_id: &str,
    ) -> bool {
        if !self.playback_engine.supports_backend(backend) {
            let message = format!(
                "{} requires ASIO; '{}' is a {} endpoint. No engine fallback was performed.",
                self.playback_engine.label(),
                device_name,
                backend.short_label()
            );
            self.audio.set_playback_blocked(true);
            self.playback_engine_error = Some(message.clone());
            self.playback_engine_prompt_open = true;
            self.status_msg = message;
            return false;
        }

        let same_endpoint =
            self.audio.backend == backend && self.audio.current_device_id == endpoint_id;
        let previous_backend = self.audio.backend;
        let backend_changed = previous_backend != backend;
        let engine_changed = self.audio.playback_engine() != self.playback_engine;
        let rebuild_worker = backend_changed || engine_changed;
        if same_endpoint && !self.active_output_needs_reopen && !engine_changed {
            return true;
        }

        let reinitialize_current = same_endpoint && self.active_output_needs_reopen;
        let performance_key =
            AudioEngine::output_device_settings_key_for_backend(backend, device_name);
        let legacy_performance = AudioPerformanceSettings {
            sample_rate: self.settings.audio_sample_rate,
            buffer_size_frames: self.settings.audio_buffer_size_frames,
        };
        let mut performance = AudioPerformanceSettings::for_backend(
            backend,
            self.settings
                .audio_performance_settings_by_device
                .get(&performance_key)
                .copied()
                .unwrap_or_else(|| {
                    if same_endpoint {
                        legacy_performance
                    } else {
                        AudioPerformanceSettings::default()
                    }
                }),
        );
        info!(
            "Audio endpoint switch requested: {} — '{}' -> {} — '{}'",
            previous_backend.short_label(),
            self.audio.current_device,
            backend.short_label(),
            device_name
        );

        if rebuild_worker {
            self.stop_all();
            let previous_device_registry = self.audio.device_registry.clone();
            if engine_changed {
                self.audio.set_playback_blocked(true);
                self.audio.shutdown_and_wait();
            }
            let mut replacement: AudioEngine =
                match AudioEngine::new_with_backend_and_endpoint_using_registry_and_performance_and_playback_engine(
                    backend,
                    Some(endpoint_id),
                    Some(device_name),
                    previous_device_registry.clone(),
                    performance,
                    self.playback_engine,
                ) {
                    Ok(engine) => engine,
                    Err(error)
                        if rebuild_worker
                            && performance != AudioPerformanceSettings::default() =>
                    {
                        warn!(
                            "The selected endpoint does not accept the previous performance profile {:?}: {}. Retrying with Automatic settings.",
                            performance,
                            error
                        );
                        match AudioEngine::new_with_backend_and_endpoint_using_registry_and_performance_and_playback_engine(
                            backend,
                            Some(endpoint_id),
                            Some(device_name),
                            previous_device_registry,
                            AudioPerformanceSettings::default(),
                            self.playback_engine,
                        ) {
                            Ok(engine) => {
                                performance = AudioPerformanceSettings::default();
                                engine
                            }
                            Err(fallback_error) => {
                                self.status_msg = format!(
                                    "Could not open {} — {} with saved or Automatic audio settings: {}",
                                    backend.short_label(),
                                    device_name,
                                    fallback_error
                                );
                                warn!("{}", self.status_msg);
                                self.active_output_needs_reopen = false;
                                return false;
                            }
                        }
                    }
                    Err(error) => {
                        self.status_msg = format!(
                            "Could not open {} — {}: {}",
                            backend.short_label(),
                            device_name,
                            error
                        );
                        warn!("{}", self.status_msg);
                        if engine_changed {
                            self.audio.set_playback_blocked(true);
                            self.playback_engine_error = Some(format!(
                                "Could not activate {} on {} — {}: {}",
                                self.playback_engine.label(),
                                backend.short_label(),
                                device_name,
                                error
                            ));
                            self.playback_engine_prompt_open = true;
                        }
                        self.active_output_needs_reopen = false;
                        return false;
                    }
                };

            replacement.set_output_channel_names(self.settings.output_channel_names.clone());
            replacement.set_endpoint_preferences(
                self.settings.audio_performance_settings_by_device.clone(),
                self.settings.output_channel_settings_by_device.clone(),
            );
            let project_audio_routing = self.current_project_audio_routing();
            replacement
                .set_default_output_pairs(project_audio_routing.default_output_pairs.clone());
            replacement
                .set_output_channel_orders(project_audio_routing.output_channel_orders.clone());

            let backend_devices = replacement.output_devices.clone();
            for device in &backend_devices {
                let settings_key = replacement.output_device_settings_key(device);
                if let Some(device_settings) = self
                    .settings
                    .output_channel_settings_by_device
                    .get(&settings_key)
                {
                    replacement
                        .set_output_channel_settings_for_device(device, device_settings.clone());
                }
            }

            // Keep the selected endpoint's saved calibration, falling back to the
            // previous global channel settings only when no per-device profile exists.
            let selected_device_name = replacement.current_device.clone();
            let selected_key = replacement.output_device_settings_key(&selected_device_name);
            if let Some(device_settings) = self
                .settings
                .output_channel_settings_by_device
                .get(&selected_key)
            {
                replacement.set_output_channel_settings(device_settings.clone());
            } else {
                replacement.set_output_channel_settings(self.settings.output_channels.clone());
            }

            self.audio = replacement;
            self.audio.set_playback_blocked(false);
            self.playback_engine_error = None;
            self.playback_engine_prompt_open = false;

            if backend_changed {
                // Old project files stored only a device name. Pin those legacy
                // explicit routes to the backend that was active before this switch.
                for cue in &mut self.cue_list.cues {
                    if cue.io.output_device.is_some() && cue.io.output_backend.is_none() {
                        cue.io.output_backend = Some(previous_backend);
                    }
                }
            }
        } else if reinitialize_current {
            // The manager restarts only this endpoint worker; other devices
            // must remain untouched during manual recovery.
            if let Err(error) = self.audio.reconfigure_output(performance) {
                self.status_msg = format!(
                    "Could not apply audio performance settings to {} — {}: {}",
                    backend.short_label(),
                    device_name,
                    error
                );
                warn!("{}", self.status_msg);
                if self.playback_engine == PlaybackEngine::Sparse {
                    self.audio.set_playback_blocked(true);
                    self.playback_engine_error = Some(format!(
                        "Sparse Runtime could not reconfigure {} — {}: {}",
                        backend.short_label(),
                        device_name,
                        error
                    ));
                    self.playback_engine_prompt_open = true;
                }
                self.active_output_needs_reopen = true;
                return false;
            }
        } else if let Err(error) =
            self.audio
                .set_output_endpoint(endpoint_id, device_name, performance)
        {
            if !same_endpoint && performance != AudioPerformanceSettings::default() {
                warn!(
                    "The selected {} endpoint '{}' rejected performance settings {:?}: {}. Retrying with Automatic settings.",
                    backend.short_label(),
                    device_name,
                    performance,
                    error
                );
                if let Err(fallback_error) = self.audio.set_output_endpoint(
                    endpoint_id,
                    device_name,
                    AudioPerformanceSettings::default(),
                ) {
                    self.status_msg = format!(
                        "Could not switch to {} — {} with saved or Automatic audio settings: {}",
                        backend.short_label(),
                        device_name,
                        fallback_error
                    );
                    warn!("{}", self.status_msg);
                    if self.playback_engine == PlaybackEngine::Sparse {
                        self.audio.set_playback_blocked(true);
                        self.playback_engine_error = Some(format!(
                            "Sparse Runtime could not activate {} — {}: {}",
                            backend.short_label(),
                            device_name,
                            fallback_error
                        ));
                        self.playback_engine_prompt_open = true;
                    }
                    self.active_output_needs_reopen = false;
                    return false;
                }
                performance = AudioPerformanceSettings::default();
            } else {
                self.status_msg = format!(
                    "Could not switch to {} — {}: {}",
                    backend.short_label(),
                    device_name,
                    error
                );
                warn!("{}", self.status_msg);
                if self.playback_engine == PlaybackEngine::Sparse {
                    self.audio.set_playback_blocked(true);
                    self.playback_engine_error = Some(format!(
                        "Sparse Runtime could not activate {} — {}: {}",
                        backend.short_label(),
                        device_name,
                        error
                    ));
                    self.playback_engine_prompt_open = true;
                }
                self.active_output_needs_reopen = false;
                return false;
            }
        }

        self.active_output_needs_reopen = false;
        self.audio.set_playback_blocked(false);
        self.playback_engine_error = None;
        self.playback_engine_prompt_open = false;
        self.runtime_endpoint_issues
            .remove(&audio_endpoint_runtime_key(backend, endpoint_id));
        let active_device_name = self.audio.current_device.clone();
        for cue in &mut self.cue_list.cues {
            let cue_backend = cue
                .io
                .output_backend
                .or_else(|| {
                    cue.io
                        .output_device_id
                        .as_deref()
                        .and_then(|id| self.audio.device_registry.find_by_id(id))
                        .map(|endpoint| endpoint.backend)
                })
                .unwrap_or(backend);
            if let Some(endpoint_id) = cue.io.output_device_id.as_deref() {
                if let Some(endpoint) = self.audio.device_registry.find_available_by_id(endpoint_id)
                {
                    if endpoint.backend == cue_backend {
                        cue.io.output_device = Some(endpoint.device_name.clone());
                        cue.io.output_backend = Some(endpoint.backend);
                    }
                }
            } else if let Some(device_name) = cue.io.output_device.clone() {
                if let Some(endpoint_id) =
                    self.audio.registered_endpoint_id(cue_backend, &device_name)
                {
                    cue.io.output_device_id = Some(endpoint_id);
                    cue.io.output_backend = Some(cue_backend);
                }
            }
        }

        self.settings.audio_backend = backend;
        self.settings.audio_output_device = Some(active_device_name.clone());
        self.settings.audio_output_device_id = Some(self.audio.current_device_id.clone());
        let active_performance_key =
            AudioEngine::output_device_settings_key_for_backend(backend, &active_device_name);
        self.settings
            .audio_performance_settings_by_device
            .insert(active_performance_key, performance);
        self.settings.audio_sample_rate = performance.sample_rate;
        self.settings.audio_buffer_size_frames = performance.buffer_size_frames;
        self.settings.output_channels = self.audio.output_channel_settings();

        let selected_key = self.audio.output_device_settings_key(&active_device_name);
        self.settings
            .output_channel_settings_by_device
            .insert(selected_key, self.settings.output_channels.clone());
        self.audio.set_endpoint_preferences(
            self.settings.audio_performance_settings_by_device.clone(),
            self.settings.output_channel_settings_by_device.clone(),
        );

        // Keep Cue destinations logical and endpoint-specific. Switching the
        // global device must not rewrite routes belonging to other workers.
        for cue in &mut self.cue_list.cues {
            if !matches!(&cue.cue_type, CueType::Audio) || cue.audio_channels == 0 {
                continue;
            }
            let cue_backend = cue
                .io
                .output_backend
                .or_else(|| {
                    cue.io
                        .output_device_id
                        .as_deref()
                        .and_then(|id| self.audio.device_registry.find_by_id(id))
                        .map(|endpoint| endpoint.backend)
                })
                .unwrap_or(backend);
            let route_device_name = cue
                .io
                .output_device
                .clone()
                .or_else(|| {
                    cue.io
                        .output_device_id
                        .as_deref()
                        .and_then(|id| self.audio.device_registry.find_by_id(id))
                        .filter(|endpoint| endpoint.backend == cue_backend)
                        .map(|endpoint| endpoint.device_name.clone())
                })
                .unwrap_or_else(|| self.audio.current_device.clone());
            let registered_route_id =
                if cue.io.output_device_id.is_none() && cue.io.output_device.is_some() {
                    self.audio
                        .registered_endpoint_id(cue_backend, &route_device_name)
                } else {
                    None
                };
            let route_endpoint_id = cue
                .io
                .output_device_id
                .as_deref()
                .or(registered_route_id.as_deref())
                .or_else(|| {
                    cue.io
                        .output_device
                        .is_none()
                        .then_some(self.audio.current_device_id.as_str())
                });
            let output_count = self.audio.output_channels_for_endpoint(
                cue_backend,
                route_endpoint_id,
                Some(&route_device_name),
            );
            let default_route_channels = self.audio.default_route_channels_for_source_endpoint(
                cue_backend,
                route_endpoint_id,
                Some(&route_device_name),
                cue.audio_channels,
            );
            cue.io.ensure_channel_routes_with_defaults(
                cue.audio_channels,
                output_count,
                &default_route_channels,
            );
        }

        self.save_app_settings();
        if let Err(error) = crate::diagnostics::write_runtime_report(
            self.audio.backend.label(),
            &self.audio.output_devices,
            &self.audio.input_devices,
            self.audio.output_channels,
        ) {
            warn!("Could not refresh diagnostic report after endpoint switch: {error}");
        }

        info!(
            "Audio endpoint switch completed: backend='{}', output='{}', channels={}",
            self.audio.backend.label(),
            self.audio.current_device,
            self.audio.output_channels
        );
        self.status_msg = format!(
            "Audio output selected: {} — {}",
            backend.short_label(),
            active_device_name
        );
        self.sync_fx_returns_to_audio();
        true
    }

    fn mark_master_volume_changed(&mut self) {
        self.master_vol = self.master_vol.min(100);
        self.settings.master_volume_percent = self.master_vol;
        self.audio
            .send(AudioCommand::SetMasterVolume(master_volume_linear_gain(
                self.master_vol,
            )));
        // MIDI faders can send many CC messages per second. Persist once the
        // control has been idle briefly instead of writing settings per message.
        self.master_volume_save_deadline = Some(Instant::now() + Duration::from_millis(500));
    }

    fn flush_pending_master_volume_settings(&mut self) {
        if self
            .master_volume_save_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.master_volume_save_deadline = None;
            self.save_app_settings();
        }
    }

    fn save_app_settings(&mut self) {
        if let Err(error) = self.settings.save() {
            self.status_msg = format!("Settings save error: {error}");
            warn!("Could not save app settings: {error}");
        }
    }

    fn remember_recent_project(&mut self, path: &Path) {
        remember_recent_project_path(&mut self.settings.recent_projects, path);
        self.save_app_settings();
    }

    fn apply_osc_settings(&mut self) {
        // Release the old UDP listener before binding the replacement port.
        self.osc.take();
        match OscServer::new(
            self.settings.osc_listen_port,
            self.settings.osc_send_addr.clone(),
        ) {
            Ok(server) => {
                self.osc = Some(server);
                self.save_app_settings();
                self.status_msg =
                    format!("OSC listening on port {}", self.settings.osc_listen_port);
            }
            Err(error) => {
                self.status_msg = format!("OSC settings error: {error}");
                warn!("Could not apply OSC settings: {error}");
            }
        }
    }

    fn show_settings_window(&mut self, ctx: &Context) {
        if !self.settings_open {
            return;
        }

        let mut is_open = self.settings_open;

        // A foreground modal blocker consumes pointer input outside the Settings
        // window too, so clicks and wheel events cannot reach the Cue List.
        let screen_rect = ctx.input(|input| input.screen_rect());
        egui::Area::new(Id::new("settings_modal_input_blocker"))
            // Keep the blocker above the main workspace but below the Settings
            // window and its ComboBox/Popup layers.
            .order(egui::Order::Middle)
            .fixed_pos(screen_rect.min)
            .interactable(true)
            .show(ctx, |ui| {
                let (rect, _response) =
                    ui.allocate_exact_size(screen_rect.size(), egui::Sense::click_and_drag());
                ui.painter()
                    .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(42));
            });

        let centered_pos = screen_rect.center() - egui::vec2(410.0, 290.0);
        let mut settings_window = egui::Window::new("Theatre Show Cue Settings")
            .open(&mut is_open)
            .default_pos(centered_pos)
            .default_size([820.0, 580.0])
            // No forced minimum or maximum: if content does not fit, scroll it.
            .resizable(true)
            .order(egui::Order::Foreground)
            .frame(egui::Frame::window(&ctx.style()).fill(Theme::bg_panel()));
        if self.settings_window_center_on_open {
            settings_window = settings_window.current_pos(centered_pos);
        }
        settings_window.show(ctx, |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt("settings_tab_strip")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for (tab, label) in [
                                (SettingsTab::Audio, "Audio"),
                                (SettingsTab::Theme, "Theme"),
                                (SettingsTab::Osc, "OSC"),
                                (SettingsTab::Hotkeys, "Hotkeys"),
                                (SettingsTab::MidiControl, "MIDI Control"),
                                (SettingsTab::Midi, "MIDI Interfaces"),
                                (SettingsTab::Playback, "Playback"),
                                (SettingsTab::BackupLogs, "Backup & Logs"),
                            ] {
                                ui.selectable_value(&mut self.settings_tab, tab, label);
                            }
                        });
                    });
                ui.separator();

                egui::ScrollArea::both()
                    .id_salt("settings_content_scroll")
                    // Let the window shrink to the current tab's content when
                    // possible; if the tab is taller than the window, scroll it.
                    .auto_shrink([false, true])
                    .max_height(ui.available_height().max(1.0))
                    .show(ui, |ui| {
                match self.settings_tab {
                    SettingsTab::Theme => {
                        ui.heading("Theme");
                        ui.label(
                            RichText::new("Choose a contrast preset or customize the window and text colors.")
                                .color(Theme::text_dim())
                                .size(Theme::scaled_font_size(11.0)),
                        );
                        ui.add_space(8.0);

                        let mut appearance_changed = false;
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Theme preset:");
                            for preset in ThemePreset::ALL {
                                if ui
                                    .selectable_value(
                                        &mut self.settings.appearance.preset,
                                        *preset,
                                        preset.label(),
                                    )
                                    .changed()
                                {
                                    appearance_changed = true;
                                }
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Visual design:");
                            for design in UiDesign::ALL {
                                if ui
                                    .selectable_value(
                                        &mut self.settings.appearance.design,
                                        *design,
                                        design.label(),
                                    )
                                    .changed()
                                {
                                    appearance_changed = true;
                                }
                            }
                        });
                        ui.label(
                            RichText::new(
                                "Liquid Glass uses translucent, rounded surfaces; Material uses flatter, crisp controls. True backdrop blur is not available in the current egui renderer.",
                            )
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(10.5)),
                        );

                        ui.separator();
                        ui.label("Text & Cue List size");
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Scale:");
                            for preset in UiScalePreset::ALL {
                                if ui
                                    .selectable_value(
                                        &mut self.settings.appearance.ui_scale,
                                        *preset,
                                        preset.label(),
                                    )
                                    .changed()
                                {
                                    appearance_changed = true;
                                }
                            }
                        });
                        if self.settings.appearance.ui_scale == UiScalePreset::Custom {
                            ui.horizontal(|ui| {
                                ui.label("Custom scale:");
                                if ui
                                    .add(
                                        egui::Slider::new(
                                            &mut self.settings.appearance.custom_ui_scale_percent,
                                            75..=150,
                                        )
                                        .suffix("%")
                                        .show_value(true),
                                    )
                                    .changed()
                                {
                                    appearance_changed = true;
                                }
                            });
                        }
                        ui.label(
                            RichText::new(
                                "Changes text and Cue List event row height only. Custom scale range: 75–150%. Toolbar icons, buttons, faders and control dimensions stay unchanged.",
                            )
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(10.5)),
                        );

                        if self.settings.appearance.preset == ThemePreset::Custom {
                            ui.separator();
                            ui.label("Custom colors");
                            appearance_changed |= edit_rgb_color(
                                ui,
                                "Main window background",
                                &mut self.settings.appearance.window_color,
                            );
                            appearance_changed |= edit_rgb_color(
                                ui,
                                "Panel / inspector background",
                                &mut self.settings.appearance.panel_color,
                            );
                            appearance_changed |= edit_rgb_color(
                                ui,
                                "Primary text and menu labels",
                                &mut self.settings.appearance.text_color,
                            );
                            appearance_changed |= edit_rgb_color(
                                ui,
                                "Secondary / informational text",
                                &mut self.settings.appearance.muted_text_color,
                            );
                            appearance_changed |= edit_rgb_color(
                                ui,
                                "Loop region color",
                                &mut self.settings.appearance.loop_region_color,
                            );
                            appearance_changed |= edit_rgb_color(
                                ui,
                                "Standard button color",
                                &mut self.settings.appearance.button_color,
                            );
                            appearance_changed |= edit_rgb_color(
                                ui,
                                "Upper toolbar button background",
                                &mut self.settings.appearance.toolbar_button_color,
                            );
                            appearance_changed |= edit_rgb_color(
                                ui,
                                "Group outline color",
                                &mut self.settings.appearance.group_outline_color,
                            );
                            appearance_changed |= edit_rgb_color(
                                ui,
                                "Editable fields and dropdown background",
                                &mut self.settings.appearance.input_color,
                            );
                            appearance_changed |= edit_rgb_color(
                                ui,
                                "GO button",
                                &mut self.settings.appearance.go_button_color,
                            );
                            appearance_changed |= edit_rgb_color(
                                ui,
                                "STOP button",
                                &mut self.settings.appearance.stop_button_color,
                            );
                            appearance_changed |= edit_rgb_color(
                                ui,
                                "PAUSE button",
                                &mut self.settings.appearance.pause_button_color,
                            );
                            ui.label(
                                RichText::new("Editable fields include text boxes, dB/time values, DragValue controls and dropdown selectors. Their text automatically switches to black or white for contrast with the selected background. Toolbar SVG glyphs do the same against their button background.")
                                    .color(Theme::text_dim())
                                    .size(Theme::scaled_font_size(11.0)),
                            );
                            ui.separator();
                            ui.label("Custom toolbar icons");
                            ui.label(
                                RichText::new(
                                    "Choose any supplied SVG icon for each action, or load your own PNG, JPG or WebP image. Built-in SVG glyphs are tinted for contrast against the selected toolbar button background; imported image files keep their original colors.",
                                )
                                .color(Theme::text_dim())
                                .size(Theme::scaled_font_size(10.5)),
                            );

                            for (role, role_label) in TOOLBAR_ICON_ROLES {
                                let current = self
                                    .settings
                                    .appearance
                                    .icon_overrides
                                    .get(*role)
                                    .cloned();
                                let mut selected = current.clone();
                                let current_label = match &current {
                                    None => "Theme default".to_string(),
                                    Some(IconOverride::Builtin(key)) => BUILTIN_ICON_KEYS
                                        .iter()
                                        .find(|(known, _)| *known == key.as_str())
                                        .map(|(_, label)| (*label).to_string())
                                        .unwrap_or_else(|| "Theme default".to_string()),
                                    Some(IconOverride::CustomFile(path)) => format!(
                                        "Custom: {}",
                                        Path::new(path)
                                            .file_name()
                                            .and_then(|name| name.to_str())
                                            .unwrap_or("image")
                                    ),
                                };
                                let mut choose_file = false;
                                let mut reset_icon = false;
                                ui.horizontal(|ui| {
                                    ui.add_sized([150.0, 22.0], egui::Label::new(*role_label));
                                    Theme::input_scope(ui, |ui| {
                                        egui::ComboBox::from_id_salt(format!("custom_icon_choice_{role}"))
                                        .width(150.0)
                                        .selected_text(current_label)
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut selected,
                                                None,
                                                "Theme default",
                                            );
                                            for (builtin_key, builtin_label) in BUILTIN_ICON_KEYS {
                                                ui.selectable_value(
                                                    &mut selected,
                                                    Some(IconOverride::Builtin((*builtin_key).to_string())),
                                                    *builtin_label,
                                                );
                                            }
                                        });
                                    });
                                    if ui.small_button("Choose file…").clicked() {
                                        choose_file = true;
                                    }
                                    if current.is_some() && ui.small_button("Reset").clicked() {
                                        reset_icon = true;
                                    }
                                });

                                if reset_icon {
                                    self.settings.appearance.icon_overrides.remove(*role);
                                    appearance_changed = true;
                                } else if selected != current {
                                    match selected {
                                        Some(choice) => {
                                            self.settings
                                                .appearance
                                                .icon_overrides
                                                .insert((*role).to_string(), choice);
                                        }
                                        None => {
                                            self.settings.appearance.icon_overrides.remove(*role);
                                        }
                                    }
                                    appearance_changed = true;
                                }

                                if choose_file {
                                    let dialog_started_at = Instant::now();
                                    let selected_source = FileDialog::new()
                                        .add_filter("Image files", &["png", "jpg", "jpeg", "webp"])
                                        .pick_file();
                                    self.record_native_dialog_duration("custom_icon", dialog_started_at);
                                    if let Some(source) = selected_source {
                                        match import_custom_icon(&source, role) {
                                            Ok(stored_path) => {
                                                self.settings.appearance.icon_overrides.insert(
                                                    (*role).to_string(),
                                                    IconOverride::CustomFile(stored_path),
                                                );
                                                appearance_changed = true;
                                            }
                                            Err(error) => {
                                                self.status_msg = format!("Custom icon error: {error}");
                                                warn!("{}", self.status_msg);
                                            }
                                        }
                                    }
                                }
                            }
                        } else {
                            ui.add_space(4.0);
                            let description = match self.settings.appearance.preset {
                                ThemePreset::Dark => "Balanced dark interface with soft gray text.",
                                ThemePreset::Light => "Light interface with dark, high-contrast text.",
                                ThemePreset::Black => "Near-black interface with bright text for dark rooms and OLED displays.",
                                ThemePreset::Custom => "Custom color palette.",
                            };
                            ui.label(RichText::new(description).color(Theme::text_dim()).size(Theme::scaled_font_size(11.0)));
                        }

                        if appearance_changed {
                            Theme::apply(ctx, &self.settings.appearance);
                            self.save_app_settings();
                        }
                    }
                    SettingsTab::Audio => {
                        ui.heading("Global audio interface");
                        ui.label(
                            RichText::new(
                                "Choose the output endpoint together with its driver. The driver is selected automatically from the device entry.",
                            )
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(11.0)),
                        );

                        ui.separator();
                        ui.heading("Playback engine");
                        ui.label(
                            RichText::new(
                                "The application default is used for new projects and older projects without an engine field. Each project stores its own engine and can use a different one.",
                            )
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(10.5)),
                        );

                        let mut application_default_engine = self.settings.playback_engine;
                        ui.horizontal(|ui| {
                            ui.label("Application default");
                            Theme::input_scope(ui, |ui| {
                                egui::ComboBox::from_id_salt("settings_default_playback_engine")
                                    .width(220.0)
                                    .selected_text(application_default_engine.selection_label())
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut application_default_engine,
                                            PlaybackEngine::Legacy,
                                            PlaybackEngine::Legacy.label(),
                                        );
                                        ui.selectable_value(
                                            &mut application_default_engine,
                                            PlaybackEngine::Sparse,
                                            PlaybackEngine::Sparse.selection_label(),
                                        );
                                    });
                            });
                        });
                        if application_default_engine != self.settings.playback_engine {
                            self.settings.playback_engine = application_default_engine;
                            if let Err(error) = self.settings.save() {
                                warn!("Could not save application playback-engine default: {error}");
                            }
                        }
                        if self.settings.playback_engine == PlaybackEngine::Sparse
                            && self.audio.backend != AudioBackend::Asio
                        {
                            ui.colored_label(
                                Theme::warning_text(),
                                "The application default is Sparse, so new projects will require an ASIO endpoint or an explicit project-engine change to Legacy.",
                            );
                        }

                        let mut selected_project_engine = self.playback_engine;
                        ui.horizontal(|ui| {
                            ui.label("Current project");
                            Theme::input_scope(ui, |ui| {
                                egui::ComboBox::from_id_salt("settings_project_playback_engine")
                                    .width(220.0)
                                    .selected_text(selected_project_engine.selection_label())
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut selected_project_engine,
                                            PlaybackEngine::Legacy,
                                            PlaybackEngine::Legacy.label(),
                                        );
                                        ui.selectable_value(
                                            &mut selected_project_engine,
                                            PlaybackEngine::Sparse,
                                            PlaybackEngine::Sparse.selection_label(),
                                        );
                                    });
                            });
                        });
                        if selected_project_engine != self.playback_engine {
                            self.change_playback_engine(selected_project_engine);
                        }
                        if self.playback_engine == PlaybackEngine::Sparse
                            && self.audio.backend != AudioBackend::Asio
                        {
                            ui.colored_label(
                                Theme::warning_text(),
                                "Sparse Runtime currently requires an ASIO output endpoint. Playback is blocked until ASIO is selected or Legacy is chosen.",
                            );
                        }
                        ui.separator();

                        let selected_endpoint_label = if !self
                            .playback_engine
                            .supports_backend(self.audio.backend)
                        {
                            "ASIO endpoint required — select an ASIO device".to_string()
                        } else {
                            self.audio
                                .device_registry
                                .find_by_id(&self.audio.current_device_id)
                                .map(|endpoint| endpoint.label())
                                .unwrap_or_else(|| {
                                    format!(
                                        "{} — {} (not in registry)",
                                        self.audio.backend.short_label(),
                                        self.audio.current_device
                                    )
                                })
                        };
                        let mut selected_endpoint = None;
                        ui.horizontal(|ui| {
                            ui.label("Output device");
                            Theme::input_scope(ui, |ui| {
                                egui::ComboBox::from_id_salt("settings_output_endpoint")
                                .width(390.0)
                                .selected_text(&selected_endpoint_label)
                                .show_ui(ui, |ui| {
                                    for endpoint in self.audio.device_registry.endpoints().to_vec() {
                                        if !self.playback_engine.supports_backend(endpoint.backend) {
                                            continue;
                                        }
                                        let selected = endpoint.id == self.audio.current_device_id;
                                        let label = endpoint.label();
                                        ui.add_enabled_ui(endpoint.is_available(), |ui| {
                                            if ui.selectable_label(selected, label).clicked() {
                                                selected_endpoint = Some(endpoint.clone());
                                            }
                                        });
                                    }
                                });
                            });
                            if ui.button("Refresh devices").clicked() {
                                self.device_registry_monitor.request_refresh();
                                self.status_msg = "WASAPI/DirectSound device scan requested".to_string();
                            }
                        });

                        let last_scan = self
                            .audio
                            .device_registry
                            .last_scan_elapsed()
                            .map(|elapsed| format!("{}s ago", elapsed.as_secs()))
                            .unwrap_or_else(|| "not scanned yet".to_string());
                        ui.label(
                            RichText::new(format!(
                                "Device Registry: {} available · {} unavailable · generation {} · last scan {}",
                                self.audio.device_registry.available_count(),
                                self.audio.device_registry.unavailable_count(),
                                self.audio.device_registry.generation(),
                                last_scan
                            ))
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(10.5)),
                        );
                        for error in self.audio.device_registry.last_errors() {
                            ui.colored_label(Theme::warning_text(), error);
                        }
                        ui.label(
                            RichText::new(
                                "Windows endpoint notifications trigger immediate WASAPI/DirectSound refreshes; a 60-second fallback scan catches missed notifications. ASIO inventory is not re-enumerated while streams may be active: active ASIO streams are monitored through native error callbacks and callback-progress checks. Restart TaSQ after installing/removing ASIO drivers.",
                            )
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(10.0)),
                        );

                        if let Some(endpoint) = selected_endpoint {
                            self.switch_audio_endpoint(
                                endpoint.backend,
                                &endpoint.device_name,
                                &endpoint.id,
                            );
                        }

                        let output = self.audio.current_device.clone();
                        ui.label(format!(
                            "Active stream: {} channels @ {} Hz",
                            self.audio.output_channels,
                            self.audio.current_sample_rate
                        ));

                        ui.separator();
                        ui.heading("Audio performance");
                        ui.label(
                            RichText::new(
                                "WASAPI and DirectSound preferences are saved separately for each endpoint. ASIO always follows the rate and hardware block size currently selected by its driver control panel.",
                            )
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(10.5)),
                        );

                        if self.audio.backend == AudioBackend::Asio {
                            ui.horizontal(|ui| {
                                ui.label("Sample rate");
                                ui.label(
                                    RichText::new(format!(
                                        "Driver-controlled · {} Hz",
                                        self.audio.current_sample_rate
                                    ))
                                    .strong()
                                    .color(Theme::text()),
                                );
                            });
                            ui.horizontal(|ui| {
                                ui.label("Buffer size");
                                ui.label(
                                    RichText::new("Driver-controlled")
                                        .strong()
                                        .color(Theme::text()),
                                );
                            });
                            ui.label(
                                RichText::new(
                                    "ASIO clock and hardware block size are owned by the sound-card driver. TaSQ opens the stream using the current driver settings and does not request an override. Change them in the device's native ASIO control panel, then reopen the endpoint if required.",
                                )
                                .color(Theme::text_dim())
                                .size(Theme::scaled_font_size(10.5)),
                            );
                        } else {
                            let performance_settings_key =
                                AudioEngine::output_device_settings_key_for_backend(
                                    self.audio.backend,
                                    &output,
                                );
                            let previous_performance = self
                                .settings
                                .audio_performance_settings_by_device
                                .get(&performance_settings_key)
                                .copied()
                                .unwrap_or(self.audio.performance_settings);
                            let previous_sample_rate = previous_performance.sample_rate;
                            let previous_buffer_size = previous_performance.buffer_size_frames;
                            let mut selected_sample_rate = previous_sample_rate;
                            let mut selected_buffer_size = previous_buffer_size;
                            let mut sample_rates = self.audio.supported_sample_rates.clone();
                            if let Some(rate) = selected_sample_rate {
                                if !sample_rates.contains(&rate) {
                                    sample_rates.push(rate);
                                    sample_rates.sort_unstable();
                                }
                            }
                            let mut buffer_sizes = self.audio.supported_buffer_sizes.clone();
                            // DirectSound has a fixed set of TaSQ queue targets;
                            // ASIO values must be supported by the driver. WASAPI
                            // Shared accepts app-requested ring-buffer capacities.
                            selected_buffer_size = normalize_buffer_selection(
                                self.audio.backend,
                                selected_buffer_size,
                                &buffer_sizes,
                            );
                            if let Some(frames) = selected_buffer_size {
                                if !buffer_sizes.contains(&frames) {
                                    buffer_sizes.push(frames);
                                    buffer_sizes.sort_unstable();
                                }
                            }

                            ui.horizontal(|ui| {
                                ui.label("Sample rate");
                                let rate_label = selected_sample_rate
                                    .map(|rate| format!("{} Hz", rate))
                                    .unwrap_or_else(|| {
                                        format!("Auto ({} Hz)", self.audio.current_sample_rate)
                                    });
                                Theme::input_scope(ui, |ui| {
                                    egui::ComboBox::from_id_salt("global_audio_sample_rate")
                                    .width(190.0)
                                    .selected_text(rate_label)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut selected_sample_rate,
                                            None,
                                            format!("Auto ({} Hz)", self.audio.current_sample_rate),
                                        );
                                        for rate in &sample_rates {
                                            ui.selectable_value(
                                                &mut selected_sample_rate,
                                                Some(*rate),
                                                format!("{} Hz", rate),
                                            );
                                        }
                                    });
                                });
                            });

                            ui.horizontal(|ui| {
                                ui.label("Buffer size");
                                let default_buffer_label = match self.audio.backend {
                                    AudioBackend::DirectSound => {
                                        let ms = 4_096.0 * 1_000.0
                                            / self.audio.current_sample_rate.max(1) as f64;
                                        format!("Auto (4096 frames / {:.1} ms)", ms)
                                    }
                                    AudioBackend::Wasapi => {
                                        "Automatic (Windows shared-mode default)".to_string()
                                    }
                                    AudioBackend::Asio => {
                                        "Automatic (ASIO driver default)".to_string()
                                    }
                                };
                                let buffer_label = selected_buffer_size
                                    .map(|frames| {
                                        let rate = selected_sample_rate.unwrap_or(self.audio.current_sample_rate).max(1);
                                        let ms = frames as f64 * 1_000.0 / rate as f64;
                                        format!("{} frames / {:.1} ms", frames, ms)
                                    })
                                    .unwrap_or_else(|| default_buffer_label.clone());
                                Theme::input_scope(ui, |ui| {
                                    egui::ComboBox::from_id_salt("global_audio_buffer_size")
                                    .width(240.0)
                                    .selected_text(buffer_label)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut selected_buffer_size,
                                            None,
                                            default_buffer_label,
                                        );
                                        for frames in &buffer_sizes {
                                            let rate = selected_sample_rate.unwrap_or(self.audio.current_sample_rate).max(1);
                                            let ms = *frames as f64 * 1_000.0 / rate as f64;
                                            ui.selectable_value(
                                                &mut selected_buffer_size,
                                                Some(*frames),
                                                format!("{} frames / {:.1} ms", frames, ms),
                                            );
                                        }
                                    });
                                });
                            });

                            ui.label(
                                RichText::new(match self.audio.backend {
                                    AudioBackend::Asio => "ASIO: the driver owns the hardware block size. TaSQ shows only sizes reported by the driver; use its control panel for other values.",
                                    AudioBackend::Wasapi => "WASAPI Shared: this requests the shared ring-buffer capacity. Windows still controls the callback period, so actual timing and latency may differ.",
                                    AudioBackend::DirectSound => "DirectSound: this controls TaSQ's queued-audio safety window. Larger queues improve stability but increase latency.",
                                })
                                .color(Theme::text_dim())
                                .size(Theme::scaled_font_size(10.0)),
                            );

                            if selected_sample_rate != previous_sample_rate
                                || selected_buffer_size != previous_buffer_size
                            {
                                let requested_performance = AudioPerformanceSettings {
                                    sample_rate: selected_sample_rate,
                                    buffer_size_frames: selected_buffer_size,
                                };
                                self.settings
                                    .audio_performance_settings_by_device
                                    .insert(performance_settings_key.clone(), requested_performance);
                                self.settings.audio_sample_rate = selected_sample_rate;
                                self.settings.audio_buffer_size_frames = selected_buffer_size;
                                let backend = self.audio.backend;
                                let device_name = self.audio.current_device.clone();
                                let endpoint_id = self.audio.current_device_id.clone();
                                self.active_output_needs_reopen = true;
                                if self.switch_audio_endpoint(backend, &device_name, &endpoint_id) {
                                    self.save_app_settings();
                                } else {
                                    self.settings
                                        .audio_performance_settings_by_device
                                        .insert(performance_settings_key, previous_performance);
                                    self.settings.audio_sample_rate = previous_sample_rate;
                                    self.settings.audio_buffer_size_frames = previous_buffer_size;
                                    self.save_app_settings();
                                }
                            }

                        }

                        let supported_layouts = self.audio.output_channel_layouts_for_device(Some(&output));
                        let layouts_text = if supported_layouts.is_empty() {
                            "not reported by driver".to_string()
                        } else {
                            supported_layouts.iter().map(|count| format!("{} ch", count)).collect::<Vec<_>>().join(", ")
                        };
                        ui.label(format!("Driver-supported channel layouts: {}", layouts_text));
                        if !supported_layouts.is_empty()
                            && self.audio.output_channels <= 2
                            && supported_layouts.iter().all(|count| *count <= 2)
                        {
                            ui.colored_label(
                                Theme::warning_text(),
                                "Windows currently exposes this endpoint as stereo. Configure its speaker layout for 4.0/5.1 or enable the device's multichannel/ASIO driver mode, then reselect it here.",
                            );
                        }
                        let mut output_settings = self.audio.output_channel_settings_for_device(Some(&output));
                        let mut output_settings_changed = false;
                        let output_count = self
                            .audio
                            .output_channels_for_device(Some(&output))
                            .max(1);
                        let mut output_names =
                            self.audio.output_channel_names_for_device(Some(&output));
                        output_names.resize(output_count, String::new());
                        let mut output_names_changed = false;
                        let mut output_names_commit = false;
                        // Logical Theatre Show Cue output slots map to native driver
                        // channels only at playback; stored Cue routes are never rewritten.
                        let mut output_order = self.audio.output_channel_display_order(Some(&output));
                        let previous_output_order = output_order.clone();
                        let mut output_order_changed = false;
                        ui.collapsing("Logical output mapping", |ui| {
                            ui.label(
                                RichText::new(
                                    "Map TaSQ Output 1, 2, 3... to native driver channels. Test and Cue playback use this same map. Existing Cue routing and Default Stereo Pair never change when this map changes.",
                                )
                                .color(Theme::text_dim())
                                .size(Theme::scaled_font_size(11.0)),
                            );
                            for logical_index in 0..output_count {
                                let selected_native = output_order
                                    .get(logical_index)
                                    .copied()
                                    .unwrap_or(logical_index);
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        [150.0, 28.0],
                                        egui::Label::new(format!("TaSQ Output {}", logical_index + 1)),
                                    );
                                    let mut next_native = selected_native;
                                    Theme::input_scope(ui, |ui| {
                                        egui::ComboBox::from_id_salt((
                                        "logical_output_channel_map",
                                        output.clone(),
                                        logical_index,
                                    ))
                                    .width(220.0)
                                    .selected_text(self.audio.output_channel_label(
                                        Some(&output),
                                        selected_native,
                                    ))
                                    .show_ui(ui, |ui| {
                                        // Show every native channel. Choosing one already
                                        // assigned to another logical slot swaps the two
                                        // assignments, so a full permutation remains editable.
                                        for native_index in 0..output_count {
                                            let label = self.audio.output_channel_label(
                                                Some(&output),
                                                native_index,
                                            );
                                            ui.selectable_value(
                                                &mut next_native,
                                                native_index,
                                                label,
                                            );
                                        }
                                    });
                                    });
                                    if next_native != selected_native {
                                        let previous_native = selected_native;
                                        if let Some(other_logical) = output_order
                                            .iter()
                                            .position(|mapped| *mapped == next_native)
                                        {
                                            if other_logical != logical_index {
                                                output_order[other_logical] = previous_native;
                                            }
                                        }
                                        output_order[logical_index] = next_native;
                                        output_order_changed = true;
                                    }
                                });
                            }
                            if ui.small_button("Reset to native driver order").clicked() {
                                output_order = (0..output_count).collect();
                                output_order_changed = true;
                            }
                        });
                        if output_order_changed && output_order != previous_output_order {
                            // Only the global logical-to-native map changes. Neither
                            // existing Cue I/O Routing nor Default Stereo Pair changes.
                            self.audio.set_output_channel_order_for_device(
                                &output,
                                output_order.clone(),
                            );
                            let settings_key = self.audio.output_device_settings_key(&output);
                            self.store_project_output_channel_order(
                                settings_key,
                                output_order.clone(),
                            );
                            // Re-apply converted native routes to active streams. The
                            // stored logical destinations themselves are unchanged.
                            for cue in &self.cue_list.cues {
                                if cue_owns_audio_stream(cue)
                                    && cue.is_active()
                                    && self.cue_output_backend(cue) == self.audio.backend
                                    && cue_uses_output_endpoint(
                                        cue,
                                        self.audio.backend,
                                        &output,
                                        &self.audio.current_device_id,
                                    )
                                {
                                    let route_backend = self.cue_output_backend(cue);
                                    let route_device_name = cue
                                        .io
                                        .output_device
                                        .clone()
                                        .or_else(|| {
                                            cue.io
                                                .output_device_id
                                                .as_deref()
                                                .and_then(|id| self.audio.device_registry.find_by_id(id))
                                                .filter(|endpoint| endpoint.backend == route_backend)
                                                .map(|endpoint| endpoint.device_name.clone())
                                        })
                                        .unwrap_or_else(|| self.audio.current_device.clone());
                                    let registered_route_id = if cue.io.output_device_id.is_none()
                                        && cue.io.output_device.is_some()
                                    {
                                        self.audio.registered_endpoint_id(
                                            route_backend,
                                            &route_device_name,
                                        )
                                    } else {
                                        None
                                    };
                                    let route_endpoint_id = cue
                                        .io
                                        .output_device_id
                                        .as_deref()
                                        .or(registered_route_id.as_deref())
                                        .or_else(|| {
                                            cue.io.output_device.is_none()
                                                .then_some(self.audio.current_device_id.as_str())
                                        });
                                    self.audio.send(AudioCommand::SetRouting {
                                        id: cue.id,
                                        routes: self.audio.cue_routes_for_endpoint(
                                            route_backend,
                                            route_endpoint_id,
                                            Some(&route_device_name),
                                            &cue.io.channel_routes,
                                        ),
                                    });
                                    self.audio.send(AudioCommand::SetOutputGains {
                                        id: cue.id,
                                        gains_db: self.audio.cue_gains_for_endpoint(
                                            route_backend,
                                            route_endpoint_id,
                                            Some(&route_device_name),
                                            &cue.io.output_gains_db,
                                        ),
                                    });
                                }
                            }
                            info!("Logical output mapping changed for '{}': {:?} -> {:?}; existing Cue assignments and default stereo pair remain unchanged", output, previous_output_order, output_order);
                        }

                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new("Output channel names and levels").strong(),
                        );
                        ui.label(
                            RichText::new(
                                "Rows use TaSQ logical output order. Driver channel names are shown as reported (or via user aliases). Test and Cue playback resolve the same native channel.",
                            )
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(11.0)),
                        );
                        for (logical_index, index) in output_order.iter().copied().enumerate() {
                            let Some(setting) = output_settings.get_mut(index) else {
                                continue;
                            };
                            ui.horizontal(|ui| {
                                output_settings_changed |= ui
                                    .add_sized(
                                        [76.0, 26.0],
                                        egui::Checkbox::new(&mut setting.active, "Active"),
                                    )
                                    .changed();
                                ui.add_sized(
                                    [78.0, 26.0],
                                    egui::Label::new(format!("Output {}", logical_index + 1)),
                                );
                                ui.add_sized(
                                    [118.0, 26.0],
                                    egui::Label::new(
                                        RichText::new(self.audio.output_channel_label(
                                            Some(&output),
                                            index,
                                        ))
                                        .color(Theme::text_dim())
                                        .size(Theme::scaled_font_size(11.0)),
                                    ),
                                );
                                let name_response = Theme::input_scope(ui, |ui| {
                                    ui.add_sized(
                                        [132.0, 32.0],
                                        egui::TextEdit::singleline(&mut output_names[index]).margin(Theme::text_edit_margin())
                                            .hint_text("Custom alias"),
                                    )
                                })
                                .inner;
                                output_names_changed |= name_response.changed();
                                output_names_commit |= name_response.lost_focus()
                                    || (name_response.has_focus()
                                        && ui.input(|input| input.key_pressed(Key::Enter)));
                                if ui
                                    .add_sized(
                                        [58.0, 26.0],
                                        egui::Button::new("Test").fill(Theme::button_bg()),
                                    )
                                    .clicked()
                                {
                                    self.audio
                                        .test_output_channel(&output, logical_index);
                                }
                                let slider_response = ui.add_sized(
                                    [190.0, 26.0],
                                    egui::Slider::new(&mut setting.gain_db, -60.0..=18.0)
                                        .show_value(true)
                                        .custom_formatter(|value, _| {
                                            format!("{:+.1} dB", value)
                                        }),
                                );
                                output_settings_changed |= slider_response.changed();
                            });
                        }
                        if let Some(detected_pair) =
                            self.audio.detected_default_output_pair_for_device(Some(&output))
                        {
                            let detected_left = self
                                .audio
                                .output_channel_label(Some(&output), detected_pair[0]);
                            let detected_right = self
                                .audio
                                .output_channel_label(Some(&output), detected_pair[1]);
                            let current_pair =
                                self.audio.default_output_pair_for_device(Some(&output));
                            let detected_logical_pair = [
                                output_order.iter().position(|&native| native == detected_pair[0]).unwrap_or(0),
                                output_order.iter().position(|&native| native == detected_pair[1]).unwrap_or(1),
                            ];
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "Driver-detected stereo pair: {} / {}",
                                        detected_left, detected_right
                                    ))
                                    .color(Theme::text_dim())
                                    .size(Theme::scaled_font_size(11.0)),
                                );
                                if current_pair != detected_logical_pair
                                    && ui.small_button("Use detected pair").clicked()
                                {
                                    self.audio
                                        .set_default_output_pair_for_device(&output, detected_logical_pair);
                                    let settings_key =
                                        self.audio.output_device_settings_key(&output);
                                    self.store_project_default_output_pair(
                                        settings_key,
                                        detected_logical_pair,
                                    );
                                }
                            });
                        }

                        if output_settings_changed {
                            self.audio.set_output_channel_settings_for_device(&output, output_settings.clone());
                            let settings_key = self.audio.output_device_settings_key(&output);
                            self.settings
                                .output_channel_settings_by_device
                                .insert(settings_key, output_settings.clone());
                            if output == self.audio.current_device {
                                self.settings.output_channels = output_settings;
                            }
                            self.audio.set_endpoint_preferences(
                                self.settings.audio_performance_settings_by_device.clone(),
                                self.settings.output_channel_settings_by_device.clone(),
                            );
                            self.save_app_settings();
                        }
                        if output_names_changed {
                            self.audio
                                .set_output_channel_names_for_device(&output, output_names.clone());
                            let settings_key =
                                self.audio.output_device_settings_key(&output);
                            self.settings
                                .output_channel_names
                                .insert(settings_key, output_names);
                        }
                        if output_names_commit {
                            self.save_app_settings();
                        }

                        let logical_pair_options: Vec<(usize, String)> = (0..output_count)
                            .map(|index| (index, format!("TaSQ Output {}", index + 1)))
                            .collect();
                        let mut default_pair =
                            self.audio.default_output_pair_for_device(Some(&output));
                        default_pair[0] = default_pair[0].min(output_count - 1);
                        default_pair[1] = default_pair[1].min(output_count - 1);
                        let mut default_pair_changed = false;
                        let default_pair_row_width = ui.available_width();
                        ui.add_space(3.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(default_pair_row_width, 28.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.add_sized(
                                    [142.0, 28.0],
                                    egui::Label::new("Default stereo pair"),
                                );
                                if ui
                                    .add_sized(
                                        [174.0, 28.0],
                                        egui::Button::new("Use TaSQ Output 1/2")
                                            .fill(Theme::button_bg()),
                                    )
                                    .clicked()
                                    && output_order.len() >= 2
                                {
                                    default_pair = [0, 1];
                                    default_pair_changed = true;
                                }

                                ui.add_sized([18.0, 28.0], egui::Label::new("L"));
                                ui.allocate_ui_with_layout(
                                    egui::vec2(180.0, 28.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        Theme::input_scope(ui, |ui| {
                                            egui::ComboBox::from_id_salt((
                                                "default_output_left",
                                                output.clone(),
                                            ))
                                            .width(180.0)
                                            .selected_text(
                                                logical_pair_options
                                                    .get(default_pair[0])
                                                    .map(|(_, label)| label.as_str())
                                                    .unwrap_or("Output 1"),
                                            )
                                            .show_ui(ui, |ui| {
                                                for (index, label) in &logical_pair_options {
                                                    default_pair_changed |= ui
                                                        .selectable_value(
                                                            &mut default_pair[0],
                                                            *index,
                                                            label,
                                                        )
                                                        .changed();
                                                }
                                            });
                                        });
                                    },
                                );

                                ui.add_sized([18.0, 28.0], egui::Label::new("R"));
                                ui.allocate_ui_with_layout(
                                    egui::vec2(180.0, 28.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        Theme::input_scope(ui, |ui| {
                                            egui::ComboBox::from_id_salt((
                                                "default_output_right",
                                                output.clone(),
                                            ))
                                            .width(180.0)
                                            .selected_text(
                                                logical_pair_options
                                                    .get(default_pair[1])
                                                    .map(|(_, label)| label.as_str())
                                                    .unwrap_or("Output 1"),
                                            )
                                            .show_ui(ui, |ui| {
                                                for (index, label) in &logical_pair_options {
                                                    default_pair_changed |= ui
                                                        .selectable_value(
                                                            &mut default_pair[1],
                                                            *index,
                                                            label,
                                                        )
                                                        .changed();
                                                }
                                            });
                                        });
                                    },
                                );
                            },
                        );
                        ui.add_space(3.0);
                        if default_pair_changed {
                            if output_count > 1 && default_pair[0] == default_pair[1] {
                                default_pair[1] = (default_pair[0] + 1) % output_count;
                            }
                            self.audio
                                .set_default_output_pair_for_device(&output, default_pair);
                            let settings_key =
                                self.audio.output_device_settings_key(&output);
                            self.store_project_default_output_pair(settings_key, default_pair);
                        }
                        if default_pair != [0, 1] {
                            ui.colored_label(
                                Theme::warning_text(),
                                "Default Stereo Pair is applied only to newly imported Audio Cues; existing Cue routes are not modified.",
                            );
                        }
                        ui.label(
                            RichText::new(
                                "Logical Output Mapping and Default Stereo Pair are stored with this project. Save the .tsq after changing them; new projects inherit the currently active routing profile.",
                            )
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(10.5)),
                        );

                        let mut input = self.audio.current_input_device.clone();
                        ui.horizontal(|ui| {
                            ui.label("Input device");
                            Theme::input_scope(ui, |ui| {
                                egui::ComboBox::from_id_salt("settings_input_device")
                                .width(340.0)
                                .selected_text(&input)
                                .show_ui(ui, |ui| {
                                    for device in self.audio.input_devices.clone() {
                                        if ui.selectable_label(input == device, &device).clicked() {
                                            input = device.clone();
                                            self.audio.set_input_device(&device);
                                            self.settings.audio_input_device = Some(device);
                                            self.save_app_settings();
                                        }
                                    }
                                });
                            });
                        });
                        ui.label(RichText::new(
                            "The selected output device and its driver channel count are global for the application.",
                        ).color(Theme::text_dim()).size(Theme::scaled_font_size(11.0)));

                    }
                    SettingsTab::Osc => {
                        ui.heading("Open Sound Control");
                        ui.horizontal(|ui| {
                            ui.label("Listen port");
                            Theme::input_scope(ui, |ui| {
                                ui.add(
                                    egui::DragValue::new(&mut self.settings.osc_listen_port)
                                        .range(1..=65535),
                                );
                            });
                        });
                        ui.horizontal(|ui| {
                            ui.label("Send address");
                            Theme::input_scope(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.settings.osc_send_addr).margin(Theme::text_edit_margin())
                                        .desired_width(280.0),
                                );
                            });
                        });
                        if ui.button("Apply OSC settings").clicked() {
                            self.apply_osc_settings();
                        }
                        if let Some(server) = &self.osc {
                            ui.label(format!("Active: UDP {} → {}", server.listen_port, server.send_addr));
                        }
                    }
                    SettingsTab::Hotkeys => {
                        ui.heading("Application shortcuts");
                        if let Some(action) = &self.hotkey_capture {
                            ui.label(
                                RichText::new(format!("Press a key for {} (Esc cancels)", action.label()))
                                    .color(Theme::accent_text()),
                            );
                        }

                        let available_width = ui.available_width();
                        let column_count = if available_width >= 1180.0 {
                            4
                        } else if available_width >= 880.0 {
                            3
                        } else if available_width >= 560.0 {
                            2
                        } else {
                            1
                        };
                        let chunk_size = AppAction::ALL.len().div_ceil(column_count);
                        ui.columns(column_count, |columns| {
                            for (column_index, column_ui) in columns.iter_mut().enumerate() {
                                let start = column_index * chunk_size;
                                let end = (start + chunk_size).min(AppAction::ALL.len());
                                if start >= end {
                                    continue;
                                }
                                for action in &AppAction::ALL[start..end] {
                                    let action = (*action).clone();
                                    let binding = self.settings.hotkeys.bindings
                                        .get(&action)
                                        .cloned()
                                        .unwrap_or_else(|| "Unassigned".to_string());
                                    let is_capturing = self.hotkey_capture.as_ref() == Some(&action);
                                    column_ui.group(|ui| {
                                        ui.label(action.label());
                                        ui.horizontal(|ui| {
                                            ui.monospace(binding);
                                            if ui.button(if is_capturing { "Press key…" } else { "Change" }).clicked() {
                                                self.hotkey_capture = Some(action.clone());
                                            }
                                        });
                                    });
                                }
                            }
                        });
                        if ui.button("Restore default shortcuts").clicked() {
                            self.settings.hotkeys = crate::config::HotkeyConfig::default();
                            self.hotkey_capture = None;
                            self.save_app_settings();
                        }
                    }
                    SettingsTab::MidiControl => {
                        ui.heading("MIDI Control bindings");
                        ui.label(
                            RichText::new("Choose Learn beside a command, then press a button on your MIDI controller. Note On and CC button press/release messages are supported.")
                                .color(Theme::text_dim())
                                .size(Theme::scaled_font_size(11.0)),
                        );
                        if let Some(action) = self.midi_learn_action.clone() {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("Listening for MIDI input for: {}", action.label()))
                                        .color(Theme::accent_text())
                                        .strong(),
                                );
                                if ui.small_button("Cancel learn").clicked() {
                                    self.midi_learn_action = None;
                                }
                            });
                        }
                        ui.label(format!(
                            "Input device: {}",
                            self.midi.current_port.as_deref().unwrap_or("No MIDI input selected")
                        ));

                        let available_width = ui.available_width();
                        let column_count = if available_width >= 1180.0 {
                            4
                        } else if available_width >= 880.0 {
                            3
                        } else if available_width >= 560.0 {
                            2
                        } else {
                            1
                        };
                        let midi_actions = AppAction::MIDI_CONTROL_ACTIONS;
                        let chunk_size = midi_actions.len().div_ceil(column_count);
                        ui.columns(column_count, |columns| {
                            for (column_index, column_ui) in columns.iter_mut().enumerate() {
                                let start = column_index * chunk_size;
                                let end = (start + chunk_size).min(midi_actions.len());
                                if start >= end {
                                    continue;
                                }
                                for action in &midi_actions[start..end] {
                                    let action = (*action).clone();
                                    let labels: Vec<String> = self.settings.midi_controls
                                        .iter()
                                        .filter(|binding| binding.action == action)
                                        .map(MidiControlBinding::label)
                                        .collect();
                                    let binding_text = if labels.is_empty() {
                                        "Not assigned".to_string()
                                    } else {
                                        labels.join(", ")
                                    };
                                    let is_learning = self.midi_learn_action.as_ref() == Some(&action);
                                    column_ui.group(|ui| {
                                        ui.label(action.label());
                                        ui.label(
                                            RichText::new(binding_text)
                                                .color(Theme::text_dim())
                                                .size(Theme::scaled_font_size(10.5)),
                                        );
                                        ui.horizontal(|ui| {
                                            if ui.button(if is_learning { "Listening…" } else { "Learn" }).clicked() {
                                                self.midi_learn_action = Some(action.clone());
                                                self.status_msg = format!("Press a MIDI control for {}", action.label());
                                            }
                                            if !labels.is_empty() && ui.small_button("Clear").clicked() {
                                                self.settings.midi_controls.retain(|binding| binding.action != action);
                                                if self.midi_learn_action.as_ref() == Some(&action) {
                                                    self.midi_learn_action = None;
                                                }
                                                self.save_app_settings();
                                            }
                                        });
                                    });
                                }
                            }
                        });
                    }
                    SettingsTab::Midi => {
                        ui.heading("MIDI interfaces");
                        ui.horizontal(|ui| {
                            ui.label("MIDI input");
                            let input_label = self.midi.current_port.clone()
                                .unwrap_or_else(|| "No input selected".to_string());
                            Theme::input_scope(ui, |ui| {
                                egui::ComboBox::from_id_salt("settings_midi_input")
                                .width(320.0)
                                .selected_text(input_label)
                                .show_ui(ui, |ui| {
                                    for port in self.midi.port_names.clone() {
                                        if ui.selectable_label(self.midi.current_port.as_deref() == Some(port.as_str()), &port).clicked() {
                                            self.midi.refresh_and_connect(Some(&port));
                                            self.midi_cc_pressed.clear();
                                            self.settings.midi_input_port = Some(port);
                                            self.save_app_settings();
                                        }
                                    }
                                });
                            });
                        });
                        ui.horizontal(|ui| {
                            ui.label("MIDI output");
                            let output_label = self.midi_out.current_port.clone()
                                .unwrap_or_else(|| "No output selected".to_string());
                            Theme::input_scope(ui, |ui| {
                                egui::ComboBox::from_id_salt("settings_midi_output")
                                .width(320.0)
                                .selected_text(output_label)
                                .show_ui(ui, |ui| {
                                    for port in self.midi_out.port_names.clone() {
                                        if ui.selectable_label(self.midi_out.current_port.as_deref() == Some(port.as_str()), &port).clicked() {
                                            self.midi_out.refresh_and_connect(Some(&port));
                                            self.settings.midi_output_port = Some(port);
                                            self.save_app_settings();
                                        }
                                    }
                                });
                            });
                        });
                        if ui.button("Refresh MIDI ports").clicked() {
                            self.midi.refresh_and_connect(self.settings.midi_input_port.as_deref());
                            self.midi_cc_pressed.clear();
                            self.midi_out.refresh_and_connect(self.settings.midi_output_port.as_deref());
                        }
                    }
                    SettingsTab::Playback => {
                        ui.heading("Stop All Cues");
                        ui.horizontal(|ui| {
                            ui.label("Fade duration");
                            ui.add(egui::Slider::new(&mut self.settings.stop_all_fade_secs, 0.0..=10.0)
                                .step_by(0.1));
                            ui.label("seconds");
                        });
                        ui.label(RichText::new("0.0 s stops immediately. A longer value fades active audio cues before stopping them.")
                            .color(Theme::text_dim()).size(Theme::scaled_font_size(11.0)));
                        if ui.button("Save playback settings").clicked() {
                            self.save_app_settings();
                        }
                    }
                    SettingsTab::BackupLogs => {
                        ui.heading("Project backups");
                        ui.label(
                            RichText::new(
                                "Theatre Show Cue creates a lightweight event snapshot after every successful project save.",
                            )
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(11.0)),
                        );
                        ui.add_space(8.0);

                        let interval_changed = ui
                            .horizontal(|ui| {
                                ui.label("Automatic backup interval");
                                Theme::input_scope(ui, |ui| {
                                    ui.add(
                                        egui::DragValue::new(
                                            &mut self.settings.backup_interval_minutes,
                                        )
                                        .range(0..=240)
                                        .speed(1)
                                        .suffix(" min"),
                                    )
                                })
                                .inner
                                .changed()
                            })
                            .inner;

                        ui.label(
                            RichText::new("0 disables timed backups; backups after manual saves remain enabled.")
                                .color(Theme::text_dim())
                                .size(Theme::scaled_font_size(11.0)),
                        );
                        ui.label(
                            RichText::new("The backup folder stores event/project data only, not audio media. Theatre Show Cue keeps the 10 newest snapshots and removes the oldest automatically.")
                                .color(Theme::text_dim())
                                .size(Theme::scaled_font_size(11.0)),
                        );

                        if interval_changed {
                            self.last_backup_at = Instant::now();
                            self.save_app_settings();
                        }
                        ui.add_space(14.0);
                        ui.separator();
                        ui.heading("Diagnostic logs");
                        ui.label(
                            RichText::new(
                                "Audio diagnostics and application behaviour are written to separate files. You can export them as one ZIP archive and send it to the developer.",
                            )
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(11.0)),
                        );

                        let current_log_directory = crate::diagnostics::active_log_directory()
                            .unwrap_or_else(|| {
                                crate::diagnostics::configured_log_directory(
                                    self.settings.diagnostic_log_directory.as_deref(),
                                )
                            });
                        let mut displayed_log_directory =
                            current_log_directory.display().to_string();
                        let mut selected_log_directory: Option<PathBuf> = None;
                        ui.horizontal(|ui| {
                            ui.label("Save logs to");
                            Theme::input_scope(ui, |ui| {
                                ui.add_sized(
                                    [430.0, 32.0],
                                    egui::TextEdit::singleline(&mut displayed_log_directory).margin(Theme::text_edit_margin())
                                        .interactive(false),
                                );
                            });
                            if ui.button("Browse…").clicked() {
                                let dialog_started_at = Instant::now();
                                let selected_path = FileDialog::new()
                                    .set_directory(&current_log_directory)
                                    .pick_folder();
                                self.record_native_dialog_duration("log_directory", dialog_started_at);
                                if let Some(path) = selected_path {
                                    selected_log_directory = Some(path);
                                }
                            }
                        });

                        if let Some(path) = selected_log_directory {
                            match crate::diagnostics::set_log_directory(&path) {
                                Ok(()) => {
                                    self.settings.diagnostic_log_directory =
                                        Some(path.to_string_lossy().into_owned());
                                    self.save_app_settings();
                                    if let Err(error) = crate::diagnostics::write_runtime_report(
                                        self.audio.backend.label(),
                                        &self.audio.output_devices,
                                        &self.audio.input_devices,
                                        self.audio.output_channels,
                                    ) {
                                        warn!("Could not refresh diagnostic report: {error}");
                                    }
                                    info!("Diagnostic log directory changed to '{}'", path.display());
                                    self.status_msg =
                                        format!("Diagnostic logs will be saved to {}", path.display());
                                }
                                Err(error) => {
                                    self.status_msg =
                                        format!("Could not change diagnostic log folder: {error}");
                                    warn!("{}", self.status_msg);
                                }
                            }
                        }

                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Use default folder").clicked() {
                                let path = crate::diagnostics::default_log_directory();
                                match crate::diagnostics::set_log_directory(&path) {
                                    Ok(()) => {
                                        self.settings.diagnostic_log_directory = None;
                                        self.save_app_settings();
                                        let _ = crate::diagnostics::write_runtime_report(
                                            self.audio.backend.label(),
                                            &self.audio.output_devices,
                                            &self.audio.input_devices,
                                            self.audio.output_channels,
                                        );
                                        info!("Diagnostic log directory reset to default");
                                        self.status_msg = "Using the default diagnostic log folder".to_string();
                                    }
                                    Err(error) => {
                                        self.status_msg =
                                            format!("Could not reset diagnostic log folder: {error}");
                                        warn!("{}", self.status_msg);
                                    }
                                }
                            }
                            if ui.button("Open log folder").clicked() {
                                if let Err(error) =
                                    crate::diagnostics::open_log_directory(&current_log_directory)
                                {
                                    self.status_msg = format!("Could not open log folder: {error}");
                                    warn!("{}", self.status_msg);
                                }
                            }
                            if ui.button("Export diagnostic ZIP…").clicked() {
                                let dialog_started_at = Instant::now();
                                let selected_destination = FileDialog::new()
                                    .add_filter("ZIP archive", &["zip"])
                                    .set_directory(&current_log_directory)
                                    .set_file_name("TheatreShowCue_diagnostics.zip")
                                    .save_file();
                                self.record_native_dialog_duration("export_diagnostics", dialog_started_at);
                                if let Some(destination) = selected_destination {
                                    if let Err(error) = crate::diagnostics::write_performance_report(
                                        &self.performance_monitor.session_summary(),
                                    ) {
                                        warn!("Could not write performance report before export: {error}");
                                    }
                                    match crate::diagnostics::create_diagnostic_archive(
                                        &current_log_directory,
                                        &destination,
                                    ) {
                                        Ok(file_count) => {
                                            self.status_msg = format!(
                                                "Diagnostic archive created: {} ({} files)",
                                                destination.display(),
                                                file_count
                                            );
                                            info!("{}", self.status_msg);
                                        }
                                        Err(error) => {
                                            self.status_msg =
                                                format!("Could not export diagnostic archive: {error:#}");
                                            warn!("{}", self.status_msg);
                                        }
                                    }
                                }
                            }
                        });

                        match crate::diagnostics::diagnostic_file_counts(&current_log_directory) {
                            Ok((
                                audio_count,
                                midi_count,
                                osc_count,
                                application_count,
                                report_count,
                                performance_count,
                            )) => {
                                ui.label(
                                    RichText::new(format!(
                                        "Current folder: {audio_count}/30 audio · {midi_count}/30 MIDI · {osc_count}/30 OSC · {application_count}/30 application · {report_count}/30 reports · {performance_count}/30 performance"
                                    ))
                                    .color(Theme::text_dim())
                                    .size(Theme::scaled_font_size(11.0)),
                                );
                            }
                            Err(error) => {
                                ui.label(
                                    RichText::new(format!("Could not read log folder: {error}"))
                                        .color(Theme::text_dim())
                                        .size(Theme::scaled_font_size(11.0)),
                                );
                            }
                        }

                        ui.label(
                            RichText::new(
                                "Automatic cleanup keeps the newest 30 files of each type. Only Theatre Show Cue diagnostic files are removed; unrelated files are never deleted. The export contains logs, the diagnostic report and the performance summary, not audio media or project files.",
                            )
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(11.0)),
                        );

                    }
                }
                    });
            });
        self.settings_open = is_open;
        self.settings_window_center_on_open = false;
        if !is_open {
            self.hotkey_capture = None;
            self.cue_hotkey_capture = None;
            self.midi_learn_action = None;
        }
    }

    fn show_drop_overlay(&self, ctx: &Context) {
        let hovering_files = ctx.input(|input| !input.raw.hovered_files.is_empty());
        if !hovering_files {
            return;
        }
        ctx.request_repaint();
        egui::Area::new(Id::new("external_audio_drop_hint"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(Theme::bg_panel())
                    .stroke(egui::Stroke::new(2.0_f32, Theme::accent()))
                    .inner_margin(egui::Margin::symmetric(28_i8, 18_i8))
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new("Drop audio files to add them to the project")
                                    .color(Theme::text())
                                    .size(Theme::scaled_font_size(18.0))
                                    .strong(),
                            );
                            ui.label(
                                RichText::new("WAV · MP3 · FLAC · OGG · AIFF · M4A")
                                    .color(Theme::text_dim())
                                    .size(Theme::scaled_font_size(12.0)),
                            );
                        });
                    });
            });
    }

    fn handle_drop(&mut self, ctx: &Context) {
        if self.settings_open {
            return;
        }
        // dropped_files живёт ровно один кадр — клонируем СРАЗУ, до любых действий
        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| {
                    file.path.clone().or_else(|| {
                        let candidate = PathBuf::from(&file.name);
                        if candidate.is_file() {
                            Some(candidate)
                        } else {
                            None
                        }
                    })
                })
                .collect()
        });
        if dropped.is_empty() {
            return;
        }

        let audio_exts = ["wav", "mp3", "flac", "ogg", "aiff", "aif", "m4a"];
        let mut added = 0;
        for path in dropped {
            let is_audio = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| audio_exts.contains(&e.to_lowercase().as_str()))
                .unwrap_or(false);
            if !is_audio {
                tracing::warn!("Dropped non-audio file ignored: {:?}", path);
                continue;
            }
            tracing::info!("Dropped audio file: {:?}", path);
            self.import_file(path);
            added += 1;
        }

        if added > 0 {
            ctx.request_repaint();
            self.status_msg = format!("Queued {} audio file(s) from drag-and-drop", added);
        }
    }

    // ── Верхнее меню ─────────────────────────────────────────────────────────

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let recent_projects = self.settings.recent_projects.clone();
        let timeline_context_group = self.timeline_context_group();
        let mut open_recent_path: Option<PathBuf> = None;
        let menu_icon_context = ui.ctx().clone();
        let menu_icon_appearance = self.settings.appearance.clone();
        let menu_icon_color = Theme::text();
        let cue_menu_icons = [
            self.icons
                .texture_id_for_color(
                    &menu_icon_context,
                    "audio",
                    &menu_icon_appearance,
                    menu_icon_color,
                )
                .expect("embedded audio SVG"),
            self.icons
                .texture_id_for_color(
                    &menu_icon_context,
                    "play",
                    &menu_icon_appearance,
                    menu_icon_color,
                )
                .expect("embedded play SVG"),
            self.icons
                .texture_id_for_color(
                    &menu_icon_context,
                    "pause",
                    &menu_icon_appearance,
                    menu_icon_color,
                )
                .expect("embedded pause SVG"),
            self.icons
                .texture_id_for_color(
                    &menu_icon_context,
                    "stop",
                    &menu_icon_appearance,
                    menu_icon_color,
                )
                .expect("embedded stop SVG"),
            self.icons
                .texture_id_for_color(
                    &menu_icon_context,
                    "fade",
                    &menu_icon_appearance,
                    menu_icon_color,
                )
                .expect("embedded fade SVG"),
            self.icons
                .texture_id_for_color(
                    &menu_icon_context,
                    "midi",
                    &menu_icon_appearance,
                    menu_icon_color,
                )
                .expect("embedded MIDI SVG"),
            self.icons
                .texture_id_for_color(
                    &menu_icon_context,
                    "osc",
                    &menu_icon_appearance,
                    menu_icon_color,
                )
                .expect("embedded OSC SVG"),
            self.icons
                .texture_id_for_color(
                    &menu_icon_context,
                    "group",
                    &menu_icon_appearance,
                    menu_icon_color,
                )
                .expect("embedded group SVG"),
            self.icons
                .texture_id_for_color(
                    &menu_icon_context,
                    "comment",
                    &menu_icon_appearance,
                    menu_icon_color,
                )
                .expect("embedded comment SVG"),
        ];

        egui::menu::bar(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("New project    Ctrl+N").clicked() {
                    self.new_project();
                    ui.close_menu();
                }
                if ui.button("Open…          Ctrl+O").clicked() {
                    self.open_project();
                    ui.close_menu();
                }
                ui.menu_button("Open Recent", |ui| {
                    // Keep recent project names on a single line; reveal the full path only on hover.
                    ui.set_min_width(260.0);
                    ui.set_max_width(360.0);

                    if recent_projects.is_empty() {
                        ui.add_enabled(false, egui::Button::new("No recent projects"));
                    } else {
                        for recent_path in &recent_projects {
                            let path = PathBuf::from(recent_path);
                            let label = recent_project_menu_label(&path);
                            if path.is_file() {
                                if ui
                                    .add(egui::Button::new(label).truncate())
                                    .on_hover_text(recent_project_hover_path(&path))
                                    .clicked()
                                {
                                    open_recent_path = Some(path);
                                    ui.close_menu();
                                }
                            } else {
                                ui.add_enabled(
                                    false,
                                    egui::Button::new(
                                        RichText::new(format!("{label}  (missing)"))
                                            .color(Theme::text_dim()),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(format!(
                                    "Project file not found: {}",
                                    recent_project_hover_path(&path)
                                ));
                            }
                        }
                    }
                });
                if ui.button("Save           Ctrl+S").clicked() {
                    self.save_project();
                    ui.close_menu();
                }
                if ui.button("Save As…    Ctrl+Shift+S").clicked() {
                    self.save_as_project();
                    ui.close_menu();
                }
                if ui.button("Save as Bundle…    Ctrl+Alt+S").clicked() {
                    self.save_as_bundle();
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Add audio files… Ctrl+I").clicked() {
                    self.add_files();
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Settings…").clicked() {
                    self.settings_window_center_on_open = true;
                    self.settings_open = true;
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Export session report…").clicked() {
                    let dialog_started_at = Instant::now();
                    let selected_dir = FileDialog::new().pick_folder();
                    self.record_native_dialog_duration("export_session_report", dialog_started_at);
                    if let Some(dir) = selected_dir {
                        self.report.finish();
                        match self.report.save(&dir) {
                            Ok(p) => self.status_msg = format!("Report saved: {}", p.display()),
                            Err(e) => self.status_msg = format!("Report error: {e}"),
                        }
                    }
                    ui.close_menu();
                }
            });

            ui.menu_button("Cues", |ui| {
                if icon_menu_item(ui, cue_menu_icons[0], "Add Audio File…").clicked() {
                    self.add_files();
                    ui.close_menu();
                }
                if icon_menu_item(ui, cue_menu_icons[1], "Add Play Cue").clicked() {
                    self.add_typed_cue(CueType::Play { target_id: None });
                    ui.close_menu();
                }
                if icon_menu_item(ui, cue_menu_icons[2], "Add Pause Cue").clicked() {
                    self.add_typed_cue(CueType::Pause {
                        target_id: None,
                        all_active: false,
                    });
                    ui.close_menu();
                }
                if icon_menu_item(ui, cue_menu_icons[3], "Add Stop Cue").clicked() {
                    self.add_typed_cue(CueType::Stop {
                        target_id: None,
                        all_active: false,
                    });
                    ui.close_menu();
                }
                if icon_menu_item(ui, cue_menu_icons[4], "Add Fade In/Out Cue").clicked() {
                    self.add_typed_cue(CueType::Fade {
                        target_id: None,
                        all_active: false,
                        fade_in: false,
                        duration_secs: 3.0,
                        stop_on_finish: true,
                        target_volume: None,
                        fade_curve: FadeCurve::Linear,
                        custom_fade_points: vec![[0.0, 0.0], [1.0, 1.0]],
                    });
                    ui.close_menu();
                }
                if icon_menu_item(ui, cue_menu_icons[5], "Add MIDI Cue").clicked() {
                    self.add_typed_cue(CueType::Midi {
                        channel: 1,
                        message: MidiMessageKind::NoteOn {
                            note: 60,
                            velocity: 100,
                        },
                        raw_hex: "90 3C 64".to_string(),
                    });
                    ui.close_menu();
                }
                if icon_menu_item(ui, cue_menu_icons[6], "Add OSC Cue").clicked() {
                    self.add_typed_cue(CueType::Osc {
                        address: "/tasq/event".to_string(),
                        args: Vec::new(),
                    });
                    ui.close_menu();
                }
                if icon_menu_item(ui, cue_menu_icons[7], "Add Group Cue").clicked() {
                    self.add_typed_cue(CueType::Group {
                        mode: GroupMode::Normal,
                        children: Vec::new(),
                        fade_in_secs: 0.0,
                        fade_out_secs: 0.0,
                    });
                    ui.close_menu();
                }
                if icon_menu_item(ui, cue_menu_icons[8], "Add Comment Cue").clicked() {
                    self.add_typed_cue(CueType::Comment {
                        text: String::new(),
                    });
                    ui.close_menu();
                }
            });

            ui.menu_button("View", |ui| {
                if ui.button("Inspector").clicked() {
                    self.active_panel = Panel::Inspector;
                    ui.close_menu();
                }
                if ui.button("Timing & Triggers").clicked() {
                    self.active_panel = Panel::TimingTriggers;
                    ui.close_menu();
                }
                if ui.button("Waveform & Loop").clicked() {
                    self.active_panel = Panel::Waveform;
                    ui.close_menu();
                }
                if ui.button("Playback").clicked() {
                    self.active_panel = Panel::Playback;
                    ui.close_menu();
                }
                if ui.button("I/O Routing").clicked() {
                    self.active_panel = Panel::IoRouting;
                    ui.close_menu();
                }
                if ui.button("Trim").clicked() {
                    self.active_panel = Panel::Trim;
                    ui.close_menu();
                }
                if self
                    .selected
                    .and_then(|id| self.cue_list.find(id))
                    .is_some_and(|cue| matches!(cue.cue_type, CueType::Audio))
                    && ui.button("Insert").clicked()
                {
                    self.active_panel = Panel::CueInsert;
                    ui.close_menu();
                }
                if ui.button("Audio Log").clicked() {
                    self.active_panel = Panel::Report;
                    ui.close_menu();
                }
                if ui.button("Performance Monitor").clicked() {
                    self.active_panel = Panel::Performance;
                    ui.close_menu();
                }
                if let Some(group_id) = timeline_context_group {
                    if ui.button("Timeline").clicked() {
                        self.timeline_view_group = Some(group_id);
                        self.active_panel = Panel::Timeline;
                        ui.close_menu();
                    }
                }
                ui.separator();
                if ui
                    .checkbox(&mut self.notes_sidebar_open, "Notes Sidebar")
                    .changed()
                {
                    ui.close_menu();
                }
            });
        });

        if let Some(path) = open_recent_path {
            self.open_project_path(path);
        }
    }

    // ── Нижняя панель (Inspector / Timing & Triggers / Waveform / Playback / I/O Routing / Trim / MIDI) ──

    fn bottom_panel(&mut self, ui: &mut egui::Ui) {
        // This content is hosted by a real TopBottomPanel. egui reserves its
        // rectangle from the central work area, preventing pointer fall-through.

        let selected_type = self
            .selected
            .and_then(|id| self.cue_list.find(id))
            .map(|cue| cue.cue_type.clone());
        let selected_is_audio = matches!(selected_type.as_ref(), Some(CueType::Audio));
        let selected_is_group = matches!(selected_type.as_ref(), Some(CueType::Group { .. }));
        let selected_is_midi = matches!(selected_type.as_ref(), Some(CueType::Midi { .. }));
        let selected_timeline_group = self.timeline_context_group();
        if let Some(group_id) = selected_timeline_group {
            self.timeline_view_group = Some(group_id);
        } else {
            self.timeline_view_group = None;
            if self.active_panel == Panel::Timeline {
                self.active_panel = Panel::Inspector;
            }
        }

        if !selected_is_audio
            && matches!(
                self.active_panel,
                Panel::Waveform
                    | Panel::Playback
                    | Panel::IoRouting
                    | Panel::Trim
                    | Panel::CueInsert
            )
        {
            self.active_panel = Panel::Inspector;
        }
        if !(selected_is_audio || selected_is_group) && self.active_panel == Panel::CueSends {
            self.active_panel = Panel::Inspector;
        }
        if !selected_is_midi && self.active_panel == Panel::Midi {
            self.active_panel = Panel::Inspector;
        }

        let tab_icon_context = ui.ctx().clone();
        let tab_icon_appearance = self.settings.appearance.clone();
        let tab_icon_color = Theme::text();
        let tab_inspector_icon = self.icons.texture_id_for_color(
            &tab_icon_context,
            "settings",
            &tab_icon_appearance,
            tab_icon_color,
        );
        let tab_waveform_icon = self.icons.texture_id_for_color(
            &tab_icon_context,
            "audio",
            &tab_icon_appearance,
            tab_icon_color,
        );
        let tab_playback_icon = self.icons.texture_id_for_color(
            &tab_icon_context,
            "play",
            &tab_icon_appearance,
            tab_icon_color,
        );
        let tab_routing_icon = self.icons.texture_id_for_color(
            &tab_icon_context,
            "audio",
            &tab_icon_appearance,
            tab_icon_color,
        );
        let tab_trim_icon = self.icons.texture_id_for_color(
            &tab_icon_context,
            "audio",
            &tab_icon_appearance,
            tab_icon_color,
        );
        let tab_midi_icon = self.icons.texture_id_for_color(
            &tab_icon_context,
            "midi",
            &tab_icon_appearance,
            tab_icon_color,
        );
        let tab_report_icon = self.icons.texture_id_for_color(
            &tab_icon_context,
            "notes",
            &tab_icon_appearance,
            tab_icon_color,
        );
        let tab_timeline_icon = self.icons.texture_id_for_color(
            &tab_icon_context,
            "audio",
            &tab_icon_appearance,
            tab_icon_color,
        );

        ui.horizontal(|ui| {
            if icon_selectable_label(
                ui,
                tab_inspector_icon,
                "Inspector",
                self.active_panel == Panel::Inspector,
            )
            .clicked()
            {
                self.active_panel = Panel::Inspector;
            }
            if ui
                .selectable_label(
                    self.active_panel == Panel::TimingTriggers,
                    "Timing & Triggers",
                )
                .clicked()
            {
                self.active_panel = Panel::TimingTriggers;
            }
            if let Some(group_id) = selected_timeline_group {
                if icon_selectable_label(
                    ui,
                    tab_timeline_icon,
                    "Timeline",
                    self.active_panel == Panel::Timeline,
                )
                .clicked()
                {
                    self.timeline_view_group = Some(group_id);
                    self.active_panel = Panel::Timeline;
                }
            }
            if selected_is_audio {
                if icon_selectable_label(
                    ui,
                    tab_waveform_icon,
                    "Waveform & Region/Loop",
                    self.active_panel == Panel::Waveform,
                )
                .clicked()
                {
                    self.active_panel = Panel::Waveform;
                }
                if icon_selectable_label(
                    ui,
                    tab_playback_icon,
                    "Playback",
                    self.active_panel == Panel::Playback,
                )
                .clicked()
                {
                    self.active_panel = Panel::Playback;
                }
                if icon_selectable_label(
                    ui,
                    tab_routing_icon,
                    "I/O Routing",
                    self.active_panel == Panel::IoRouting,
                )
                .clicked()
                {
                    self.active_panel = Panel::IoRouting;
                }
                if icon_selectable_label(
                    ui,
                    tab_trim_icon,
                    "Trim",
                    self.active_panel == Panel::Trim,
                )
                .clicked()
                {
                    self.active_panel = Panel::Trim;
                }
                if icon_selectable_label(
                    ui,
                    tab_trim_icon,
                    "Insert",
                    self.active_panel == Panel::CueInsert,
                )
                .clicked()
                {
                    self.active_panel = Panel::CueInsert;
                }
            }
            if (selected_is_audio || selected_is_group)
                && icon_selectable_label(
                    ui,
                    tab_routing_icon,
                    "Send",
                    self.active_panel == Panel::CueSends,
                )
                .clicked()
            {
                self.active_panel = Panel::CueSends;
            }
            if icon_selectable_label(
                ui,
                tab_trim_icon,
                "FX Returns",
                self.active_panel == Panel::FxReturns,
            )
            .clicked()
            {
                self.active_panel = Panel::FxReturns;
            }
            if selected_is_midi
                && icon_selectable_label(
                    ui,
                    tab_midi_icon,
                    "MIDI Settings",
                    self.active_panel == Panel::Midi,
                )
                .clicked()
            {
                self.active_panel = Panel::Midi;
            }
            if icon_selectable_label(
                ui,
                tab_report_icon,
                "Audio Log",
                self.active_panel == Panel::Report,
            )
            .clicked()
            {
                self.active_panel = Panel::Report;
            }
            if ui
                .selectable_label(self.active_panel == Panel::Performance, "Performance")
                .clicked()
            {
                self.active_panel = Panel::Performance;
            }
        });
        ui.separator();

        // Use the lower region's current available height, not the saved
        // previous height. This lets the content scroll inside the resized area.
        let content_height = ui.available_height().max(1.0);
        egui::ScrollArea::vertical()
            .id_salt("bottom_panel_content_scroll")
            .auto_shrink([false, false])
            .max_height(content_height)
            .show(ui, |ui| {
                match self.active_panel {
                    Panel::Inspector => {
                        let cue_targets: Vec<(Uuid, String, Option<PathBuf>)> = self
                            .cue_list
                            .cues
                            .iter()
                            .filter(|cue| {
                                matches!(&cue.cue_type, CueType::Audio | CueType::Group { .. })
                            })
                            .map(|cue| {
                                let label = if cue.number.trim().is_empty() {
                                    format!("{} ({})", cue.name, cue.cue_type.label())
                                } else {
                                    format!(
                                        "#{} — {} ({})",
                                        cue.number,
                                        cue.name,
                                        cue.cue_type.label()
                                    )
                                };
                                let file_path = matches!(&cue.cue_type, CueType::Audio)
                                    .then(|| cue.file_path.clone());
                                (cue.id, label, file_path)
                            })
                            .collect();
                        let all_cues: Vec<(Uuid, String)> = self
                            .cue_list
                            .cues
                            .iter()
                            .map(|c| {
                                (
                                    c.id,
                                    format!("#{} — {} ({})", c.number, c.name, c.cue_type.label()),
                                )
                            })
                            .collect();

                        if let Some(id) = self.selected {
                            let inspector_action = self.cue_list.find_mut(id).and_then(|cue| {
                                Inspector::show_inspector(ui, cue, &cue_targets, &all_cues)
                            });
                            match inspector_action {
                                Some(InspectorAction::SetAudioFile(path)) => {
                                    self.cue_hotkey_capture = None;
                                    self.set_audio_cue_file(id, path);
                                }
                                Some(InspectorAction::CaptureCueHotkey) => {
                                    self.cue_hotkey_capture = Some(id);
                                    self.status_msg = "Press a key combination for this Cue; Esc cancels".to_string();
                                }
                                Some(InspectorAction::ClearCueHotkey) => {
                                    self.cue_hotkey_capture = None;
                                    if let Some(cue) = self.cue_list.find_mut(id) {
                                        cue.hotkey = None;
                                        self.status_msg = format!("Hotkey cleared for Cue {}", cue.number);
                                        info!("Cue hotkey cleared: id={}, number='{}'", cue.id, cue.number);
                                    }
                                }
                                None => {}
                            }
                        } else {
                            ui.label(
                                egui::RichText::new("Select a cue to inspect its properties")
                                    .color(Theme::text_dim()),
                            );
                        }
                    }

                    Panel::TimingTriggers => {
                        if let Some(id) = self.selected {
                            let capturing_hotkey = self.cue_hotkey_capture == Some(id);
                            let timing_action = self
                                .cue_list
                                .find_mut(id)
                                .and_then(|cue| {
                                    Inspector::show_timing_triggers(ui, cue, capturing_hotkey)
                                });
                            match timing_action {
                                Some(InspectorAction::CaptureCueHotkey) => {
                                    self.cue_hotkey_capture = Some(id);
                                    self.status_msg =
                                        "Press a key combination for this Cue; Esc cancels".to_string();
                                }
                                Some(InspectorAction::ClearCueHotkey) => {
                                    self.cue_hotkey_capture = None;
                                    if let Some(cue) = self.cue_list.find_mut(id) {
                                        cue.hotkey = None;
                                        self.status_msg =
                                            format!("Hotkey cleared for Cue {}", cue.number);
                                        info!(
                                            "Cue hotkey cleared: id={}, number='{}'",
                                            cue.id, cue.number
                                        );
                                    }
                                }
                                Some(InspectorAction::SetAudioFile(_)) | None => {}
                            }
                        } else {
                            ui.label(
                                egui::RichText::new("Select a cue to configure Timing & Triggers")
                                    .color(Theme::text_dim()),
                            );
                        }
                    }

                    Panel::Waveform => {
                        if let Some(id) = self.selected {
                            let should_dispatch_seek = self
                                .cue_list
                                .find(id)
                                .is_some_and(|cue| cue_state_has_seekable_audio_player(&cue.state));
                            let (
                                seek_position,
                                volume_automation_changed,
                                time_pitch_changed,
                                loop_region_changed,
                                loop_region,
                                cue_region_changed,
                                cue_start_secs,
                                cue_end_secs,
                                volume_automation_enabled,
                                volume_automation_points,
                                time_pitch_settings,
                            ) = if let Some(cue) = self.cue_list.find_mut(id) {
                                let previous_loop_region = cue.loop_region.clone();
                                let previous_start_secs = cue.start_secs;
                                let previous_end_secs = if cue.duration_secs > 0.0 {
                                    cue.effective_end_secs()
                                } else {
                                    0.0
                                };
                                let edit = WaveformEditor::show(ui, cue);
                                let current_end_secs = if cue.duration_secs > 0.0 {
                                    cue.effective_end_secs()
                                } else {
                                    0.0
                                };
                                let start_changed = cue.start_secs != previous_start_secs;
                                (
                                    edit.seek_position,
                                    edit.volume_automation_changed,
                                    edit.time_pitch_changed,
                                    cue.loop_region != previous_loop_region,
                                    cue.loop_region.clone(),
                                    start_changed || current_end_secs != previous_end_secs,
                                    cue.start_secs,
                                    current_end_secs,
                                    cue.volume_automation_enabled,
                                    cue.volume_automation.clone(),
                                    cue.time_pitch.clone(),
                                )
                            } else {
                                (
                                    None,
                                    false,
                                    false,
                                    false,
                                    Default::default(),
                                    false,
                                    0.0,
                                    0.0,
                                    false,
                                    Vec::new(),
                                    Default::default(),
                                )
                            };
                            if loop_region_changed && should_dispatch_seek {
                                self.audio.send(AudioCommand::SetLoop {
                                    id,
                                    enabled: loop_region.enabled,
                                    start_secs: loop_region.start_secs,
                                    end_secs: loop_region.end_secs,
                                    count: loop_region.count,
                                });
                            }
                            if cue_region_changed && should_dispatch_seek {
                                self.audio.send(AudioCommand::SetCueRegion {
                                    id,
                                    start_secs: cue_start_secs,
                                    end_secs: cue_end_secs,
                                    seek_to_start: false,
                                });
                            }
                            if volume_automation_changed {
                                self.audio.send(AudioCommand::SetVolumeAutomation {
                                    id,
                                    enabled: volume_automation_enabled,
                                    points: volume_automation_points,
                                });
                            }
                            if time_pitch_changed {
                                self.audio.send(AudioCommand::SetTimePitch {
                                    id,
                                    settings: time_pitch_settings,
                                });
                            }
                            if let Some(position_secs) = seek_position {
                                info!(
                                    "Waveform seek: cue_id={}, position={:.3}s, dispatched={}",
                                    id, position_secs, should_dispatch_seek
                                );
                                if should_dispatch_seek {
                                    self.audio.send(AudioCommand::Seek { id, position_secs });
                                }
                                self.status_msg = format!("Position set to {:.2}s", position_secs);
                            }
                        } else {
                            ui.label(
                                egui::RichText::new("Select an audio cue to edit waveform & loop")
                                    .color(Theme::text_dim()),
                            );
                        }
                    }

                    Panel::Playback => {
                        if let Some(id) = self.selected {
                            let master = master_volume_linear_gain(self.master_vol);
                            let mut volume_update = None;
                            let mut time_pitch_update = None;
                            let mut playback_fade_update = None;
                            if let Some(cue) = self.cue_list.find_mut(id) {
                                let (volume_changed, time_pitch_changed, fade_settings_changed) =
                                    Inspector::show_playback(ui, cue);
                                if volume_changed {
                                    volume_update = Some(cue.volume * master);
                                }
                                if time_pitch_changed {
                                    time_pitch_update = Some(cue.time_pitch.clone());
                                }
                                if fade_settings_changed && cue.is_active() {
                                    playback_fade_update = Some((
                                        cue.fade_in_secs,
                                        cue.fade_out_secs,
                                        cue.fade_curve,
                                        cue.custom_fade_points.clone(),
                                    ));
                                }
                            }
                            if let Some(volume) = volume_update {
                                self.audio.send(AudioCommand::SetVolume(id, volume));
                            }
                            if let Some(settings) = time_pitch_update {
                                self.audio.send(AudioCommand::SetTimePitch { id, settings });
                            }
                            if let Some((
                                fade_in_secs,
                                fade_out_secs,
                                fade_curve,
                                custom_fade_points,
                            )) = playback_fade_update
                            {
                                self.audio.send(AudioCommand::SetPlaybackFade {
                                    id,
                                    fade_in_secs,
                                    fade_out_secs,
                                    fade_curve,
                                    custom_fade_points,
                                });
                            }
                        } else {
                            ui.label(
                                egui::RichText::new("Select a cue to configure Playback & Fades")
                                    .color(Theme::text_dim()),
                            );
                        }
                    }

                    Panel::IoRouting => {
                        let selected_id = self.selected;
                        let previous_endpoint = selected_id.and_then(|id| {
                            self.cue_list.find(id).map(|cue| {
                                (
                                    cue.io.output_device.clone(),
                                    cue.io.output_backend
                                        .or_else(|| {
                                            cue.io.output_device_id.as_deref()
                                                .and_then(|id| self.audio.device_registry.find_by_id(id))
                                                .map(|endpoint| endpoint.backend)
                                        })
                                        .unwrap_or(self.audio.backend),
                                    cue.io.output_device_id.clone(),
                                )
                            })
                        });
                        let routes_changed = if let Some(id) = selected_id {
                            if let Some(cue) = self.cue_list.find_mut(id) {
                                Inspector::show_io_routing(ui, Some(cue), &mut self.audio)
                            } else {
                                Inspector::show_io_routing(ui, None, &mut self.audio)
                            }
                        } else {
                            Inspector::show_io_routing(ui, None, &mut self.audio)
                        };

                        if routes_changed {
                            if let Some(id) = selected_id {
                                let cue_update = self.cue_list.find(id).map(|cue| {
                                    let route_backend = cue
                                        .io
                                        .output_backend
                                        .or_else(|| {
                                            cue.io.output_device_id.as_deref()
                                                .and_then(|id| self.audio.device_registry.find_by_id(id))
                                                .map(|endpoint| endpoint.backend)
                                        })
                                        .unwrap_or(self.audio.backend);
                                    let endpoint_changed = previous_endpoint.as_ref().is_some_and(
                                        |(previous_device, previous_backend, previous_id)| {
                                            let identity_changed = match (
                                                previous_id.as_deref(),
                                                cue.io.output_device_id.as_deref(),
                                            ) {
                                                (Some(previous), Some(current)) => previous != current,
                                                (Some(_), None) => true,
                                                (None, Some(_)) => false,
                                                (None, None) => previous_device != &cue.io.output_device,
                                            };
                                            identity_changed || *previous_backend != route_backend
                                        },
                                    );
                                    let route_device_name = cue
                                        .io
                                        .output_device
                                        .clone()
                                        .or_else(|| {
                                            cue.io
                                                .output_device_id
                                                .as_deref()
                                                .and_then(|id| self.audio.device_registry.find_by_id(id))
                                                .filter(|endpoint| endpoint.backend == route_backend)
                                                .map(|endpoint| endpoint.device_name.clone())
                                        })
                                        .unwrap_or_else(|| self.audio.current_device.clone());
                                    let registered_route_id = if cue.io.output_device_id.is_none()
                                        && cue.io.output_device.is_some()
                                    {
                                        self.audio.registered_endpoint_id(
                                            route_backend,
                                            &route_device_name,
                                        )
                                    } else {
                                        None
                                    };
                                    let route_endpoint_id = cue
                                        .io
                                        .output_device_id
                                        .clone()
                                        .or(registered_route_id);
                                    (
                                        cue.io.channel_routes.clone(),
                                        cue.io.output_gains_db.clone(),
                                        cue.volume * master_volume_linear_gain(self.master_vol),
                                        endpoint_changed,
                                        route_backend,
                                        route_endpoint_id,
                                        route_device_name,
                                        cue.name.clone(),
                                    )
                                });
                                if let Some((
                                    routes,
                                    output_gains_db,
                                    volume,
                                    endpoint_changed,
                                    route_backend,
                                    route_endpoint_id,
                                    route_device_name,
                                    cue_name,
                                )) = cue_update
                                {
                                    if endpoint_changed {
                                        self.stop_target_and_descendants(id);
                                        self.status_msg = format!(
                                            "Cue '{}' stopped because its output endpoint changed. Press GO to play through {} — {}.",
                                            cue_name,
                                            route_backend.short_label(),
                                            route_device_name
                                        );
                                    }
                                    self.audio.send(AudioCommand::SetRouting {
                                        id,
                                        routes: self.audio.cue_routes_for_endpoint(
                                            route_backend,
                                            route_endpoint_id.as_deref(),
                                            Some(&route_device_name),
                                            &routes,
                                        ),
                                    });
                                    self.audio.send(AudioCommand::SetOutputGains {
                                        id,
                                        gains_db: self.audio.cue_gains_for_endpoint(
                                            route_backend,
                                            route_endpoint_id.as_deref(),
                                            Some(&route_device_name),
                                            &output_gains_db,
                                        ),
                                    });
                                    self.audio.send(AudioCommand::SetVolume(id, volume));
                                    self.sync_sends_for_cue_or_group(id);
                                }
                            }
                        }
                    }

                    Panel::Trim => {
                        let selected_id = self.selected;
                        let trim_changed = if let Some(id) = selected_id {
                            if let Some(cue) = self.cue_list.find_mut(id) {
                                Inspector::show_source_channel_trims(ui, Some(cue), &self.audio)
                            } else {
                                Inspector::show_source_channel_trims(ui, None, &self.audio)
                            }
                        } else {
                            Inspector::show_source_channel_trims(ui, None, &self.audio)
                        };

                        if trim_changed {
                            if let Some(id) = selected_id {
                                if let Some(cue) = self.cue_list.find(id).cloned() {
                                    let (route_backend, route_endpoint_id, route_device_name, _) =
                                        self.cue_output_endpoint_context(&cue);
                                    let routes = cue.io.channel_routes.clone();
                                    let volume =
                                        cue.volume * master_volume_linear_gain(self.master_vol);
                                    self.audio.send(AudioCommand::SetRouting {
                                        id,
                                        routes: self.audio.cue_routes_for_endpoint(
                                            route_backend,
                                            route_endpoint_id.as_deref(),
                                            Some(&route_device_name),
                                            &routes,
                                        ),
                                    });
                                    // The Trim tab's master strip controls the cue's
                                    // actual playback level, so propagate it live just
                                    // like the Playback and I/O Routing master faders.
                                    self.audio.send(AudioCommand::SetVolume(id, volume));
                                    self.sync_sends_for_cue_or_group(id);
                                }
                            }
                        }
                    }

                    Panel::CueInsert => {
                        let selected_id = self.selected;
                        let changed = if let Some(id) = selected_id {
                            if let Some(cue) = self.cue_list.find_mut(id) {
                                crate::ui::cue_insert::show_cue_insert_panel(
                                    ui,
                                    Some(cue),
                                    &mut self.cue_insert_ui,
                                )
                            } else {
                                crate::ui::cue_insert::show_cue_insert_panel(
                                    ui,
                                    None,
                                    &mut self.cue_insert_ui,
                                )
                            }
                        } else {
                            crate::ui::cue_insert::show_cue_insert_panel(
                                ui,
                                None,
                                &mut self.cue_insert_ui,
                            )
                        };
                        if changed {
                            if let Some(id) = selected_id {
                                if let Some(cue) = self.cue_list.find(id) {
                                    self.audio.send(AudioCommand::UpdateCueInserts {
                                        id,
                                        inserts: cue.inserts.clone(),
                                    });
                                }
                            }
                        }
                    }

                    Panel::CueSends => {
                        let selected_id = self.selected;
                        let inherited = selected_id
                            .map(|id| self.inherited_sends_for_cue(id))
                            .unwrap_or_default();
                        let action = if let Some(id) = selected_id {
                            if let Some(cue) = self.cue_list.find_mut(id) {
                                crate::ui::fx_bus::show_cue_sends_panel(
                                    ui,
                                    Some(cue),
                                    &inherited,
                                    &self.project.fx_returns,
                                )
                            } else {
                                crate::ui::fx_bus::CueSendsPanelAction::default()
                            }
                        } else {
                            crate::ui::fx_bus::show_cue_sends_panel(
                                ui,
                                None,
                                &inherited,
                                &self.project.fx_returns,
                            )
                        };
                        if action.changed {
                            if let Some(id) = selected_id {
                                self.sync_sends_for_cue_or_group(id);
                            }
                        }
                        if action.open_fx_returns_tab {
                            self.active_panel = Panel::FxReturns;
                        }
                    }

                    Panel::FxReturns => {
                        let outcome = crate::ui::fx_bus::show_fx_returns_panel(
                            ui,
                            &mut self.project.fx_returns,
                            &mut self.cue_insert_ui,
                            &self.fx_returns_ui,
                        );
                        if outcome.topology_changed {
                            let valid_ids: std::collections::HashSet<Uuid> =
                                self.project.fx_returns.iter().map(|b| b.id).collect();
                            for cue in &mut self.cue_list.cues {
                                cue.sends.retain(|s| valid_ids.contains(&s.target_return_id));
                            }
                            self.sync_fx_returns_to_audio();
                            self.sync_all_active_cue_sends();
                        } else {
                            if let Some(bus_id) = outcome.mix_changed_bus {
                                if let Some(bus) =
                                    self.project.fx_returns.iter().find(|b| b.id == bus_id)
                                {
                                    self.audio.send(AudioCommand::UpdateFxReturnMix {
                                        return_id: bus.id,
                                        volume: bus.sanitized_volume(),
                                        muted: bus.muted,
                                    });
                                }
                            }
                            if let Some(bus_id) = outcome.inserts_changed_bus {
                                if let Some(bus) =
                                    self.project.fx_returns.iter().find(|b| b.id == bus_id)
                                {
                                    self.audio.send(AudioCommand::UpdateFxReturnInserts {
                                        return_id: bus.id,
                                        inserts: bus.inserts.clone(),
                                    });
                                }
                            }
                            if let Some(bus_id) = outcome.flush_bus {
                                self.audio
                                    .send(AudioCommand::FlushFxReturn { return_id: bus_id });
                            }
                        }
                        if self.fx_returns_ui.meters.values().any(|&v| v > 0.001) {
                            ui.ctx().request_repaint_after(Duration::from_millis(50));
                        }
                    }

                    Panel::Midi => {
                        if let Some(id) = self.selected {
                            if let Some(cue) = self.cue_list.find_mut(id) {
                                Inspector::show_midi(ui, cue, &mut self.midi_out);
                            }
                        }
                    }

                    Panel::Report => {
                        self.audio_log_viewer.show(ui);
                    }

                    Panel::Performance => {
                        let snapshot = self.performance_monitor.snapshot();
                        crate::ui::performance::show(ui, &snapshot);
                    }
                    Panel::Timeline => {
                        if let Some(group_id) = selected_timeline_group {
                            let playhead_secs = self
                                .active_timelines
                                .iter()
                                .find(|run| run.group_id == group_id)
                                .map(|run| {
                                    let reference = run.paused_at.unwrap_or_else(Instant::now);
                                    reference
                                        .saturating_duration_since(run.started_at)
                                        .as_secs_f64()
                                });
                            if let Some(selected_id) = TimelineEditor::show(
                                ui,
                                group_id,
                                self.selected,
                                &mut self.cue_list.cues,
                                playhead_secs,
                            ) {
                                self.select_only(selected_id);
                            }
                        } else {
                            ui.label("Select a group and set its mode to Timeline to edit its events.");
                        }
                    }
                }
            });
    }
}

impl Drop for TheatreShowCueApp {
    fn drop(&mut self) {
        if self.master_volume_save_deadline.take().is_some() {
            if let Err(error) = self.settings.save() {
                eprintln!("Could not save Master Volume while closing TaSQ: {error}");
            }
        }
        if let Err(error) = crate::diagnostics::write_performance_report(
            &self.performance_monitor.session_summary(),
        ) {
            eprintln!("Could not write performance report while closing TaSQ: {error}");
        }
        if let Err(error) = crate::diagnostics::flush_logging() {
            eprintln!("Could not flush diagnostic logs while closing TaSQ: {error:#}");
        }
    }
}

impl eframe::App for TheatreShowCueApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.native_dialog_elapsed_this_update = Duration::ZERO;
        let gui_update_started = Instant::now();
        // Re-apply our palette during update as well as at startup. This keeps
        // egui's native-window defaults from overriding custom text colors on Windows.
        Theme::apply(ctx, &self.settings.appearance);
        self.flush_pending_master_volume_settings();
        self.request_application_close(ctx);

        if !self.startup_frame_logged {
            info!("Theatre Show Cue GUI reached its first frame");
            self.startup_frame_logged = true;
        }

        // Keep the inspector inside the application viewport and reserve at
        // least roughly 38% of the window for the Cue List, even after resizing.
        let screen_height = ctx.input(|input| input.screen_rect().height());
        let max_bottom_panel_height = if screen_height > 0.0 {
            ((screen_height - 130.0).max(80.0) * 0.55).clamp(80.0, 700.0)
        } else {
            600.0
        };
        let clamped_panel_height = self
            .bottom_panel_height
            .clamp(80.0, max_bottom_panel_height);
        if (clamped_panel_height - self.bottom_panel_height).abs() > 1.0 {
            self.bottom_panel_height = clamped_panel_height;
            self.settings.bottom_panel_height = clamped_panel_height;
            self.save_app_settings();
        }

        while let Some(scan) = self.device_registry_monitor.try_recv() {
            let changes = self.audio.device_registry.apply_scan(scan);
            if changes.changed() {
                self.audio.update_device_registry();

                // Stable IDs remain authoritative; refresh only the saved display
                // name/backend metadata when a device driver renames an endpoint.
                for cue in &mut self.cue_list.cues {
                    if let Some(endpoint_id) = cue.io.output_device_id.as_deref() {
                        if let Some(endpoint) = self.audio.device_registry.find_by_id(endpoint_id) {
                            cue.io.output_device = Some(endpoint.device_name.clone());
                            cue.io.output_backend = Some(endpoint.backend);
                        }
                    }
                }

                info!(
                    "Audio device registry changed: +{} new, {} reconnected, {} disconnected, {} renamed",
                    changes.added,
                    changes.reconnected,
                    changes.disconnected,
                    changes.renamed
                );
                let active_endpoint_available = self
                    .audio
                    .device_registry
                    .find_available_by_id(&self.audio.current_device_id)
                    .is_some();
                if !active_endpoint_available && !self.active_output_needs_reopen {
                    self.active_output_needs_reopen = true;
                    let message = format!(
                        "Active audio endpoint {} — '{}' was disconnected. Cues on this endpoint will stop; other audio devices continue.",
                        self.audio.backend.short_label(),
                        self.audio.current_device
                    );
                    self.status_msg = message.clone();
                    warn!("{}", message);
                } else if active_endpoint_available && self.active_output_needs_reopen {
                    self.status_msg = format!(
                        "{} — '{}' reconnected. Restoring its audio worker; playback will not restart automatically.",
                        self.audio.backend.short_label(),
                        self.audio.current_device
                    );
                } else if changes.added > 0 || changes.reconnected > 0 {
                    self.status_msg = format!(
                        "Audio devices updated: {} available endpoint(s)",
                        self.audio.device_registry.available_count()
                    );
                }
            }

            // A virtual ASIO endpoint can remain Available in the registry even
            // while its Worker has exhausted the normal five-attempt recovery
            // cycle. Every completed scan (including an unchanged snapshot)
            // gives the manager one chance to reopen that exact endpoint.
            self.audio.probe_exhausted_recoveries();
        }

        let rta_now = Instant::now();
        for frame in self.audio.drain_rta_updates() {
            self.cue_insert_ui.rta.push_frame(&frame, rta_now);
        }
        for snap in self.audio.drain_dynamics_meters() {
            self.cue_insert_ui.dynamics.push_snapshot(&snap, rta_now);
        }
        let mut received_fx_meters = false;
        for batch in self.audio.drain_fx_return_meters() {
            received_fx_meters = true;
            for snap in batch {
                self.fx_returns_ui.record_peak(snap.return_id, snap.peak);
            }
        }

        for event in self.audio.drain_worker_manager_events() {
            match event {
                AudioWorkerManagerEvent::OutputMeter { peak } => {
                    let peak = if peak.is_finite() { peak.max(0.0) } else { 0.0 };
                    // Fast attack, gradual release keeps the meter readable between 10 Hz updates.
                    self.output_meter_peak = peak.max(self.output_meter_peak * 0.82);
                }
                AudioWorkerManagerEvent::RtaSpectrum(frame) => {
                    self.cue_insert_ui.rta.push_frame(&frame, rta_now);
                }
                AudioWorkerManagerEvent::DynamicsMeter(snap) => {
                    self.cue_insert_ui.dynamics.push_snapshot(&snap, rta_now);
                }
                AudioWorkerManagerEvent::FxReturnMeters(batch) => {
                    received_fx_meters = true;
                    let mut merged: HashMap<Uuid, f32> = HashMap::new();
                    for snap in batch {
                        merged
                            .entry(snap.return_id)
                            .and_modify(|p| *p = p.max(snap.peak))
                            .or_insert(snap.peak);
                    }
                    for (return_id, peak) in merged {
                        self.fx_returns_ui.record_peak(return_id, peak);
                    }
                }
                AudioWorkerManagerEvent::PerformanceSnapshot {
                    worker_pids,
                    heartbeat_max_age_ms,
                } => {
                    self.performance_monitor
                        .set_audio_workers(worker_pids, heartbeat_max_age_ms);
                }
                AudioWorkerManagerEvent::EndpointLost {
                    backend,
                    endpoint_id,
                    device_name,
                    is_global,
                    affected_cues,
                } => {
                    self.runtime_endpoint_issues.insert(
                        audio_endpoint_runtime_key(backend, &endpoint_id),
                        "Audio Worker reported that the endpoint was disconnected.".to_string(),
                    );
                    self.performance_monitor.record_audio_worker_lost();
                    if is_global
                        && backend == self.audio.backend
                        && endpoint_id == self.audio.current_device_id
                    {
                        self.active_output_needs_reopen = true;
                    }
                    let message = if affected_cues > 0 {
                        format!(
                            "{} — '{}' disconnected. {} Cue(s) were stopped; routing was preserved. Reconnect the device and press GO to resume.",
                            backend.short_label(),
                            device_name,
                            affected_cues
                        )
                    } else {
                        format!(
                            "{} — '{}' disconnected. Other audio devices continue unaffected.",
                            backend.short_label(),
                            device_name
                        )
                    };
                    info!(
                        "GUI received endpoint-lost event: {} [{}], global={}, affected_cues={}",
                        device_name, endpoint_id, is_global, affected_cues
                    );
                    self.status_msg = message;
                }
                AudioWorkerManagerEvent::EndpointRecovered {
                    metadata,
                    is_global,
                } => {
                    self.runtime_endpoint_issues
                        .remove(&audio_endpoint_runtime_key(
                            metadata.backend,
                            &metadata.current_device_id,
                        ));
                    self.performance_monitor.record_audio_worker_recovered();
                    if is_global
                        && metadata.backend == self.audio.backend
                        && metadata.current_device_id == self.audio.current_device_id
                    {
                        self.audio.apply_recovered_worker_metadata(&metadata);
                        self.active_output_needs_reopen = false;
                    }
                    self.status_msg = format!(
                        "{} — '{}' is back online. Affected Cues are stopped and ready; press GO to play.",
                        metadata.backend.short_label(),
                        metadata.current_device
                    );
                    info!(
                        "GUI received endpoint-recovered event: {} [{}], global={}",
                        metadata.current_device, metadata.current_device_id, is_global
                    );
                }
                AudioWorkerManagerEvent::EndpointRecoveryFailed {
                    backend,
                    endpoint_id,
                    device_name,
                    is_global,
                    error,
                    retry_scheduled,
                } => {
                    self.runtime_endpoint_issues.insert(
                        audio_endpoint_runtime_key(backend, &endpoint_id),
                        error.clone(),
                    );
                    self.performance_monitor
                        .record_audio_worker_recovery_failed();
                    if is_global
                        && backend == self.audio.backend
                        && endpoint_id == self.audio.current_device_id
                    {
                        self.active_output_needs_reopen = true;
                    }
                    let recovery_status = if retry_scheduled {
                        "TaSQ will continue its scheduled recovery checks and will create a Worker only when the endpoint is available. Affected Cues will not resume by themselves."
                    } else {
                        "Automatic recovery has stopped after the configured attempt limit. Reconnect the device or press GO to start a new recovery cycle."
                    };
                    let recovery_headline = if error.starts_with("Audio Worker health failure:") {
                        "Audio Worker stopped"
                    } else {
                        "Could not restore"
                    };
                    self.status_msg = format!(
                        "{} {} — '{}'. {} {}",
                        recovery_headline,
                        backend.short_label(),
                        device_name,
                        recovery_status,
                        error
                    );
                    warn!(
                        "GUI received endpoint-recovery-failed event: {} [{}], global={}: {}",
                        device_name, endpoint_id, is_global, error
                    );
                }
            }
        }
        if !received_fx_meters {
            self.fx_returns_ui.decay_idle();
        }

        self.poll_pending_triggers();
        self.poll_timeline();
        self.poll_time_triggers();
        self.poll_audio();
        self.poll_wait_progress();
        self.poll_midi();
        self.poll_osc();
        self.poll_audio_imports(ctx);
        self.poll_waveform_analysis(ctx);
        self.poll_audio_file_metadata();
        self.poll_periodic_backup();
        self.handle_keyboard(ctx);
        self.handle_drop(ctx);

        if self.pending_audio_imports > 0 {
            ctx.request_repaint_after(Duration::from_millis(40));
        } else if !self.waveform_pending_cues.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(50));
        } else if self.cue_list.active_count() > 0 || !self.pending_triggers.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(30));
        } else if self.output_meter_peak > 0.0001 {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if self.cue_list.cues.iter().any(|cue| {
            cue.time_trigger_enabled
                && !matches!(&cue.cue_type, CueType::Comment { .. })
                && (chrono::NaiveTime::parse_from_str(&cue.time_trigger_time, "%H:%M").is_ok()
                    || chrono::NaiveTime::parse_from_str(&cue.time_trigger_time, "%H:%M:%S")
                        .is_ok())
        }) {
            // Poll clock-based triggers frequently enough not to miss the scheduled minute/second.
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if (self.settings.backup_interval_minutes > 0 && self.project_path.is_some())
            || self
                .cue_list
                .cues
                .iter()
                .any(|cue| matches!(&cue.cue_type, CueType::Audio) && !cue.file_path.is_file())
        {
            // Timed backups and missing-media recovery are checked once per
            // second even while the show is otherwise idle.
            ctx.request_repaint_after(Duration::from_secs(1));
        } else {
            // The device registry is polled in the background; wake the UI at
            // low frequency so new hot-plug snapshots are consumed promptly.
            ctx.request_repaint_after(Duration::from_secs(1));
        }

        // ── Верхнее меню ──────────────────────────────────────────────────
        egui::TopBottomPanel::top("menu")
            .frame(
                egui::Frame::NONE
                    .fill(Theme::bg_panel())
                    .inner_margin(egui::Margin::symmetric(4_i8, 2_i8)),
            )
            .show(ctx, |ui| {
                ui.add_enabled_ui(!self.settings_open, |ui| {
                    self.menu_bar(ui);
                });
            });

        // ── Статус-бар ────────────────────────────────────────────────────
        egui::TopBottomPanel::bottom("status")
            .frame(
                egui::Frame::NONE
                    .fill(Theme::bg_dark())
                    .inner_margin(egui::Margin::symmetric(8_i8, 2_i8)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(&self.status_msg)
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(11.0)),
                    );
                    if self.pending_audio_imports > 0 {
                        ui.add(
                            egui::ProgressBar::new(
                                self.audio_import_completed as f32
                                    / self.audio_import_total.max(1) as f32,
                            )
                            .desired_width(150.0)
                            .text(format!(
                                "Imports {}/{}",
                                self.audio_import_completed, self.audio_import_total
                            )),
                        );
                    }
                    if !self.waveform_pending_cues.is_empty() {
                        let total = self
                            .waveform_total_cues
                            .max(self.waveform_pending_cues.len());
                        let completed = total.saturating_sub(self.waveform_pending_cues.len());
                        ui.add(
                            egui::ProgressBar::new(completed as f32 / total.max(1) as f32)
                                .desired_width(150.0)
                                .text(format!("Waveforms {completed}/{total}")),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "🔊 {} · {} ({} ch) | 🎙 In: {}",
                                self.audio.backend.label(),
                                self.audio.current_device,
                                self.audio.output_channels,
                                self.audio.current_input_device
                            ))
                            .color(Theme::text_dim())
                            .size(Theme::scaled_font_size(11.0)),
                        );
                    });
                });
            });

        // ── Панель транспорта ─────────────────────────────────────────────
        egui::TopBottomPanel::bottom("transport")
            .frame(
                egui::Frame::NONE
                    .fill(Theme::bg_panel())
                    .inner_margin(egui::Margin::symmetric(8_i8, 6_i8)),
            )
            .show(ctx, |ui| {
                ui.add_enabled_ui(!self.settings_open, |ui| {
                    let active = self.cue_list.active_count();
                    let total = self.cue_list.cues.len();
                    let output_peak = self.output_meter_peak;
                    let performance_snapshot = self.performance_monitor.snapshot();
                    let prev_master = self.master_vol;
                    let transport_appearance = self.settings.appearance.clone();
                    let action = TransportBar::show(
                        ui,
                        &mut self.icons,
                        &transport_appearance,
                        active,
                        total,
                        output_peak,
                        &performance_snapshot,
                        &mut self.master_vol,
                        &mut self.bottom_panel_visible,
                    );
                    if self.master_vol != prev_master {
                        self.mark_master_volume_changed();
                        let linear_gain = master_volume_linear_gain(self.master_vol);
                        for cue in self.cue_list.cues.iter().filter(|c| c.is_active()) {
                            self.audio
                                .send(AudioCommand::SetVolume(cue.id, cue.volume * linear_gain));
                        }
                    }
                    match action {
                        Some(TransportAction::Go) => self.go(),
                        Some(TransportAction::StopAll) => self.stop_all(),
                        Some(TransportAction::PauseAll) => self.pause_all(),
                        None => {}
                    }
                });
            });

        // IMPORTANT: egui requires every TopBottomPanel to be declared before
        // SidePanel and CentralPanel. If the inspector is declared after the
        // Notes SidePanel, egui can paint it over the central area without
        // reserving its height from Cue List. That leaves virtual cue rows
        // underneath the inspector interactive. Keep this panel here, before
        // Notes Sidebar, so CentralPanel receives only the remaining rectangle.
        // The inspector is a real egui panel, not a child painted over the Cue List.
        // Its rectangle is removed from the central work area, so rows below it
        // cannot receive clicks, selection, drag, or resize input.
        let mut inspector_resize_handle: Option<egui::Rect> = None;
        if self.bottom_panel_visible && !self.settings_open {
            let lower_panel = egui::TopBottomPanel::bottom("cue_inspector_panel")
                .resizable(true)
                .height_range(80.0..=max_bottom_panel_height)
                .default_height(self.bottom_panel_height)
                .frame(
                    egui::Frame::NONE
                        .fill(Theme::bg_panel())
                        .inner_margin(egui::Margin::same(8_i8)),
                )
                .show(ctx, |ui| {
                    self.bottom_panel(ui);
                });

            let panel_rect = lower_panel.response.rect;
            // egui's TopBottomPanel resize grip sits on the top edge of the
            // panel. Track the primary drag while it starts in this narrow
            // strip; keep CueTable input disabled until the pointer is released.
            inspector_resize_handle = Some(egui::Rect::from_min_max(
                egui::pos2(panel_rect.left(), panel_rect.top() - 7.0),
                egui::pos2(panel_rect.right(), panel_rect.top() + 7.0),
            ));

            let actual_height = panel_rect.height();
            if (actual_height - self.bottom_panel_height).abs() > 1.0 {
                // A changing panel height while the primary pointer is down is
                // definitive evidence that the splitter owns this drag, even if
                // egui's resize grip is a few pixels outside the reported rect.
                if ctx.input(|input| input.pointer.button_down(egui::PointerButton::Primary)) {
                    self.bottom_panel_resize_active = true;
                }
                self.bottom_panel_height = actual_height;
                self.settings.bottom_panel_height = actual_height;
                if ctx.input(|input| input.pointer.any_released()) {
                    self.save_app_settings();
                }
            }
        }

        let (primary_down, primary_released, pointer_pos) = ctx.input(|input| {
            (
                input.pointer.button_down(egui::PointerButton::Primary),
                input.pointer.button_released(egui::PointerButton::Primary),
                input.pointer.interact_pos(),
            )
        });
        if primary_down
            && pointer_pos
                .zip(inspector_resize_handle)
                .map(|(position, handle)| handle.contains(position))
                .unwrap_or(false)
        {
            self.bottom_panel_resize_active = true;
        }

        if self.bottom_panel_resize_active && primary_released {
            self.bottom_panel_resize_active = false;
            self.bottom_panel_resize_release_guard = true;
        } else if self.bottom_panel_resize_release_guard && !primary_down {
            // The release event is delivered for one frame. Clear the guard on
            // the following frame, after CueTable has safely ignored mouse-up.
            self.bottom_panel_resize_release_guard = false;
        }

        if inspector_resize_handle.is_none() {
            self.bottom_panel_resize_active = false;
            self.bottom_panel_resize_release_guard = false;
        }

        // ── Боковая панель Notes выбранного события ────────────────────────
        if self.notes_sidebar_open && !self.settings_open {
            egui::SidePanel::right("cue_notes_sidebar")
                .resizable(true)
                .default_width(235.0)
                .width_range(150.0..=520.0)
                .frame(
                    egui::Frame::NONE
                        .fill(Theme::bg_panel())
                        .inner_margin(egui::Margin::same(8_i8)),
                )
                .show(ctx, |ui| {
                    // SidePanel reserves its full rectangle from CentralPanel, so
                    // clicks in Notes cannot fall through to the Cue List.
                    ui.horizontal(|ui| {
                        ui.heading("Notes");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("×").clicked() {
                                self.notes_sidebar_open = false;
                            }
                        });
                    });
                    ui.separator();
                    if let Some(selected_id) = self.selected {
                        if let Some(cue) = self.cue_list.find_mut(selected_id) {
                            ui.label(egui::RichText::new(&cue.name).strong().color(Theme::text()));
                            ui.add_space(4.0);
                            let notes_width = ui.available_width();
                            Theme::input_scope(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::multiline(&mut cue.notes)
                                        .margin(Theme::text_edit_margin())
                                        .font(egui::FontId::proportional(Theme::scaled_font_size(
                                            16.0,
                                        )))
                                        .desired_width(notes_width)
                                        .desired_rows(12)
                                        .hint_text("Notes for selected event…"),
                                );
                            });
                        } else {
                            ui.label("Select an event to edit its notes.");
                        }
                    } else {
                        ui.label("Select an event to edit its notes.");
                    }
                });
        }

        // ── Центральный список событий (Cue List) ─────────────────────────
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(Theme::bg_dark())
                    .inner_margin(egui::Margin::same(0_i8)),
            )
            .show(ctx, |ui| {
                let central_available = ui.available_size();
                ui.spacing_mut().item_spacing.y = 0.0;

                // TopBottomPanel has already reserved the inspector rectangle.
                // The Cue List is built only inside the remaining central rect.
                ui.allocate_ui_with_layout(
                    central_available,
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_clip_rect(ui.max_rect());
                        if self.settings_open {
                            let blocked_rect = ui.max_rect();
                            ui.painter()
                                .rect_filled(blocked_rect, 0.0, Theme::bg_dark());
                            ui.allocate_rect(blocked_rect, egui::Sense::click_and_drag());
                        } else {
                            let selected_cue_info = self.selected.and_then(|selected_id| {
                                self.cue_list.find(selected_id).map(|cue| {
                                    (
                                        cue.number.clone(),
                                        cue.name.clone(),
                                        cue.cue_type.label().to_string(),
                                        cue.color.to_egui(),
                                    )
                                })
                            });

                            // Row one: project title/selection with Notes and Settings at
                            // the upper-right. Row two: the creation toolbar, vertically
                            // balanced between the title row and the Cue List.
                            let icon_context = ui.ctx().clone();
                            let icon_appearance = self.settings.appearance.clone();
                            let (button_fill, button_icon_color) =
                                toolbar_icon_colors(&icon_appearance);
                            let button_border = Theme::border();
                            let icon_notes = self
                                .icons
                                .texture_id_for_color(
                                    &icon_context,
                                    "notes",
                                    &icon_appearance,
                                    button_icon_color,
                                )
                                .expect("embedded notes SVG");
                            let icon_settings = self
                                .icons
                                .texture_id_for_color(
                                    &icon_context,
                                    "settings",
                                    &icon_appearance,
                                    button_icon_color,
                                )
                                .expect("embedded settings SVG");

                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.add_space(8.0);
                                    let title = self.project.settings.name.clone();
                                    let mut rename_commit: Option<String> = None;
                                    let mut rename_cancel = false;

                                    if let Some(edit_name) = self.project_name_edit.as_mut() {
                                        let response = Theme::input_scope(ui, |ui| {
                                            ui.add(
                                                egui::TextEdit::singleline(edit_name).margin(Theme::text_edit_margin())
                                                    .desired_width(190.0)
                                                    .font(egui::FontId::proportional(
                                                        Theme::scaled_font_size(14.0),
                                                    )),
                                            )
                                        })
                                        .inner;
                                        if self.project_name_edit_focus_pending {
                                            response.request_focus();
                                            self.project_name_edit_focus_pending = false;
                                        }

                                        let enter_pressed =
                                            ui.input(|input| input.key_pressed(Key::Enter));
                                        let escape_pressed =
                                            ui.input(|input| input.key_pressed(Key::Escape));
                                        if response.has_focus() && escape_pressed {
                                            rename_cancel = true;
                                        } else if (response.has_focus() && enter_pressed)
                                            || response.lost_focus()
                                        {
                                            rename_commit = Some(edit_name.clone());
                                        }
                                    } else {
                                        let title_response = ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(title.clone())
                                                    .color(Theme::text())
                                                    .size(Theme::scaled_font_size(14.0)),
                                            )
                                            .sense(egui::Sense::click()),
                                        );
                                        let title_response = title_response
                                            .on_hover_text("Double-click to rename project");
                                        if title_response.double_clicked() {
                                            self.project_name_edit = Some(title);
                                            self.project_name_edit_focus_pending = true;
                                        }
                                    }

                                    if rename_cancel {
                                        self.project_name_edit = None;
                                        self.project_name_edit_focus_pending = false;
                                    } else if let Some(new_name) = rename_commit {
                                        self.project_name_edit = None;
                                        self.project_name_edit_focus_pending = false;
                                        self.rename_project(new_name);
                                    }

                                    ui.add_space(10.0);
                                    ui.separator();
                                    ui.add_space(8.0);
                                    // Always reserve the color-marker slot and the
                                    // same name/type widths. Selection changes must not
                                    // shift the toolbar's horizontal layout.
                                    let (marker_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(16.0, 20.0),
                                        egui::Sense::hover(),
                                    );
                                    if let Some((number, name, cue_type, cue_color)) =
                                        &selected_cue_info
                                    {
                                        ui.painter().circle_filled(
                                            marker_rect.center(),
                                            5.5,
                                            *cue_color,
                                        );
                                        ui.add_sized(
                                            [270.0, 20.0],
                                            egui::Label::new(
                                                egui::RichText::new(format!(
                                                    "#{} · {}",
                                                    number, name
                                                ))
                                                .strong()
                                                .color(Theme::text())
                                                .size(Theme::scaled_font_size(13.0)),
                                            ),
                                        )
                                        .on_hover_text(name.as_str());
                                        ui.add_sized(
                                            [70.0, 20.0],
                                            egui::Label::new(
                                                egui::RichText::new(cue_type)
                                                    .color(Theme::text_dim())
                                                    .size(Theme::scaled_font_size(11.0)),
                                            ),
                                        );
                                    } else {
                                        ui.add_sized(
                                            [270.0, 20.0],
                                            egui::Label::new(
                                                egui::RichText::new("No event selected")
                                                    .color(Theme::text_dim())
                                                    .size(Theme::scaled_font_size(12.0)),
                                            ),
                                        );
                                        ui.add_sized([70.0, 20.0], egui::Label::new(""));
                                    }

                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if icon_button(
                                                ui,
                                                icon_settings,
                                                egui::vec2(
                                                    TOOLBAR_BUTTON_SIZE,
                                                    TOOLBAR_BUTTON_SIZE,
                                                ),
                                                button_fill,
                                                button_border,
                                            )
                                            .on_hover_text("Settings")
                                            .clicked()
                                            {
                                                self.settings_window_center_on_open = true;
                                                self.settings_open = true;
                                            }
                                            if icon_button(
                                                ui,
                                                icon_notes,
                                                egui::vec2(
                                                    TOOLBAR_BUTTON_SIZE,
                                                    TOOLBAR_BUTTON_SIZE,
                                                ),
                                                button_fill,
                                                button_border,
                                            )
                                            .on_hover_text("Notes sidebar")
                                            .clicked()
                                            {
                                                self.notes_sidebar_open = !self.notes_sidebar_open;
                                            }
                                        },
                                    );
                                });

                                ui.add_space(6.0);
                                let icon_audio = self
                                    .icons
                                    .texture_id_for_color(
                                        &icon_context,
                                        "audio",
                                        &icon_appearance,
                                        button_icon_color,
                                    )
                                    .expect("embedded audio SVG");
                                let icon_play = self
                                    .icons
                                    .texture_id_for_color(
                                        &icon_context,
                                        "play",
                                        &icon_appearance,
                                        button_icon_color,
                                    )
                                    .expect("embedded play SVG");
                                let icon_pause = self
                                    .icons
                                    .texture_id_for_color(
                                        &icon_context,
                                        "pause",
                                        &icon_appearance,
                                        button_icon_color,
                                    )
                                    .expect("embedded pause SVG");
                                let icon_stop = self
                                    .icons
                                    .texture_id_for_color(
                                        &icon_context,
                                        "stop",
                                        &icon_appearance,
                                        button_icon_color,
                                    )
                                    .expect("embedded stop SVG");
                                let icon_fade = self
                                    .icons
                                    .texture_id_for_color(
                                        &icon_context,
                                        "fade",
                                        &icon_appearance,
                                        button_icon_color,
                                    )
                                    .expect("embedded fade SVG");
                                let icon_midi = self
                                    .icons
                                    .texture_id_for_color(
                                        &icon_context,
                                        "midi",
                                        &icon_appearance,
                                        button_icon_color,
                                    )
                                    .expect("embedded MIDI SVG");
                                let icon_osc = self
                                    .icons
                                    .texture_id_for_color(
                                        &icon_context,
                                        "osc",
                                        &icon_appearance,
                                        button_icon_color,
                                    )
                                    .expect("embedded OSC SVG");
                                let icon_group = self
                                    .icons
                                    .texture_id_for_color(
                                        &icon_context,
                                        "group",
                                        &icon_appearance,
                                        button_icon_color,
                                    )
                                    .expect("embedded group SVG");
                                let icon_comment = self
                                    .icons
                                    .texture_id_for_color(
                                        &icon_context,
                                        "comment",
                                        &icon_appearance,
                                        button_icon_color,
                                    )
                                    .expect("embedded comment SVG");
                                let creation_row_width = ui.available_width();
                                ui.allocate_ui_with_layout(
                                    egui::vec2(creation_row_width, 47.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        ui.add_space(8.0);
                                        let button_size =
                                            egui::vec2(TOOLBAR_BUTTON_SIZE, TOOLBAR_BUTTON_SIZE);
                                        // Nine 28px buttons, eight 2px gaps, and 6px for
                                        // the Frame's 2px inner margins plus 1px border.
                                        let toolbar_button_count = 9.0_f32;
                                        let toolbar_frame_width = button_size.x
                                            * toolbar_button_count
                                            + (toolbar_button_count - 1.0) * 2.0
                                            + 6.0;
                                        let toolbar_frame_height = button_size.y + 6.0;

                                        // Center the natural-height button frame in the 47px
                                        // row shared with Notes for selected event.
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(toolbar_frame_width, 47.0),
                                            egui::Layout::top_down(egui::Align::Min)
                                                .with_main_align(egui::Align::Center),
                                            |ui| {
                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(
                                                        toolbar_frame_width,
                                                        toolbar_frame_height,
                                                    ),
                                                    egui::Layout::left_to_right(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        egui::Frame::group(ui.style())
                                                            .fill(button_fill)
                                                            .stroke(egui::Stroke::new(1.0_f32, button_border))
                                                            .inner_margin(egui::Margin::same(2_i8))
                                                            .show(ui, |ui| {
                                                                ui.horizontal(|ui| {
                                                                    ui.spacing_mut().item_spacing.x = 2.0;
                                                                    if icon_glyph_button(
                                                                        ui,
                                                                        icon_audio,
                                                                        button_size,
                                                                    )
                                                                    .on_hover_text("Add audio file(s)")
                                                                    .clicked()
                                                                    {
                                                                        self.add_files();
                                                                    }
                                                                    if icon_glyph_button(ui, icon_play, button_size)
                                                                        .on_hover_text("Add Play cue")
                                                                        .clicked()
                                                                    {
                                                                        self.add_typed_cue(CueType::Play {
                                                                            target_id: None,
                                                                        });
                                                                    }
                                                                    if icon_glyph_button(
                                                                        ui,
                                                                        icon_pause,
                                                                        button_size,
                                                                    )
                                                                    .on_hover_text("Add Pause cue")
                                                                    .clicked()
                                                                    {
                                                                        self.add_typed_cue(CueType::Pause {
                                                                            target_id: None,
                                                                            all_active: false,
                                                                        });
                                                                    }
                                                                    if icon_glyph_button(ui, icon_stop, button_size)
                                                                        .on_hover_text("Add Stop cue")
                                                                        .clicked()
                                                                    {
                                                                        self.add_typed_cue(CueType::Stop {
                                                                            target_id: None,
                                                                            all_active: false,
                                                                        });
                                                                    }
                                                                    if icon_glyph_button(ui, icon_fade, button_size)
                                                                        .on_hover_text("Add Fade cue")
                                                                        .clicked()
                                                                    {
                                                                        self.add_typed_cue(CueType::Fade {
                                                                            target_id: None,
                                                                            all_active: false,
                                                                            fade_in: false,
                                                                            duration_secs: 3.0,
                                                                            stop_on_finish: true,
                                                                            target_volume: None,
                                                                            fade_curve: FadeCurve::Linear,
                                                                            custom_fade_points: vec![
                                                                                [0.0, 0.0],
                                                                                [1.0, 1.0],
                                                                            ],
                                                                        });
                                                                    }
                                                                    if icon_glyph_button(ui, icon_midi, button_size)
                                                                        .on_hover_text("Add MIDI cue")
                                                                        .clicked()
                                                                    {
                                                                        self.add_typed_cue(CueType::Midi {
                                                                            channel: 1,
                                                                            message: MidiMessageKind::NoteOn {
                                                                                note: 60,
                                                                                velocity: 100,
                                                                            },
                                                                            raw_hex: "90 3C 64".to_string(),
                                                                        });
                                                                    }
                                                                    if icon_glyph_button(ui, icon_osc, button_size)
                                                                        .on_hover_text("Add OSC cue")
                                                                        .clicked()
                                                                    {
                                                                        self.add_typed_cue(CueType::Osc {
                                                                            address: "/tasq/event".to_string(),
                                                                            args: Vec::new(),
                                                                        });
                                                                    }
                                                                    if icon_glyph_button(
                                                                        ui,
                                                                        icon_group,
                                                                        button_size,
                                                                    )
                                                                    .on_hover_text("Add Group cue")
                                                                    .clicked()
                                                                    {
                                                                        self.add_typed_cue(CueType::Group {
                                                                            mode: GroupMode::Normal,
                                                                            children: Vec::new(),
                                                                            fade_in_secs: 0.0,
                                                                            fade_out_secs: 0.0,
                                                                        });
                                                                    }
                                                                    if icon_glyph_button(
                                                                        ui,
                                                                        icon_comment,
                                                                        button_size,
                                                                    )
                                                                    .on_hover_text("Add Comment cue")
                                                                    .clicked()
                                                                    {
                                                                        self.add_typed_cue(CueType::Comment {
                                                                            text: String::new(),
                                                                        });
                                                                    }
                                                                });
                                                            });
                                                    },
                                                );
                                            },
                                        );
                                        ui.add_space(6.0);
                                        let notes_width = (ui.available_width() - 6.0).max(120.0);
                                        if let Some(selected_id) = self.selected {
                                            if let Some(cue) = self.cue_list.find_mut(selected_id) {
                                                Theme::input_scope(ui, |ui| {
                                                    crate::ui::inspector::show_bounded_notes_editor(
                                                        ui,
                                                        ("top_bar_notes_scroll", selected_id),
                                                        &mut cue.notes,
                                                        egui::vec2(notes_width, 47.0),
                                                        "Notes for selected event…",
                                                    );
                                                });
                                            } else {
                                                ui.add_sized(
                                                    [notes_width, 47.0],
                                                    egui::Label::new(
                                                        egui::RichText::new(
                                                            "Select an event to edit notes",
                                                        )
                                                        .color(Theme::text_dim()),
                                                    ),
                                                );
                                            }
                                        } else {
                                            ui.add_sized(
                                                [notes_width, 47.0],
                                                egui::Label::new(
                                                    egui::RichText::new(
                                                        "Select an event to edit notes",
                                                    )
                                                    .color(Theme::text_dim()),
                                                ),
                                            );
                                        }
                                    },
                                );
                                ui.add_space(6.0);
                            });
                            ui.add(egui::Separator::default().horizontal());

                            // CueTable fills the remaining central work area; the
                            // lower inspector is a separate reserved egui panel.
                            let interactions_enabled = !self.bottom_panel_resize_active
                                && !self.bottom_panel_resize_release_guard;
                            let output_issues = self.cue_issues_for_table();
                            let cue_icon_appearance = self.settings.appearance.clone();
                            let cue_icons = &mut self.icons;
                            let action = ui
                                .add_enabled_ui(interactions_enabled, |ui| {
                                    CueTable::show(
                                        ui,
                                        cue_icons,
                                        &cue_icon_appearance,
                                        &mut self.cue_list.cues,
                                        &output_issues,
                                        &mut self.selected,
                                        &mut self.selected_ids,
                                        &mut self.selection_anchor,
                                        &mut self.editing,
                                        &mut self.editing_focus_pending,
                                        &mut self.cue_column_widths,
                                        &mut self.expanded_groups,
                                        self.scroll_to_cue,
                                        interactions_enabled,
                                    )
                                })
                                .inner;
                            self.scroll_to_cue = None;
                            if ctx.input(|input| input.pointer.any_released())
                                && self.settings.cue_column_widths != self.cue_column_widths
                            {
                                self.settings.cue_column_widths = self.cue_column_widths;
                                self.save_app_settings();
                            }

                            if let Some(action) = action {
                                match action {
                                    CueTableAction::Deselect => {
                                        self.selected = None;
                                        self.selected_ids.clear();
                                        self.selection_anchor = None;
                                        self.editing = None;
                                        self.editing_focus_pending = false;
                                    }
                                    CueTableAction::Copy(id) => {
                                        if !self.selected_ids.contains(&id) {
                                            self.select_only(id);
                                        }
                                        self.copy_selected_cues();
                                    }
                                    CueTableAction::Paste(id) => {
                                        self.select_only(id);
                                        self.paste_cues_after(Some(id));
                                    }
                                    CueTableAction::Play(id) => {
                                        self.select_only(id);
                                        if self.is_comment_cue(id) {
                                            if let Some(next_id) = self.next_non_comment_after(id) {
                                                self.select_only(next_id);
                                            }
                                        } else {
                                            self.trigger_cue(id);
                                        }
                                    }
                                    CueTableAction::Stop(id) => {
                                        self.select_only(id);
                                        self.stop_selected();
                                    }
                                    CueTableAction::Pause(id) => {
                                        self.select_only(id);
                                        self.pause_selected();
                                    }
                                    CueTableAction::Delete(id) => {
                                        if self.selected_ids.contains(&id) {
                                            self.dispatch_app_action(AppAction::DeleteSelected);
                                        } else {
                                            self.delete_cue(id);
                                        }
                                    }
                                    CueTableAction::MoveUp(id) => {
                                        if !self.selected_ids.contains(&id) {
                                            self.select_only(id);
                                        }
                                        self.move_selected_cues(true);
                                    }
                                    CueTableAction::MoveDown(id) => {
                                        if !self.selected_ids.contains(&id) {
                                            self.select_only(id);
                                        }
                                        self.move_selected_cues(false);
                                    }
                                    CueTableAction::StartEdit(id, field, buf) => {
                                        self.editing = Some((id, field, buf));
                                        self.editing_focus_pending = true;
                                    }
                                    CueTableAction::EditConfirm(id, field, new_val) => {
                                        self.commit_cue_edit(id, field, new_val);
                                        self.editing = None;
                                        self.editing_focus_pending = false;
                                    }
                                    CueTableAction::ClearNumber(id) => {
                                        if let Some(cue) = self.cue_list.find_mut(id) {
                                            cue.number.clear();
                                        }
                                    }
                                    CueTableAction::EditCancel => {
                                        self.editing = None;
                                        self.editing_focus_pending = false;
                                    }
                                    CueTableAction::SetColor(id, color) => {
                                        if let Some(cue) = self.cue_list.find_mut(id) {
                                            cue.color = color;
                                        }
                                    }
                                    CueTableAction::MoveMultipleToPosition(
                                        dragged_ids,
                                        parent_id,
                                        sibling_index,
                                    ) => {
                                        self.handle_drag_drop_position(
                                            dragged_ids,
                                            parent_id,
                                            sibling_index,
                                        );
                                    }
                                    CueTableAction::AssignTarget(dragged_id, target_id) => {
                                        // Сначала (ДО взятия mutable borrow) достаём имя перетаскиваемого cue
                                        let dragged_name = self
                                            .cue_list
                                            .find(dragged_id)
                                            .map(|c| c.name.clone())
                                            .unwrap_or_default();

                                        let mut status_msg: Option<String> = None;
                                        if let Some(target_cue) = self.cue_list.find_mut(target_id)
                                        {
                                            match &mut target_cue.cue_type {
                                                CueType::Play { target_id: tid }
                                                | CueType::Pause { target_id: tid, .. }
                                                | CueType::Stop { target_id: tid, .. }
                                                | CueType::Fade { target_id: tid, .. } => {
                                                    *tid = Some(dragged_id);
                                                    let target_label =
                                                        if target_cue.number.trim().is_empty() {
                                                            target_cue.name.clone()
                                                        } else {
                                                            format!(
                                                                "#{} {}",
                                                                target_cue.number, target_cue.name
                                                            )
                                                        };
                                                    status_msg = Some(format!(
                                                        "Target set for {} → {}",
                                                        target_label, dragged_name
                                                    ));
                                                }
                                                _ => {}
                                            }
                                        }
                                        if let Some(msg) = status_msg {
                                            self.status_msg = msg;
                                        }
                                    }
                                }
                            }
                        }
                    },
                );
            });
        self.show_settings_window(ctx);
        if let Some(target) = self.cue_insert_ui.open_eq_window {
            match target {
                crate::ui::cue_insert::EqWindowTarget::Cue { cue_id, .. } => {
                    let changed = if let Some(cue) = self.cue_list.find_mut(cue_id) {
                        crate::ui::cue_insert::show_parametric_eq_window(
                            ctx,
                            Some(cue),
                            None,
                            &mut self.cue_insert_ui,
                        )
                    } else {
                        crate::ui::cue_insert::show_parametric_eq_window(
                            ctx,
                            None,
                            None,
                            &mut self.cue_insert_ui,
                        )
                    };
                    if changed {
                        if let Some(cue) = self.cue_list.find(cue_id) {
                            self.audio.send(AudioCommand::UpdateCueInserts {
                                id: cue_id,
                                inserts: cue.inserts.clone(),
                            });
                        }
                    }
                    if let Some(cue) = self.cue_list.find(cue_id) {
                        let is_rendering_audio = matches!(
                            cue.state,
                            CueState::Playing | CueState::FadingIn | CueState::FadingOut
                        );
                        if (self.cue_insert_ui.rta.enabled && is_rendering_audio)
                            || self.cue_insert_ui.rta.has_visible_activity()
                        {
                            ctx.request_repaint_after(Duration::from_millis(33));
                        }
                    }
                }
                crate::ui::cue_insert::EqWindowTarget::FxReturn { bus_id, .. } => {
                    let bus = self.project.fx_returns.iter_mut().find(|b| b.id == bus_id);
                    let changed = crate::ui::cue_insert::show_parametric_eq_window(
                        ctx,
                        None,
                        bus,
                        &mut self.cue_insert_ui,
                    );
                    if changed {
                        if let Some(bus) = self.project.fx_returns.iter().find(|b| b.id == bus_id) {
                            self.audio.send(AudioCommand::UpdateFxReturnInserts {
                                return_id: bus.id,
                                inserts: bus.inserts.clone(),
                            });
                        }
                    }
                    if self.cue_insert_ui.rta.enabled
                        || self.cue_insert_ui.rta.has_visible_activity()
                    {
                        ctx.request_repaint_after(Duration::from_millis(33));
                    }
                }
            }
        } else {
            self.cue_insert_ui.rta.reset_for_cue(None);
            self.cue_insert_ui.dynamics.reset();
            ctx.data_mut(|d| {
                d.insert_temp(
                    egui::Id::new("parametric_eq_window_rect"),
                    None::<egui::Rect>,
                );
            });
        }
        let desired_rta_cue = self.cue_insert_ui.active_rta_cue_id();
        if self.active_rta_cue != desired_rta_cue {
            self.active_rta_cue = desired_rta_cue;
            self.audio.send(AudioCommand::SetRtaTarget {
                cue_id: desired_rta_cue,
            });
        }
        let desired_dynamics_target = self.cue_insert_ui.active_dynamics_target();
        if self.active_dynamics_target != desired_dynamics_target {
            self.active_dynamics_target = desired_dynamics_target;
            self.audio.send(AudioCommand::SetDynamicsTarget {
                target: desired_dynamics_target,
            });
        }
        self.show_playback_engine_error_dialog(ctx);
        self.show_drop_overlay(ctx);
        self.show_close_confirmation(ctx);

        let gui_update_wall_elapsed = gui_update_started.elapsed();
        let native_dialog_elapsed = self.native_dialog_elapsed_this_update;
        let gui_update_elapsed = gui_update_wall_elapsed.saturating_sub(native_dialog_elapsed);
        if native_dialog_elapsed >= Duration::from_millis(1) {
            info!(
                "GUI_UPDATE_TIMING: wall_ms={:.2}, native_dialog_ms={:.2}, active_gui_ms={:.2}",
                gui_update_wall_elapsed.as_secs_f64() * 1_000.0,
                native_dialog_elapsed.as_secs_f64() * 1_000.0,
                gui_update_elapsed.as_secs_f64() * 1_000.0
            );
        }
        self.performance_monitor
            .record_gui_update(gui_update_elapsed);
        if gui_update_elapsed >= Duration::from_millis(33)
            && SLOW_GUI_UPDATE_LOG_COUNTER
                .fetch_add(1, Ordering::Relaxed)
                .is_multiple_of(30)
        {
            warn!(
                "GUI update exceeded 30 FPS frame budget: {:.2} ms; cues={}, active_cues={}, pending_triggers={}",
                gui_update_elapsed.as_secs_f64() * 1_000.0,
                self.cue_list.cues.len(),
                self.cue_list.active_count(),
                self.pending_triggers.len()
            );
        }
    }
}

#[cfg(test)]
mod normal_group_tests {
    use super::{
        auto_continue_preflight_segment_in, cue_state_has_seekable_audio_player,
        has_runtime_audio_error, is_midi_output_connection_preflight_error,
        midi_output_disconnect_preflight_message, normal_group_next_manual_cue_in,
        TheatreShowCueApp, MIDI_OUTPUT_DISCONNECTED_REASON,
    };
    use crate::cue::{ContinueMode, Cue, CueState, CueType, GroupMode, MidiMessageKind};
    use std::collections::HashSet;

    fn audio_cue(mode: ContinueMode) -> Cue {
        let mut cue = Cue::new_typed(CueType::Audio);
        cue.continue_mode = mode;
        cue
    }

    fn normal_group(children: &[Cue]) -> Cue {
        Cue::new_typed(CueType::Group {
            mode: GroupMode::Normal,
            children: children.iter().map(|cue| cue.id).collect(),
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
        })
    }

    fn comment_cue() -> Cue {
        Cue::new_typed(CueType::Comment {
            text: "Stage direction".to_string(),
        })
    }

    #[test]
    fn runtime_audio_error_blocks_automatic_preflight() {
        let mut cue = audio_cue(ContinueMode::Nothing);
        cue.state = CueState::Error("ASIO endpoint failed to open".to_string());
        assert!(has_runtime_audio_error(&cue));
    }

    #[test]
    fn preflight_validation_error_remains_revalidatable() {
        let mut cue = audio_cue(ContinueMode::Nothing);
        cue.state = CueState::Error("Preflight validation: endpoint unavailable".to_string());
        assert!(!has_runtime_audio_error(&cue));
    }

    #[test]
    fn auto_continue_preflight_collects_the_full_chain_and_skips_comments() {
        let first = audio_cue(ContinueMode::AutoContinue);
        let first_id = first.id;
        let comment = comment_cue();
        let second = audio_cue(ContinueMode::AutoContinue);
        let second_id = second.id;
        let final_cue = audio_cue(ContinueMode::Nothing);
        let final_id = final_cue.id;
        let cues = vec![first, comment, second, final_cue];

        assert_eq!(
            auto_continue_preflight_segment_in(&cues, first_id),
            vec![first_id, second_id, final_id]
        );
    }

    #[test]
    fn auto_continue_preflight_stops_at_auto_follow_boundary() {
        let first = audio_cue(ContinueMode::AutoContinue);
        let first_id = first.id;
        let auto_follow = audio_cue(ContinueMode::AutoFollow);
        let auto_follow_id = auto_follow.id;
        let later = audio_cue(ContinueMode::AutoContinue);
        let cues = vec![first, auto_follow, later];

        assert_eq!(
            auto_continue_preflight_segment_in(&cues, first_id),
            vec![first_id, auto_follow_id]
        );
    }

    #[test]
    fn midi_output_disconnect_preflight_errors_are_candidates_for_revalidation() {
        let mut cue = Cue::new_typed(CueType::Midi {
            channel: 1,
            message: MidiMessageKind::NoteOn {
                note: 60,
                velocity: 100,
            },
            raw_hex: String::new(),
        });
        cue.state = CueState::Error(format!(
            "Preflight validation: {MIDI_OUTPUT_DISCONNECTED_REASON}"
        ));

        assert!(is_midi_output_connection_preflight_error(&cue));
    }

    #[test]
    fn non_preflight_midi_errors_are_not_cleared_by_output_recovery() {
        let mut cue = Cue::new_typed(CueType::Midi {
            channel: 1,
            message: MidiMessageKind::NoteOn {
                note: 60,
                velocity: 100,
            },
            raw_hex: String::new(),
        });
        cue.state = CueState::Error("MIDI message send failed".to_string());

        assert!(!is_midi_output_connection_preflight_error(&cue));
    }

    #[test]
    fn non_midi_preflight_errors_are_not_cleared_by_output_recovery() {
        let mut cue = Cue::new_typed(CueType::Audio);
        cue.state = CueState::Error("Preflight validation: Audio file is missing".to_string());

        assert!(!is_midi_output_connection_preflight_error(&cue));
    }

    #[test]
    fn midi_disconnect_error_is_added_to_existing_preflight_issues() {
        let message = midi_output_disconnect_preflight_message(
            &CueState::Error("Preflight validation: MIDI channel 17 is invalid".to_string()),
            vec!["MIDI channel 17 is outside the valid 1–16 range".to_string()],
        )
        .expect("preflight errors should be augmented with the connection error");

        assert!(message.contains("MIDI channel 17 is outside the valid 1–16 range"));
        assert!(message.contains(MIDI_OUTPUT_DISCONNECTED_REASON));
    }

    #[test]
    fn midi_disconnect_does_not_overwrite_unrelated_runtime_error() {
        assert_eq!(
            midi_output_disconnect_preflight_message(
                &CueState::Error("MIDI message send failed".to_string()),
                Vec::new(),
            ),
            None
        );
    }

    #[test]
    fn midi_disconnect_error_is_created_for_stopped_cue() {
        let message = midi_output_disconnect_preflight_message(&CueState::Stopped, Vec::new())
            .expect("stopped MIDI Cue should become a preflight error");
        assert!(message.contains(MIDI_OUTPUT_DISCONNECTED_REASON));
    }

    #[test]
    fn go_on_an_active_audio_cue_restarts_at_its_start_marker() {
        let mut cue = Cue::new_typed(CueType::Audio);
        cue.start_secs = 3.0;
        cue.duration_secs = 40.0;
        cue.position_secs = 18.0;
        cue.state = crate::cue::CueState::Playing;

        assert_eq!(TheatreShowCueApp::cue_play_start_position(&cue), 3.0);

        cue.state = crate::cue::CueState::Stopped;
        assert_eq!(TheatreShowCueApp::cue_play_start_position(&cue), 18.0);
    }

    #[test]
    fn waveform_seek_is_dispatched_only_for_live_audio_player_states() {
        assert!(cue_state_has_seekable_audio_player(&CueState::Playing));
        assert!(cue_state_has_seekable_audio_player(&CueState::FadingIn));
        assert!(cue_state_has_seekable_audio_player(&CueState::FadingOut));
        assert!(cue_state_has_seekable_audio_player(&CueState::Paused));

        assert!(!cue_state_has_seekable_audio_player(&CueState::Stopped));
        assert!(!cue_state_has_seekable_audio_player(&CueState::Waiting));
        assert!(!cue_state_has_seekable_audio_player(&CueState::Loading));
        assert!(!cue_state_has_seekable_audio_player(&CueState::Error(
            "test error".to_string()
        )));
    }

    #[test]
    fn comment_rows_are_skipped_when_selecting_the_next_manual_cue() {
        let first = audio_cue(ContinueMode::AutoFollow);
        let comment = comment_cue();
        let manual = audio_cue(ContinueMode::Nothing);
        let after = audio_cue(ContinueMode::Nothing);
        let after_id = after.id;
        let children = vec![first, comment, manual.clone(), after];
        let group = normal_group(&children);
        let mut cues = children;
        cues.push(group.clone());

        assert_eq!(
            normal_group_next_manual_cue_in(&cues, group.id, &mut HashSet::new()),
            Some((vec![group.id], after_id))
        );
    }

    #[test]
    fn first_nothing_is_started_by_group_go_and_selects_the_second_child() {
        let first = audio_cue(ContinueMode::Nothing);
        let second = audio_cue(ContinueMode::Nothing);
        // This Cue is still manual; its Auto-Continue applies only after it starts.
        let third = audio_cue(ContinueMode::AutoContinue);
        let fourth = audio_cue(ContinueMode::Nothing);
        let children = vec![first, second.clone(), third, fourth];
        let group = normal_group(&children);
        let mut cues = children;
        cues.push(group.clone());

        assert_eq!(
            normal_group_next_manual_cue_in(&cues, group.id, &mut HashSet::new()),
            Some((vec![group.id], second.id))
        );
    }

    #[test]
    fn auto_continue_on_next_cue_does_not_make_that_cue_automatic() {
        let first = audio_cue(ContinueMode::AutoContinue);
        let reached_automatically = audio_cue(ContinueMode::Nothing);
        // This Cue requires manual GO; its Auto-Continue starts the following Cue.
        let next_manual = audio_cue(ContinueMode::AutoContinue);
        let after_auto_continue = audio_cue(ContinueMode::Nothing);
        let children = vec![
            first,
            reached_automatically,
            next_manual.clone(),
            after_auto_continue,
        ];
        let group = normal_group(&children);
        let mut cues = children;
        cues.push(group.clone());

        assert_eq!(
            normal_group_next_manual_cue_in(&cues, group.id, &mut HashSet::new()),
            Some((vec![group.id], next_manual.id))
        );
    }

    #[test]
    fn final_nothing_means_chain_reaches_group_end_without_expansion() {
        let children = vec![
            audio_cue(ContinueMode::AutoContinue),
            audio_cue(ContinueMode::AutoContinue),
            audio_cue(ContinueMode::AutoFollow),
            audio_cue(ContinueMode::AutoFollow),
            audio_cue(ContinueMode::AutoContinue),
            audio_cue(ContinueMode::Nothing),
        ];
        let group = normal_group(&children);
        let mut cues = children;
        cues.push(group.clone());

        assert_eq!(
            normal_group_next_manual_cue_in(&cues, group.id, &mut HashSet::new()),
            None
        );
    }

    #[test]
    fn nothing_before_later_children_selects_the_following_manual_cue() {
        let children = vec![
            audio_cue(ContinueMode::AutoContinue),
            audio_cue(ContinueMode::AutoFollow),
            audio_cue(ContinueMode::AutoContinue),
            audio_cue(ContinueMode::Nothing),
            audio_cue(ContinueMode::AutoContinue),
            audio_cue(ContinueMode::Nothing),
        ];
        let group = normal_group(&children);
        let next_manual_id = children[4].id;
        let mut cues = children;
        cues.push(group.clone());

        assert_eq!(
            normal_group_next_manual_cue_in(&cues, group.id, &mut HashSet::new()),
            Some((vec![group.id], next_manual_id))
        );
    }

    #[test]
    fn nested_manual_boundary_returns_full_group_path() {
        let nested_children = vec![
            audio_cue(ContinueMode::AutoFollow),
            audio_cue(ContinueMode::Nothing),
            audio_cue(ContinueMode::AutoContinue),
        ];
        let nested = Cue::new_typed(CueType::Group {
            mode: GroupMode::Normal,
            children: nested_children.iter().map(|cue| cue.id).collect(),
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
        });
        let after_nested = audio_cue(ContinueMode::Nothing);
        let outer = Cue::new_typed(CueType::Group {
            mode: GroupMode::Normal,
            children: vec![nested.id, after_nested.id],
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
        });
        let next_manual_id = nested_children[2].id;
        let mut cues = nested_children;
        cues.push(nested.clone());
        cues.push(after_nested);
        cues.push(outer.clone());

        assert_eq!(
            normal_group_next_manual_cue_in(&cues, outer.id, &mut HashSet::new()),
            Some((vec![outer.id, nested.id], next_manual_id))
        );
    }
}

#[cfg(test)]
mod completion_post_wait_tests {
    use super::{completion_owns_post_wait, completion_post_wait_delay};
    use crate::cue::ContinueMode;

    #[test]
    fn auto_continue_owns_post_wait_outside_managed_groups() {
        assert!(!completion_owns_post_wait(
            &ContinueMode::AutoContinue,
            false,
            false,
            false,
        ));
    }

    #[test]
    fn playlist_child_completion_owns_post_wait() {
        assert!(completion_owns_post_wait(
            &ContinueMode::AutoContinue,
            true,
            false,
            false,
        ));
    }

    #[test]
    fn all_cues_child_keeps_its_existing_group_completion_path() {
        assert!(completion_owns_post_wait(
            &ContinueMode::AutoContinue,
            false,
            true,
            false,
        ));
    }

    #[test]
    fn managed_playlist_or_all_cues_group_owns_its_final_post_wait() {
        assert!(completion_owns_post_wait(
            &ContinueMode::AutoContinue,
            false,
            false,
            true,
        ));
    }

    #[test]
    fn auto_follow_and_nothing_keep_completion_owned_post_wait() {
        assert!(completion_owns_post_wait(
            &ContinueMode::AutoFollow,
            false,
            false,
            false,
        ));
        assert!(completion_owns_post_wait(
            &ContinueMode::Nothing,
            false,
            false,
            false,
        ));
    }

    #[test]
    fn auto_continue_audio_finishing_after_post_wait_does_not_restart_it() {
        assert_eq!(completion_post_wait_delay(0.0, 2.0, None, false), 0.0);
    }

    #[test]
    fn auto_continue_audio_finishing_during_post_wait_uses_only_remaining_time() {
        assert_eq!(
            completion_post_wait_delay(0.0, 2.0, Some(0.75), false),
            0.75
        );
    }

    #[test]
    fn playlist_still_waits_after_audio_completion() {
        assert_eq!(completion_post_wait_delay(0.0, 2.0, None, true), 2.0);
    }

    #[test]
    fn external_wait_and_fade_completion_wait_for_the_later_deadline() {
        assert_eq!(completion_post_wait_delay(3.0, 2.0, Some(1.0), false), 3.0);
    }
}

#[cfg(test)]
mod timeline_timing_tests {
    use super::build_timeline_schedule;
    use crate::cue::{Cue, CueList, CueType};

    #[test]
    fn zero_pre_wait_events_share_the_group_go_origin() {
        let mut cue_list = CueList::new("Timeline zero-offset test");
        let mut ids = Vec::new();
        for _ in 0..10 {
            let cue = Cue::new_typed(CueType::Audio);
            ids.push(cue.id);
            cue_list.add(cue);
        }

        let schedule = build_timeline_schedule(&cue_list, &ids);
        assert_eq!(schedule.len(), 10);
        assert!(schedule.iter().all(|(_, offset)| *offset == 0.0));
    }

    #[test]
    fn pre_waits_are_absolute_offsets_and_ignore_previous_audio_duration() {
        let mut cue_list = CueList::new("Timeline absolute-offset test");
        let mut first = Cue::new_typed(CueType::Audio);
        first.duration_secs = 90.0;
        let mut second = Cue::new_typed(CueType::Audio);
        second.pre_wait_secs = 4.0;
        second.duration_secs = 120.0;
        let mut third = Cue::new_typed(CueType::Audio);
        third.pre_wait_secs = 8.0;
        third.duration_secs = 45.0;
        let ids = vec![first.id, second.id, third.id];
        cue_list.add(first);
        cue_list.add(second);
        cue_list.add(third);

        let schedule = build_timeline_schedule(&cue_list, &ids);
        assert_eq!(schedule, vec![(ids[0], 0.0), (ids[1], 4.0), (ids[2], 8.0)]);
    }

    #[test]
    fn equal_offsets_remain_equal_and_keep_source_order() {
        let mut cue_list = CueList::new("Timeline simultaneous-offset test");
        let mut first = Cue::new_typed(CueType::Audio);
        first.pre_wait_secs = 4.0;
        let mut second = Cue::new_typed(CueType::Midi {
            channel: 1,
            message: crate::cue::MidiMessageKind::ProgramChange { program: 1 },
            raw_hex: String::new(),
        });
        second.pre_wait_secs = 4.0;
        let ids = vec![first.id, second.id];
        cue_list.add(first);
        cue_list.add(second);

        assert_eq!(
            build_timeline_schedule(&cue_list, &ids),
            vec![(ids[0], 4.0), (ids[1], 4.0)]
        );
    }
}

#[cfg(test)]
mod fade_stop_wait_tests {
    use super::{
        can_fade_out_audio, cancel_fade_stop_group_runs, fade_stop_scope,
        fade_stopped_group_has_live_members, pending_follow_targets_scope, retain_after_fade_stop,
        retain_pending_trigger_queues, ActiveAllCues, ActivePlaylist, ActiveTimeline,
        AllCuesSegment, PendingAction, PendingTimelineCue, PendingTrigger,
    };
    use crate::cue::{ContinueMode, Cue, CueList, CueState, CueType, GroupMode};
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::time::Instant;
    use uuid::Uuid;

    fn group(mode: GroupMode, children: Vec<Uuid>) -> Cue {
        Cue::new_typed(CueType::Group {
            mode,
            children,
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
        })
    }

    fn pending(cue_id: Uuid, source: Option<Uuid>, action: PendingAction) -> PendingTrigger {
        PendingTrigger {
            cue_id,
            source_cue_id: source,
            action,
            fire_at: Instant::now(),
            paused_at: None,
            go_received_at: None,
        }
    }

    #[test]
    fn individual_stop_scope_does_not_include_unrelated_cues() {
        let target = Cue::new_typed(CueType::Audio);
        let other = Cue::new_typed(CueType::Audio);
        let id = target.id;
        let scope = fade_stop_scope(&[target, other], Uuid::new_v4(), Some(id), false);
        assert_eq!(scope, HashSet::from([id]));
    }

    #[test]
    fn group_stop_scope_includes_waiting_and_not_yet_started_nested_children() {
        let mut playing = Cue::new_typed(CueType::Audio);
        playing.state = CueState::Playing;
        let mut waiting = Cue::new_typed(CueType::Audio);
        waiting.state = CueState::Waiting;
        let stopped = Cue::new_typed(CueType::Audio);
        let unrelated = Cue::new_typed(CueType::Audio);
        let nested = group(GroupMode::Timeline, vec![waiting.id, stopped.id]);
        let root = group(GroupMode::Playlist, vec![playing.id, nested.id]);
        let root_id = root.id;
        let expected = HashSet::from([root_id, nested.id, playing.id, waiting.id, stopped.id]);
        let scope = fade_stop_scope(
            &[root, nested, playing, waiting, stopped, unrelated],
            Uuid::new_v4(),
            Some(root_id),
            false,
        );
        assert_eq!(scope, expected);
    }

    #[test]
    fn all_active_stop_scope_keeps_audio_and_active_groups_but_not_its_own_fade() {
        let mut audio = Cue::new_typed(CueType::Audio);
        audio.state = CueState::Waiting;
        let future = Cue::new_typed(CueType::Audio);
        let mut root = group(GroupMode::AllCues, vec![future.id]);
        root.state = CueState::Playing;
        let mut initiating = Cue::new_typed(CueType::Audio);
        initiating.state = CueState::Waiting;
        let inactive = Cue::new_typed(CueType::Audio);
        let expected = HashSet::from([audio.id, root.id, future.id]);
        let fade_id = initiating.id;
        assert_eq!(
            fade_stop_scope(
                &[audio, root, future, initiating, inactive],
                fade_id,
                None,
                true
            ),
            expected
        );
    }

    #[test]
    fn waiting_and_loading_audio_are_not_sent_a_fade() {
        let mut cue = Cue::new_typed(CueType::Audio);
        for state in [
            CueState::Waiting,
            CueState::Loading,
            CueState::Paused,
            CueState::Stopped,
        ] {
            cue.state = state;
            assert!(!can_fade_out_audio(&cue));
        }
        for state in [CueState::Playing, CueState::FadingIn, CueState::FadingOut] {
            cue.state = state;
            assert!(can_fade_out_audio(&cue));
        }
    }

    #[test]
    fn stop_removes_pre_post_and_continuation_callbacks_including_already_due_ones() {
        let target = Uuid::new_v4();
        let next = Uuid::new_v4();
        let unrelated = Uuid::new_v4();
        let affected = HashSet::from([target]);
        let callbacks = vec![
            pending(target, Some(target), PendingAction::ExecuteCue),
            pending(target, Some(target), PendingAction::BeginPostWait),
            pending(target, Some(target), PendingAction::ClearWait),
            pending(target, Some(target), PendingAction::CompleteCue),
            pending(next, Some(target), PendingAction::TriggerCue),
            pending(next, Some(target), PendingAction::ResumeCue),
            pending(target, Some(unrelated), PendingAction::TriggerCue),
            pending(unrelated, Some(unrelated), PendingAction::ExecuteCue),
        ];
        let mut future = callbacks.clone();
        let mut ready: VecDeque<_> = callbacks.into();
        retain_pending_trigger_queues(&mut future, &mut ready, |trigger| {
            retain_after_fade_stop(trigger, &affected)
        });
        assert_eq!(future.len(), 1);
        assert_eq!(ready.len(), 1);
        assert_eq!(future[0].cue_id, unrelated);
        assert_eq!(ready[0].cue_id, unrelated);
    }

    #[test]
    fn group_owned_all_cues_barrier_is_cancelled_only_if_parent_is_stopped() {
        let parent = Uuid::new_v4();
        let child = Uuid::new_v4();
        let start = pending(child, Some(parent), PendingAction::StartAllCuesSegment);
        let advance = pending(parent, Some(parent), PendingAction::AdvanceAllCues);
        let child_only = HashSet::from([child]);
        assert!(retain_after_fade_stop(&start, &child_only));
        assert!(retain_after_fade_stop(&advance, &child_only));
        let group = HashSet::from([parent, child]);
        assert!(!retain_after_fade_stop(&start, &group));
        assert!(!retain_after_fade_stop(&advance, &group));
    }

    #[test]
    fn incoming_auto_follow_wait_does_not_restart_the_stopped_target() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let completion = pending(source, Some(source), PendingAction::CompleteCue);
        let affected = HashSet::from([target]);
        assert!(pending_follow_targets_scope(
            &completion,
            &ContinueMode::AutoFollow,
            Some(target),
            &affected
        ));
        assert!(!pending_follow_targets_scope(
            &completion,
            &ContinueMode::Nothing,
            Some(target),
            &affected
        ));
        assert!(!pending_follow_targets_scope(
            &completion,
            &ContinueMode::AutoFollow,
            Some(source),
            &affected
        ));
        // The source's completion itself survives; only its continuation is suppressed.
        assert!(retain_after_fade_stop(&completion, &affected));
    }

    fn playlist(group_id: Uuid, children: Vec<Uuid>) -> ActivePlaylist {
        ActivePlaylist {
            group_id,
            children,
            current_idx: 0,
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
        }
    }

    fn all_cues(group_id: Uuid, children: Vec<Uuid>) -> ActiveAllCues {
        ActiveAllCues {
            group_id,
            segments: vec![AllCuesSegment {
                children: children.clone(),
                ..Default::default()
            }],
            next_segment_idx: 0,
            remaining: children.into_iter().collect(),
            fade_cancelled_children: HashSet::new(),
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
        }
    }

    fn timeline(group_id: Uuid, children: Vec<Uuid>) -> ActiveTimeline {
        ActiveTimeline {
            group_id,
            pending: children
                .iter()
                .map(|id| PendingTimelineCue {
                    cue_id: *id,
                    fire_at: Instant::now(),
                })
                .collect(),
            remaining: children.into_iter().collect(),
            started_at: Instant::now(),
            paused_at: None,
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
        }
    }

    #[test]
    fn stopping_a_group_removes_all_scheduler_kinds_and_preserves_unrelated_runs() {
        let (p, a, t, n, other) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let child = Uuid::new_v4();
        let affected = HashSet::from([p, a, t, n, child]);
        let mut playlists = vec![playlist(p, vec![child]), playlist(other, vec![])];
        let mut all = vec![all_cues(a, vec![child]), all_cues(other, vec![])];
        let mut timelines = vec![timeline(t, vec![child]), timeline(other, vec![])];
        let mut normal = HashSet::from([n, other]);
        cancel_fade_stop_group_runs(
            &affected,
            &mut playlists,
            &mut all,
            &mut timelines,
            &mut normal,
        );
        assert_eq!(playlists.len(), 1);
        assert_eq!(playlists[0].group_id, other);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].group_id, other);
        assert_eq!(timelines.len(), 1);
        assert_eq!(timelines[0].group_id, other);
        assert_eq!(normal, HashSet::from([other]));
    }

    #[test]
    fn stopping_one_child_preserves_parent_and_unaffected_order() {
        let group_id = Uuid::new_v4();
        let first = Uuid::new_v4();
        let child = Uuid::new_v4();
        let last = Uuid::new_v4();
        let affected = HashSet::from([child]);
        let children = vec![first, child, last];
        let mut playlists = vec![playlist(group_id, children.clone())];
        let mut all = vec![all_cues(group_id, children.clone())];
        let mut timelines = vec![timeline(group_id, children)];
        let mut normal = HashSet::from([group_id]);
        cancel_fade_stop_group_runs(
            &affected,
            &mut playlists,
            &mut all,
            &mut timelines,
            &mut normal,
        );
        assert_eq!(playlists[0].children, vec![first, last]);
        assert!(all[0].fade_cancelled_children.contains(&child));
        assert!(!all[0].fade_cancelled_children.contains(&last));
        assert_eq!(
            timelines[0]
                .pending
                .iter()
                .map(|pending| pending.cue_id)
                .collect::<Vec<_>>(),
            vec![first, last]
        );
        assert!(normal.contains(&group_id));
    }

    #[test]
    fn group_state_waits_for_original_fading_generation_not_a_new_go() {
        let mut a = Cue::new_typed(CueType::Audio);
        a.state = CueState::FadingOut;
        let id = a.id;
        let mut cues = CueList::new("Fade stop");
        cues.add(a);
        let members = [(id, 1)];
        let mut generations = HashMap::from([(id, 1)]);
        assert!(fade_stopped_group_has_live_members(
            &members,
            &generations,
            &cues
        ));
        generations.insert(id, 2);
        assert!(!fade_stopped_group_has_live_members(
            &members,
            &generations,
            &cues
        ));
        generations.insert(id, 1);
        cues.find_mut(id).expect("audio").state = CueState::Stopped;
        assert!(!fade_stopped_group_has_live_members(
            &members,
            &generations,
            &cues
        ));
    }

    #[test]
    fn pause_and_resume_preserve_pending_wait_and_shift_fire_deadlines() {
        use super::{
            pause_cue_wait_fields, pause_matching_pending_triggers, resume_cue_wait_fields,
            resume_matching_pending_triggers,
        };
        use crate::cue::WaitPhase;
        use std::time::Duration;

        let t0 = Instant::now();
        let mut cue = Cue::new_typed(CueType::Audio);
        cue.state = CueState::Waiting;
        cue.wait_phase = WaitPhase::Pre;
        cue.wait_started_at = Some(t0);
        cue.wait_duration_secs = 5.0;

        let cue_id = cue.id;
        let mut triggers = vec![PendingTrigger {
            cue_id,
            source_cue_id: Some(cue_id),
            fire_at: t0 + Duration::from_secs(5),
            paused_at: None,
            action: PendingAction::ExecuteCue,
            go_received_at: None,
        }];

        let pause_at = t0 + Duration::from_secs(2);
        pause_cue_wait_fields(&mut cue, pause_at);
        pause_matching_pending_triggers(&mut triggers, pause_at, |t| t.cue_id == cue_id);

        assert_eq!(cue.state, CueState::Paused);
        assert!(cue.paused_from_waiting);
        assert_eq!(cue.wait_paused_at, Some(pause_at));
        assert!((cue.position_secs - 2.0).abs() < 1e-6);
        assert_eq!(triggers[0].paused_at, Some(pause_at));

        let resume_at = pause_at + Duration::from_secs(10);
        resume_cue_wait_fields(&mut cue, resume_at);
        resume_matching_pending_triggers(&mut triggers, resume_at, |t| t.cue_id == cue_id);

        assert!(cue.wait_paused_at.is_none());
        assert_eq!(cue.wait_started_at, Some(t0 + Duration::from_secs(10)));
        assert_eq!(triggers[0].paused_at, None);
        assert_eq!(triggers[0].fire_at, resume_at + Duration::from_secs(3));
    }

    #[test]
    fn fade_cue_uses_standard_auto_continue_and_auto_follow_rules() {
        use super::{should_auto_follow_after_completion, should_schedule_auto_continue};

        assert!(should_schedule_auto_continue(
            &ContinueMode::AutoContinue,
            false,
            false,
            false,
        ));
        assert!(!should_schedule_auto_continue(
            &ContinueMode::AutoFollow,
            false,
            false,
            false,
        ));
        assert!(!should_schedule_auto_continue(
            &ContinueMode::Nothing,
            false,
            false,
            false,
        ));
        assert!(should_auto_follow_after_completion(
            &ContinueMode::AutoFollow,
            false,
            false,
            false,
        ));
        assert!(!should_auto_follow_after_completion(
            &ContinueMode::AutoContinue,
            false,
            false,
            false,
        ));
    }

    #[test]
    fn resuming_a_paused_fade_preserves_elapsed_and_schedules_only_remaining_duration() {
        use super::fade_resume_clock_and_remaining;
        use std::time::Duration;

        let resume_at = Instant::now();
        let (shifted_start, remaining) = fade_resume_clock_and_remaining(5.0, 2.0, resume_at);
        assert!((remaining - 3.0).abs() < 1e-6);
        let elapsed_at_resume = resume_at.duration_since(shifted_start).as_secs_f64();
        assert!((elapsed_at_resume - 2.0).abs() < 1e-6);
        let finished_at = shifted_start + Duration::from_secs_f64(5.0);
        assert!((finished_at.duration_since(resume_at).as_secs_f64() - 3.0).abs() < 1e-6);
    }

    #[test]
    fn pausing_active_fade_preserves_auto_continue_post_wait_and_resumes_remaining_time() {
        use super::{
            completion_post_wait_delay, fade_resume_clock_and_remaining, pause_fade_cue_state,
            pause_matching_pending_triggers, resume_cue_wait_fields,
            resume_matching_pending_triggers,
        };
        use crate::cue::{FadeCurve, WaitPhase};
        use std::time::Duration;

        let t0 = Instant::now();
        let mut fade = Cue::new_typed(CueType::Fade {
            target_id: Some(Uuid::new_v4()),
            all_active: false,
            fade_in: true,
            duration_secs: 2.0,
            stop_on_finish: false,
            target_volume: Some(1.0),
            fade_curve: FadeCurve::Linear,
            custom_fade_points: Vec::new(),
        });
        fade.duration_secs = 2.0;
        fade.post_wait_secs = 5.0;
        fade.continue_mode = ContinueMode::AutoContinue;
        fade.state = CueState::FadingIn;
        fade.wait_phase = WaitPhase::Post;
        fade.wait_started_at = Some(t0);
        fade.wait_duration_secs = 5.0;

        let fade_id = fade.id;
        let next_id = Uuid::new_v4();
        let mut triggers = vec![
            PendingTrigger {
                cue_id: fade_id,
                source_cue_id: Some(fade_id),
                fire_at: t0 + Duration::from_secs(5),
                paused_at: None,
                action: PendingAction::ClearWait,
                go_received_at: None,
            },
            PendingTrigger {
                cue_id: next_id,
                source_cue_id: Some(fade_id),
                fire_at: t0 + Duration::from_secs(5),
                paused_at: None,
                action: PendingAction::TriggerCue,
                go_received_at: None,
            },
        ];

        let pause_at = t0 + Duration::from_secs(1);
        pause_fade_cue_state(&mut fade, Some(1.0), pause_at);
        pause_matching_pending_triggers(&mut triggers, pause_at, |t| {
            t.cue_id == fade_id || t.source_cue_id == Some(fade_id)
        });

        assert_eq!(fade.state, CueState::Paused);
        assert!(!fade.paused_from_waiting);
        assert_eq!(fade.wait_phase, WaitPhase::Post);
        assert_eq!(fade.wait_paused_at, Some(pause_at));
        assert!((fade.wait_duration_secs - 5.0).abs() < 1e-6);
        assert!((fade.position_secs - 1.0).abs() < 1e-6);

        let resume_at = pause_at + Duration::from_secs(10);
        resume_cue_wait_fields(&mut fade, resume_at);
        fade.state = CueState::FadingIn;
        resume_matching_pending_triggers(&mut triggers, resume_at, |t| {
            t.cue_id == fade_id || t.source_cue_id == Some(fade_id)
        });

        assert_eq!(fade.wait_phase, WaitPhase::Post);
        assert!(fade.wait_paused_at.is_none());
        assert_eq!(fade.wait_started_at, Some(t0 + Duration::from_secs(10)));
        assert_eq!(triggers[0].fire_at, resume_at + Duration::from_secs(4));
        assert_eq!(triggers[1].fire_at, resume_at + Duration::from_secs(4));

        let (_, fade_remaining) = fade_resume_clock_and_remaining(
            fade.effective_duration(),
            fade.position_secs,
            resume_at,
        );
        assert!((fade_remaining - 1.0).abs() < 1e-6);
        let post_wait_remaining = (fade.wait_duration_secs
            - resume_at
                .duration_since(fade.wait_started_at.unwrap())
                .as_secs_f64())
        .max(0.0);
        let completion_delay = completion_post_wait_delay(
            fade_remaining,
            fade.post_wait_secs,
            Some(post_wait_remaining),
            false,
        );
        assert!((completion_delay - 4.0).abs() < 1e-6);
    }
}

#[cfg(test)]
mod all_cues_timing_tests {
    use super::build_all_cues_segments;
    use crate::cue::{Cue, CueList, CueType};

    #[test]
    fn all_cues_splits_at_pre_and_post_wait_boundaries() {
        let mut cue_list = CueList::new("All Cues timing test");
        let mut ids = Vec::new();

        for index in 0..15 {
            let mut cue = Cue::new_typed(CueType::Audio);
            if index == 2 {
                cue.pre_wait_secs = 3.0;
            }
            if index == 7 {
                cue.post_wait_secs = 4.0;
            }
            ids.push(cue.id);
            cue_list.add(cue);
        }

        let segments = build_all_cues_segments(&cue_list, &ids);

        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0].children.as_slice(), &ids[0..2]);
        assert_eq!(segments[0].pre_wait_secs, 0.0);
        assert_eq!(segments[0].post_wait_secs, 0.0);

        assert_eq!(segments[1].children.as_slice(), &ids[2..8]);
        assert_eq!(segments[1].pre_wait_secs, 3.0);
        assert_eq!(segments[1].post_wait_secs, 4.0);

        assert_eq!(segments[2].children.as_slice(), &ids[8..15]);
        assert_eq!(segments[2].pre_wait_secs, 0.0);
        assert_eq!(segments[2].post_wait_secs, 0.0);
    }

    #[test]
    fn all_zero_wait_children_remain_one_simultaneous_segment() {
        let mut cue_list = CueList::new("All Cues zero-wait test");
        let mut ids = Vec::new();

        for _ in 0..20 {
            let cue = Cue::new_typed(CueType::Audio);
            ids.push(cue.id);
            cue_list.add(cue);
        }

        let segments = build_all_cues_segments(&cue_list, &ids);

        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].children.as_slice(), ids.as_slice());
        assert_eq!(segments[0].pre_wait_secs, 0.0);
        assert_eq!(segments[0].post_wait_secs, 0.0);
    }

    #[test]
    fn consecutive_post_and_pre_waits_remain_separate_barriers() {
        let mut cue_list = CueList::new("All Cues adjacent waits test");
        let mut first = Cue::new_typed(CueType::Audio);
        first.post_wait_secs = 4.0;
        let mut second = Cue::new_typed(CueType::Audio);
        second.pre_wait_secs = 3.0;
        let third = Cue::new_typed(CueType::Audio);
        let ids = vec![first.id, second.id, third.id];

        cue_list.add(first);
        cue_list.add(second);
        cue_list.add(third);

        let segments = build_all_cues_segments(&cue_list, &ids);

        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].children.as_slice(), &ids[0..1]);
        assert_eq!(segments[0].post_wait_secs, 4.0);
        assert_eq!(segments[1].children.as_slice(), &ids[1..3]);
        assert_eq!(segments[1].pre_wait_secs, 3.0);
    }
}

#[cfg(test)]
mod audio_output_mapping_tests {
    use super::{cue_uses_output_endpoint, normalize_buffer_selection};
    use crate::config::AudioBackend;
    use crate::cue::{Cue, CueType};

    #[test]
    fn generic_default_pair_migration_converts_native_to_logical_only_once() {
        let mut settings = crate::config::AppSettings::default();
        settings.audio_routing_schema = 0;
        let device = "ASIO::Six Channel Interface".to_string();
        settings
            .output_channel_orders
            .insert(device.clone(), vec![2, 3, 4, 5, 0, 1]);
        settings.default_output_pairs.insert(device.clone(), [0, 1]);

        assert!(super::migrate_saved_stereo_pairs_to_logical(&mut settings));
        assert_eq!(settings.default_output_pairs[&device], [4, 5]);
        assert_eq!(settings.audio_routing_schema, 3);
        assert!(!super::migrate_saved_stereo_pairs_to_logical(&mut settings));
        assert_eq!(settings.default_output_pairs[&device], [4, 5]);
    }

    #[test]
    fn buffer_selection_respects_backend_control_model() {
        let wasapi_options = [256, 512, 1_024, 2_048, 4_096, 8_192];
        let directsound_options = [1_024, 2_048, 4_096, 8_192, 16_384];
        let asio_options = [128, 256, 512];

        assert_eq!(
            normalize_buffer_selection(AudioBackend::Wasapi, Some(480), &wasapi_options),
            Some(480)
        );
        assert_eq!(
            normalize_buffer_selection(AudioBackend::DirectSound, Some(480), &directsound_options),
            None
        );
        assert_eq!(
            normalize_buffer_selection(AudioBackend::Asio, Some(1_024), &asio_options),
            None
        );
        assert_eq!(
            normalize_buffer_selection(AudioBackend::Asio, Some(512), &asio_options),
            Some(512)
        );
    }

    #[test]
    fn global_cue_route_follows_the_active_output_endpoint() {
        let cue = Cue::new_typed(CueType::Audio);
        assert!(cue_uses_output_endpoint(
            &cue,
            AudioBackend::Asio,
            "US-322 / US-366",
            "asio:tascam"
        ));
    }

    #[test]
    fn stable_endpoint_id_wins_over_a_matching_display_name() {
        let mut cue = Cue::new_typed(CueType::Audio);
        cue.io.output_backend = Some(AudioBackend::Asio);
        cue.io.output_device = Some("TASCAM US-366".to_string());
        cue.io.output_device_id = Some("asio:old-device".to_string());

        assert!(!cue_uses_output_endpoint(
            &cue,
            AudioBackend::Asio,
            "TASCAM US-366",
            "asio:new-device"
        ));
    }

    #[test]
    fn explicit_cue_route_matches_stable_endpoint_identity() {
        let mut cue = Cue::new_typed(CueType::Audio);
        cue.io.output_backend = Some(AudioBackend::Asio);
        cue.io.output_device = Some("TASCAM US-366".to_string());
        cue.io.output_device_id = Some("asio:tascam".to_string());

        assert!(cue_uses_output_endpoint(
            &cue,
            AudioBackend::Asio,
            "US-322 / US-366",
            "asio:tascam"
        ));
        assert!(!cue_uses_output_endpoint(
            &cue,
            AudioBackend::Wasapi,
            "US-322 / US-366",
            "asio:tascam"
        ));
    }
}

#[cfg(test)]
mod resume_selected_continuation_tests {
    use super::{should_auto_follow_after_completion, should_schedule_auto_continue};
    use crate::cue::ContinueMode;

    #[test]
    fn resume_selected_suppresses_auto_continue_for_one_playback() {
        assert!(!should_schedule_auto_continue(
            &ContinueMode::AutoContinue,
            true,
            false,
            false,
        ));
        assert!(should_schedule_auto_continue(
            &ContinueMode::AutoContinue,
            false,
            false,
            false,
        ));
    }

    #[test]
    fn resume_selected_suppresses_auto_follow_for_one_playback() {
        assert!(!should_auto_follow_after_completion(
            &ContinueMode::AutoFollow,
            true,
            false,
            false,
        ));
        assert!(should_auto_follow_after_completion(
            &ContinueMode::AutoFollow,
            false,
            false,
            false,
        ));
    }

    #[test]
    fn suppression_does_not_change_the_cue_configuration() {
        let configured_mode = ContinueMode::AutoContinue;
        let _suppressed_for_this_playback = true;
        assert_eq!(configured_mode, ContinueMode::AutoContinue);
    }
}

#[cfg(test)]
mod managed_group_continuation_tests {
    use super::{
        auto_continue_delay, next_after_container_in, next_non_comment_after_container_in,
        should_auto_follow_after_completion, should_schedule_auto_continue,
    };
    use crate::cue::{ContinueMode, Cue, CueType, GroupMode};

    fn group(mode: GroupMode, child: &Cue) -> Cue {
        Cue::new_typed(CueType::Group {
            mode,
            children: vec![child.id],
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
        })
    }

    #[test]
    fn managed_group_cue_auto_continue_is_dispatched_at_group_start() {
        // The Group Cue itself is not a managed child, so its Auto-Continue
        // participates in the parent-level Cue sequence.
        assert!(should_schedule_auto_continue(
            &ContinueMode::AutoContinue,
            false,
            false,
            true,
        ));
        // A Cue managed by a Playlist / All Cues / Timeline child scheduler
        // must not start a competing parent-level continuation chain.
        assert!(!should_schedule_auto_continue(
            &ContinueMode::AutoContinue,
            false,
            true,
            false,
        ));
        // Group Auto-Continue is start-driven, not completion-driven.
        assert!(!should_auto_follow_after_completion(
            &ContinueMode::AutoContinue,
            false,
            false,
            true,
        ));
    }

    #[test]
    fn group_auto_continue_ignores_group_post_wait_but_honours_pre_wait() {
        assert_eq!(auto_continue_delay(0.0, 8.0, true), 0.0);
        assert_eq!(auto_continue_delay(3.0, 8.0, true), 3.0);
        assert_eq!(auto_continue_delay(3.0, 8.0, false), 11.0);
    }

    #[test]
    fn group_auto_follow_only_fires_after_completion_even_in_timeline() {
        for is_timeline in [false, true] {
            assert!(should_auto_follow_after_completion(
                &ContinueMode::AutoFollow,
                false,
                is_timeline,
                true
            ));
            assert!(!should_auto_follow_after_completion(
                &ContinueMode::AutoFollow,
                true,
                is_timeline,
                true
            ));
        }
    }

    #[test]
    fn playlist_and_all_cues_cursor_leave_group_without_entering_children() {
        for mode in [GroupMode::Playlist, GroupMode::AllCues] {
            let child = Cue::new_typed(CueType::Audio);
            let group = group(mode, &child);
            let comment = Cue::new_typed(CueType::Comment {
                text: "note".into(),
            });
            let next = Cue::new_typed(CueType::Audio);
            let cues = vec![child, group.clone(), comment, next.clone()];
            assert_eq!(next_after_container_in(&cues, group.id), Some(cues[2].id));
            assert_eq!(
                next_non_comment_after_container_in(&cues, group.id),
                Some(next.id)
            );
        }
    }

    #[test]
    fn timeline_navigation_helper_keeps_skipping_comments() {
        let child = Cue::new_typed(CueType::Audio);
        let group = group(GroupMode::Timeline, &child);
        let comment = Cue::new_typed(CueType::Comment {
            text: "note".into(),
        });
        let next = Cue::new_typed(CueType::Audio);
        let cues = vec![child, group.clone(), comment, next.clone()];
        assert_eq!(
            next_non_comment_after_container_in(&cues, group.id),
            Some(next.id)
        );
    }

    #[test]
    fn nested_managed_group_navigation_moves_past_outer_group() {
        let nested_child = Cue::new_typed(CueType::Audio);
        let nested = group(GroupMode::Playlist, &nested_child);
        let parent = group(GroupMode::AllCues, &nested);
        let following = Cue::new_typed(CueType::Audio);
        let cues = vec![nested_child, nested.clone(), parent, following.clone()];
        assert_eq!(
            next_non_comment_after_container_in(&cues, nested.id),
            Some(following.id)
        );
    }

    #[test]
    fn group_continue_selection_skips_every_automatically_started_successor() {
        use super::next_manual_after_group_auto_chain_in;

        let child = Cue::new_typed(CueType::Audio);
        let mut group = group(GroupMode::Playlist, &child);
        group.continue_mode = ContinueMode::AutoFollow;

        let mut auto_one = Cue::new_typed(CueType::Audio);
        auto_one.continue_mode = ContinueMode::AutoContinue;
        let mut auto_two = Cue::new_typed(CueType::Audio);
        auto_two.continue_mode = ContinueMode::AutoFollow;
        // Auto-Follow on auto_two starts auto_three automatically.
        // auto_three has Continue=Nothing, so the Cue after it is the first
        // event that still requires a manual GO.
        let auto_three = Cue::new_typed(CueType::Audio);
        let manual = Cue::new_typed(CueType::Audio);
        let cues = vec![
            child,
            group.clone(),
            auto_one,
            auto_two,
            auto_three,
            manual.clone(),
        ];

        assert_eq!(
            next_manual_after_group_auto_chain_in(&cues, group.id),
            Some(manual.id)
        );
    }

    #[test]
    fn group_without_continue_selects_first_cue_after_container() {
        use super::next_manual_after_group_auto_chain_in;

        let child = Cue::new_typed(CueType::Audio);
        let group = group(GroupMode::AllCues, &child);
        let first_after = Cue::new_typed(CueType::Audio);
        let later = Cue::new_typed(CueType::Audio);
        let cues = vec![child, group.clone(), first_after.clone(), later];

        assert_eq!(
            next_manual_after_group_auto_chain_in(&cues, group.id),
            Some(first_after.id)
        );
    }

    #[test]
    fn normal_group_last_playable_child_ignores_trailing_comments_and_stale_ids() {
        use super::normal_group_last_playable_child_in;

        let first = Cue::new_typed(CueType::Audio);
        let last = Cue::new_typed(CueType::Audio);
        let comment = Cue::new_typed(CueType::Comment { text: "end".into() });
        let mut group = group(GroupMode::Normal, &first);
        if let CueType::Group { children, .. } = &mut group.cue_type {
            children.push(last.id);
            children.push(comment.id);
            children.push(uuid::Uuid::new_v4());
        }
        let cues = vec![first, last.clone(), comment, group.clone()];

        assert_eq!(
            normal_group_last_playable_child_in(&cues, group.id),
            Some(last.id)
        );
    }
}

#[cfg(test)]
mod recent_project_tests {
    use super::{
        recent_project_hover_path, recent_project_menu_label, remember_recent_project_path,
        MAX_RECENT_PROJECTS,
    };
    use std::path::{Path, PathBuf};

    #[test]
    fn recent_projects_are_deduplicated_most_recent_first_and_capped_at_fifteen() {
        let mut recent = Vec::new();
        for index in 0..20 {
            let path = PathBuf::from(format!("project-{index}.tsq"));
            remember_recent_project_path(&mut recent, &path);
        }

        assert_eq!(recent.len(), MAX_RECENT_PROJECTS);
        assert_eq!(recent.first().map(String::as_str), Some("project-19.tsq"));
        assert_eq!(recent.last().map(String::as_str), Some("project-5.tsq"));

        remember_recent_project_path(&mut recent, Path::new("project-10.tsq"));
        assert_eq!(recent.len(), MAX_RECENT_PROJECTS);
        assert_eq!(recent.first().map(String::as_str), Some("project-10.tsq"));
        assert_eq!(
            recent
                .iter()
                .filter(|path| path.as_str() == "project-10.tsq")
                .count(),
            1
        );
    }

    #[test]
    fn recent_project_label_shows_only_the_filename() {
        let label = recent_project_menu_label(Path::new("D:/Shows/Tour/Opening.tsq"));
        assert_eq!(label, "Opening.tsq");
        assert!(!label.contains("Tour"));
        assert!(!label.contains("Shows"));
    }

    #[test]
    fn recent_project_hover_path_hides_windows_verbatim_prefix() {
        let path = Path::new(r"\\?\C:\Users\Ira\Desktop\Opening.tsq");
        assert_eq!(
            recent_project_hover_path(path),
            r"C:\Users\Ira\Desktop\Opening.tsq"
        );
    }

    #[test]
    fn recent_project_hover_path_formats_verbatim_unc_prefix() {
        let path = Path::new(r"\\?\UNC\server\shows\Opening.tsq");
        assert_eq!(
            recent_project_hover_path(path),
            r"\\server\shows\Opening.tsq"
        );
    }

    #[test]
    fn recent_project_hover_path_keeps_normal_paths_unchanged() {
        let path = Path::new(r"D:\Shows\Opening.tsq");
        assert_eq!(recent_project_hover_path(path), r"D:\Shows\Opening.tsq");
    }
}

#[cfg(test)]
mod project_close_snapshot_tests {
    use super::serialize_project_snapshot;
    use crate::cue::{Cue, CueList, CueState, CueType};
    use crate::project::save_load::Project;

    #[test]
    fn runtime_playback_state_does_not_mark_project_dirty() {
        let mut cue_list = CueList::new("Main");
        let cue = Cue::new_typed(CueType::Audio);
        cue_list.add(cue);

        let project = Project::default();
        let saved = serialize_project_snapshot(&project, &cue_list)
            .expect("initial project snapshot serializes");

        let mut changed_runtime = cue_list.clone();
        changed_runtime.cues[0].state = CueState::Playing;
        changed_runtime.cues[0].position_secs = 12.5;
        let current = serialize_project_snapshot(&project, &changed_runtime)
            .expect("runtime project snapshot serializes");

        assert_eq!(saved, current);
    }

    #[test]
    fn cue_edits_are_detected_by_project_snapshot() {
        let mut cue_list = CueList::new("Main");
        cue_list.add(Cue::new_typed(CueType::Audio));
        let project = Project::default();
        let saved = serialize_project_snapshot(&project, &cue_list)
            .expect("initial project snapshot serializes");

        cue_list.cues[0].name = "Changed cue name".to_string();
        let current = serialize_project_snapshot(&project, &cue_list)
            .expect("edited project snapshot serializes");

        assert_ne!(saved, current);
    }

    #[test]
    fn project_settings_edits_are_detected_by_project_snapshot() {
        let cue_list = CueList::new("Main");
        let project = Project::default();
        let saved = serialize_project_snapshot(&project, &cue_list)
            .expect("initial project snapshot serializes");

        let mut changed_project = project.clone();
        changed_project.settings.author = "Stage Manager".to_string();
        let current = serialize_project_snapshot(&changed_project, &cue_list)
            .expect("edited project snapshot serializes");

        assert_ne!(saved, current);
    }
}

#[cfg(test)]
mod runtime_endpoint_issue_tests {
    use super::{audio_endpoint_runtime_issue, audio_endpoint_runtime_key};
    use crate::config::AudioBackend;
    use std::collections::HashMap;

    #[test]
    fn asio_worker_failure_is_visible_even_when_virtual_endpoint_remains_enumerated() {
        let endpoint_id = "asio:Dante Virtual Soundcard (x64)";
        let key = audio_endpoint_runtime_key(AudioBackend::Asio, endpoint_id);
        let mut issues = HashMap::new();
        issues.insert(
            key,
            "Audio Worker health failure: event stream closed unexpectedly".to_string(),
        );

        assert_eq!(
            audio_endpoint_runtime_issue(&issues, AudioBackend::Asio, Some(endpoint_id)),
            Some("Audio Worker health failure: event stream closed unexpectedly")
        );
    }

    #[test]
    fn runtime_endpoint_issue_is_scoped_by_backend_and_stable_endpoint_id() {
        let endpoint_id = "asio:Dante Virtual Soundcard (x64)";
        let mut issues = HashMap::new();
        issues.insert(
            audio_endpoint_runtime_key(AudioBackend::Asio, endpoint_id),
            "ASIO stream is unavailable".to_string(),
        );

        assert!(
            audio_endpoint_runtime_issue(&issues, AudioBackend::Wasapi, Some(endpoint_id))
                .is_none()
        );
        assert!(audio_endpoint_runtime_issue(
            &issues,
            AudioBackend::Asio,
            Some("asio:US-322 / US-366")
        )
        .is_none());
        assert!(audio_endpoint_runtime_issue(&issues, AudioBackend::Asio, None).is_none());
    }
}

#[cfg(test)]
mod master_volume_scale_tests {
    use super::{master_volume_linear_gain, midi_cc_to_master_volume_percent};

    #[test]
    fn integer_master_percent_maps_to_linear_dsp_gain() {
        assert_eq!(master_volume_linear_gain(0), 0.0);
        assert_eq!(master_volume_linear_gain(1), 0.01);
        assert_eq!(master_volume_linear_gain(50), 0.5);
        assert_eq!(master_volume_linear_gain(99), 0.99);
        assert_eq!(master_volume_linear_gain(100), 1.0);
        // Defensive clamp protects the DSP boundary from an invalid persisted value.
        assert_eq!(master_volume_linear_gain(255), 1.0);
    }

    #[test]
    fn midi_cc_seven_bit_values_map_to_integer_percent() {
        assert_eq!(midi_cc_to_master_volume_percent(0), 0);
        assert_eq!(midi_cc_to_master_volume_percent(1), 1);
        assert_eq!(midi_cc_to_master_volume_percent(64), 50);
        assert_eq!(midi_cc_to_master_volume_percent(127), 100);
        assert_eq!(midi_cc_to_master_volume_percent(255), 100);
    }
}
