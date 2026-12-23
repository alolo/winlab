// src/cue/cue.rs

use egui::Color32;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum CueType {
    Audio,
    Pause {
        target_id: Option<Uuid>,
        /// Explicitly targets every active audio cue; false + no ID means None.
        #[serde(default)]
        all_active: bool,
    },
    Play {
        target_id: Option<Uuid>,
    },
    Stop {
        target_id: Option<Uuid>,
        /// Explicitly targets every active audio cue; false + no ID means None.
        #[serde(default)]
        all_active: bool,
    },
    Fade {
        target_id: Option<Uuid>,
        /// Explicitly targets every active audio cue; false + no ID means None.
        #[serde(default)]
        all_active: bool,
        fade_in: bool,
        duration_secs: f64,
        stop_on_finish: bool,
        /// None follows the target audio cue's configured level for Fade In, or 0 for Fade Out.
        #[serde(default)]
        target_volume: Option<f32>,
        #[serde(default)]
        fade_curve: FadeCurve,
        #[serde(default)]
        custom_fade_points: Vec<[f32; 2]>,
    },
    Midi {
        channel: u8,
        message: MidiMessageKind,
        raw_hex: String,
    },
    Osc {
        address: String,
        #[serde(default)]
        args: Vec<OscCueArg>,
    },
    /// Passive annotation row. It is selectable with the mouse but never executes.
    Comment {
        #[serde(default)]
        text: String,
    },
    Group {
        mode: GroupMode,
        children: Vec<Uuid>,
        #[serde(default)]
        fade_in_secs: f64,
        #[serde(default)]
        fade_out_secs: f64,
    },
}

impl CueType {
    pub fn label(&self) -> &'static str {
        match self {
            CueType::Audio => "Audio",
            CueType::Pause { .. } => "Pause",
            CueType::Play { .. } => "Play",
            CueType::Stop { .. } => "Stop",
            CueType::Fade { fade_in, .. } => {
                if *fade_in {
                    "Fade In"
                } else {
                    "Fade Out"
                }
            }
            CueType::Midi { .. } => "MIDI",
            CueType::Osc { .. } => "OSC",
            CueType::Comment { .. } => "Comment",
            CueType::Group { .. } => "Group",
        }
    }

    /// Built-in SVG key used by the Cue List type column.
    pub fn icon(&self) -> &'static str {
        match self {
            CueType::Audio => "audio",
            CueType::Pause { .. } => "pause",
            CueType::Play { .. } => "play",
            CueType::Stop { .. } => "stop",
            CueType::Fade { fade_in, .. } => {
                if *fade_in {
                    "fadeIn"
                } else {
                    "fadeOut"
                }
            }
            CueType::Midi { .. } => "midi",
            CueType::Osc { .. } => "osc",
            CueType::Comment { .. } => "comment",
            CueType::Group { .. } => "group",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum OscCueArg {
    Int(i32),
    Float(f32),
    String(String),
    Bool(bool),
}

impl OscCueArg {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Int(_) => "Integer",
            Self::Float(_) => "Float",
            Self::String(_) => "String",
            Self::Bool(_) => "Boolean",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum MidiMessageKind {
    NoteOn { note: u8, velocity: u8 },
    NoteOff { note: u8, velocity: u8 },
    ControlChange { cc: u8, value: u8 },
    ProgramChange { program: u8 },
    PitchBend { value: i16 },
    Raw(Vec<u8>),
}

impl MidiMessageKind {
    pub fn label(&self) -> &'static str {
        match self {
            MidiMessageKind::NoteOn { .. } => "Note On",
            MidiMessageKind::NoteOff { .. } => "Note Off",
            MidiMessageKind::ControlChange { .. } => "Control Change",
            MidiMessageKind::ProgramChange { .. } => "Program Change",
            MidiMessageKind::PitchBend { .. } => "Pitch Bend",
            MidiMessageKind::Raw(_) => "Raw MIDI Code",
        }
    }

    pub fn to_bytes(&self, channel: u8) -> Vec<u8> {
        let ch = channel.saturating_sub(1) & 0x0F;
        match self {
            MidiMessageKind::NoteOn { note, velocity } => {
                vec![0x90 | ch, *note & 0x7F, *velocity & 0x7F]
            }
            MidiMessageKind::NoteOff { note, velocity } => {
                vec![0x80 | ch, *note & 0x7F, *velocity & 0x7F]
            }
            MidiMessageKind::ControlChange { cc, value } => {
                vec![0xB0 | ch, *cc & 0x7F, *value & 0x7F]
            }
            MidiMessageKind::ProgramChange { program } => vec![0xC0 | ch, *program & 0x7F],
            MidiMessageKind::PitchBend { value } => {
                let v = (*value + 8192).clamp(0, 16383) as u16;
                vec![0xE0 | ch, (v & 0x7F) as u8, ((v >> 7) & 0x7F) as u8]
            }
            MidiMessageKind::Raw(b) => b.clone(),
        }
    }

    pub fn parse_hex(hex_str: &str) -> Vec<u8> {
        hex_str
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .filter(|s| !s.is_empty())
            .filter_map(|s| {
                let clean = s
                    .strip_prefix("0x")
                    .or_else(|| s.strip_prefix("0X"))
                    .unwrap_or(s);
                u8::from_str_radix(clean, 16).ok()
            })
            .collect()
    }
}

// ==== Режимы воспроизведения групп ====
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub enum GroupMode {
    /// Запускает только первое событие. Дальше — по auto-continue/follow цепочке детей.
    #[default]
    Normal,
    /// Plays each child one after another, respecting each child's pre-wait and post-wait.
    Playlist,
    /// Starts every child at once (each child still observes its own pre-wait).
    AllCues,
    /// Starts each child at an absolute offset from the group's GO timestamp.
    Timeline,
}

impl GroupMode {
    pub fn label(&self) -> &'static str {
        match self {
            GroupMode::Normal => "Normal",
            GroupMode::Playlist => "Playlist",
            GroupMode::AllCues => "All Cues",
            GroupMode::Timeline => "Timeline",
        }
    }
    pub const ALL: &'static [GroupMode] = &[
        GroupMode::Normal,
        GroupMode::Playlist,
        GroupMode::AllCues,
        GroupMode::Timeline,
    ];
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub enum ContinueMode {
    #[default]
    Nothing,
    AutoContinue,
    AutoFollow,
}

impl ContinueMode {
    pub fn label(&self) -> &'static str {
        match self {
            ContinueMode::Nothing => "Nothing",
            ContinueMode::AutoContinue => "Auto-Continue",
            ContinueMode::AutoFollow => "Auto-Follow",
        }
    }
    pub const ALL: &'static [ContinueMode] = &[
        ContinueMode::Nothing,
        ContinueMode::AutoContinue,
        ContinueMode::AutoFollow,
    ];
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub enum CueState {
    #[default]
    Stopped,
    Waiting,
    Playing,
    FadingIn,
    FadingOut,
    Paused,
    Loading,
    Error(String),
}

/// Runtime-only phase for a cue's pre-wait or post-wait countdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WaitPhase {
    #[default]
    None,
    Pre,
    Post,
}

impl CueState {
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            CueState::Waiting
                | CueState::Playing
                | CueState::FadingIn
                | CueState::FadingOut
                | CueState::Paused
                | CueState::Loading
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LoopRegion {
    pub enabled: bool,
    pub start_secs: f64,
    pub end_secs: f64,
    /// -1 means infinite; positive values are total passes including the first.
    pub count: i32,
}

impl Default for LoopRegion {
    fn default() -> Self {
        Self {
            enabled: false,
            start_secs: 0.0,
            end_secs: 0.0,
            count: -1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChannelRoute {
    /// Whether this source channel is routed to at least one hardware output.
    pub active: bool,
    /// Whether the source channel passes through the event's master fader.
    /// Missing values in older project files default to enabled.
    #[serde(default = "default_true")]
    pub master_enabled: bool,
    /// Legacy primary destination. Kept for compatibility with older projects.
    /// The UI displays it as 1-based.
    pub output_channel: usize,
    /// Zero-based logical TaSQ output destinations for this source channel.
    /// Hardware channel indices are resolved only while sending audio to the
    /// selected backend; changing Logical Output Mapping never mutates a Cue.
    #[serde(default)]
    pub output_channels: Vec<usize>,
    /// Per-source-channel gain applied before the signal is copied to outputs.
    pub gain_db: f32,
}

impl Default for ChannelRoute {
    fn default() -> Self {
        Self {
            active: true,
            master_enabled: true,
            output_channel: 0,
            output_channels: vec![0],
            gain_db: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OutputChannelSetting {
    pub active: bool,
    pub gain_db: f32,
}

impl Default for OutputChannelSetting {
    fn default() -> Self {
        Self {
            active: true,
            gain_db: 0.0,
        }
    }
}

/// Hardware outputs that receive both stereo source channels. Routing both
/// sides to a shared output intentionally folds/sums the stereo signal there.
pub fn shared_stereo_output_destinations(left: &ChannelRoute, right: &ChannelRoute) -> Vec<usize> {
    let active_destinations = |route: &ChannelRoute| -> Vec<usize> {
        if !route.active || !route.master_enabled {
            return Vec::new();
        }
        if route.output_channels.is_empty() {
            vec![route.output_channel]
        } else {
            route.output_channels.clone()
        }
    };

    let right_destinations = active_destinations(right);
    let mut shared: Vec<usize> = active_destinations(left)
        .into_iter()
        .filter(|output| right_destinations.contains(output))
        .collect();
    shared.sort_unstable();
    shared.dedup();
    shared
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IoRouting {
    pub output_device: Option<String>,
    /// Stable registry identity. None is accepted for legacy projects and is
    /// migrated from (backend, output_device) when that endpoint is discovered.
    #[serde(default)]
    pub output_device_id: Option<String>,
    /// Backend for an explicitly selected output device. None means the
    /// project's legacy route (current global backend) or the global default.
    #[serde(default)]
    pub output_backend: Option<crate::config::AudioBackend>,
    pub input_device: Option<String>,
    pub output_channel: u16,
    pub left_gain_db: f32,
    pub right_gain_db: f32,
    pub left_enabled: bool,
    pub right_enabled: bool,
    #[serde(default)]
    pub channel_routes: Vec<ChannelRoute>,
    /// Per-cue gain trim for each logical TaSQ output, in dB.
    #[serde(default)]
    pub output_gains_db: Vec<f32>,
}

impl Default for IoRouting {
    fn default() -> Self {
        Self {
            output_device: None,
            output_device_id: None,
            output_backend: None,
            input_device: None,
            output_channel: 0,
            left_gain_db: 0.0,
            right_gain_db: 0.0,
            left_enabled: true,
            right_enabled: true,
            channel_routes: Vec::new(),
            output_gains_db: Vec::new(),
        }
    }
}

impl IoRouting {
    /// One-time conversion for project files written before logical routing
    /// schema v3. NOT called when the operator changes Logical Output Mapping.
    pub fn upgrade_native_routes_to_logical(&mut self, order: &[usize]) {
        let to_logical = |native: usize| {
            order
                .iter()
                .position(|&slot| slot == native)
                .unwrap_or(native)
        };
        self.output_channel =
            to_logical(self.output_channel as usize).min(u16::MAX as usize) as u16;
        for route in &mut self.channel_routes {
            route.output_channel = to_logical(route.output_channel);
            for output in &mut route.output_channels {
                *output = to_logical(*output);
            }
            route.output_channels.sort_unstable();
            route.output_channels.dedup();
            if let Some(primary) = route.output_channels.first() {
                route.output_channel = *primary;
            }
        }
        let old_gains = self.output_gains_db.clone();
        for (logical, &native) in order.iter().enumerate() {
            if let (Some(dest), Some(&value)) =
                (self.output_gains_db.get_mut(logical), old_gains.get(native))
            {
                *dest = value;
            }
        }
    }

    pub fn ensure_channel_routes(&mut self, input_channels: usize, output_channels: usize) {
        let input_channels = input_channels.max(1);
        let output_channels = output_channels.max(1);
        if self.channel_routes.len() > input_channels {
            self.channel_routes.truncate(input_channels);
        }
        while self.channel_routes.len() < input_channels {
            let index = self.channel_routes.len();
            let (active, gain_db) = match index {
                0 => (self.left_enabled, self.left_gain_db),
                1 => (self.right_enabled, self.right_gain_db),
                _ => (true, 0.0),
            };
            let output_channel = if index < output_channels {
                index
            } else if output_channels == 2 {
                index % 2
            } else {
                0
            };
            self.channel_routes.push(ChannelRoute {
                active,
                master_enabled: true,
                output_channel,
                output_channels: if active {
                    vec![output_channel]
                } else {
                    Vec::new()
                },
                gain_db,
            });
        }
        for route in &mut self.channel_routes {
            route.output_channel = route.output_channel.min(output_channels - 1);
            route
                .output_channels
                .retain(|index| *index < output_channels);
            route.output_channels.sort_unstable();
            route.output_channels.dedup();

            // Old project files only have `active` + `output_channel`. Migrate
            // those records to a one-destination matrix without changing their
            // audible routing. An intentionally disabled route stays disabled.
            if route.output_channels.is_empty() && route.active {
                route.output_channels.push(route.output_channel);
            }
            if let Some(primary) = route.output_channels.first().copied() {
                route.output_channel = primary;
            }
        }
        self.output_gains_db.resize(output_channels, 0.0);
        self.output_gains_db.truncate(output_channels);
        for gain in &mut self.output_gains_db {
            if !gain.is_finite() {
                *gain = 0.0;
            }
            *gain = (*gain).clamp(-60.0, 18.0);
        }
    }

    /// Create missing routes using logical TaSQ output indices.
    /// Existing valid user-configured routes are deliberately left untouched.
    ///
    /// If a stereo Cue's saved destinations no longer exist on the selected
    /// endpoint, reset both sides to that endpoint's Default Stereo Pair before
    /// the general route sanitizer can clamp them onto the same output.
    pub fn ensure_channel_routes_with_defaults(
        &mut self,
        input_channels: usize,
        output_channels: usize,
        default_output_channels: &[usize],
    ) {
        let existing_routes = self.channel_routes.len();
        let output_channels = output_channels.max(1);

        let default_stereo_pair = default_output_channels.get(0..2).filter(|pair| {
            output_channels >= 2
                && pair[0] < output_channels
                && pair[1] < output_channels
                && pair[0] != pair[1]
        });

        let stereo_route_is_out_of_range = input_channels == 2
            && default_stereo_pair.is_some()
            && self.channel_routes.iter().take(2).any(|route| {
                if route.output_channels.is_empty() {
                    route.output_channel >= output_channels
                } else {
                    route
                        .output_channels
                        .iter()
                        .any(|destination| *destination >= output_channels)
                }
            });

        self.ensure_channel_routes(input_channels, output_channels);

        if stereo_route_is_out_of_range {
            if let Some(pair) = default_stereo_pair {
                for (source_index, &output_index) in pair.iter().enumerate() {
                    if let Some(route) = self.channel_routes.get_mut(source_index) {
                        route.output_channel = output_index;
                        route.output_channels = if route.active {
                            vec![output_index]
                        } else {
                            Vec::new()
                        };
                    }
                }
                return;
            }
        }

        for source_index in existing_routes..self.channel_routes.len() {
            if let Some(output_index) = default_output_channels.get(source_index) {
                let route = &mut self.channel_routes[source_index];
                let output_index = (*output_index).min(output_channels - 1);
                route.output_channel = output_index;
                if route.active {
                    route.output_channels = vec![output_index];
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub enum FadeCurve {
    #[default]
    Linear,
    SCurve,
    Logarithmic,
    Exponential,
    Custom,
}

impl FadeCurve {
    pub fn apply(&self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            FadeCurve::Linear => t,
            FadeCurve::SCurve => t * t * (3.0 - 2.0 * t),
            FadeCurve::Logarithmic => (t * 9.0 + 1.0).log10(),
            FadeCurve::Exponential => t * t,
            FadeCurve::Custom => t,
        }
    }

    pub fn apply_with_points(&self, t: f32, points: &[[f32; 2]]) -> f32 {
        let t = t.clamp(0.0, 1.0);
        if *self != FadeCurve::Custom || points.len() < 2 {
            return self.apply(t);
        }

        let mut previous = [0.0_f32, 0.0_f32];
        for next in points.iter().copied() {
            if t <= next[0] {
                let span = (next[0] - previous[0]).max(0.0001);
                let local_t = ((t - previous[0]) / span).clamp(0.0, 1.0);
                return (previous[1] + (next[1] - previous[1]) * local_t).clamp(0.0, 1.0);
            }
            previous = next;
        }
        let span = (1.0 - previous[0]).max(0.0001);
        let local_t = ((t - previous[0]) / span).clamp(0.0, 1.0);
        (previous[1] + (1.0 - previous[1]) * local_t).clamp(0.0, 1.0)
    }

    /// Evaluate the playback Fade In envelope from elapsed source-media time.
    pub fn playback_fade_in_gain(
        &self,
        elapsed_secs: f64,
        duration_secs: f64,
        points: &[[f32; 2]],
    ) -> f32 {
        if !duration_secs.is_finite() || duration_secs <= 0.0 {
            return 1.0;
        }
        let progress = if elapsed_secs.is_finite() {
            (elapsed_secs / duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        self.apply_with_points(progress, points)
    }

    /// Evaluate the playback Fade Out envelope from the remaining source-media time to the Cue end.
    /// This intentionally evaluates curve(remaining / duration), matching AudioEngine.
    pub fn playback_fade_out_gain(
        &self,
        remaining_secs: f64,
        duration_secs: f64,
        points: &[[f32; 2]],
    ) -> f32 {
        if !duration_secs.is_finite() || duration_secs <= 0.0 {
            return 1.0;
        }
        let progress = if remaining_secs.is_finite() {
            (remaining_secs / duration_secs).clamp(0.0, 1.0) as f32
        } else {
            1.0
        };
        self.apply_with_points(progress, points)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub enum CueColor {
    #[default]
    None,
    Red,
    Orange,
    Yellow,
    Green,
    Cyan,
    Blue,
    Purple,
    Pink,
    White,
}

impl CueColor {
    pub fn to_rgb(self) -> [u8; 3] {
        match self {
            CueColor::None => [60, 60, 75],
            CueColor::Red => [220, 60, 60],
            CueColor::Orange => [220, 140, 40],
            CueColor::Yellow => [220, 210, 40],
            CueColor::Green => [60, 200, 80],
            CueColor::Cyan => [40, 200, 200],
            CueColor::Blue => [60, 130, 230],
            CueColor::Purple => [160, 80, 220],
            CueColor::Pink => [220, 80, 160],
            CueColor::White => [200, 200, 210],
        }
    }

    pub fn to_egui(self) -> Color32 {
        let [r, g, b] = self.to_rgb();
        Color32::from_rgb(r, g, b)
    }

    /// Цвет заливки строки. Alpha = 26 (~10%).
    pub fn row_bg_egui(&self) -> Option<Color32> {
        if matches!(self, CueColor::None) {
            None
        } else {
            let [r, g, b] = self.to_rgb();
            Some(Color32::from_rgba_unmultiplied(r, g, b, 26))
        }
    }

    pub const ALL: &'static [CueColor] = &[
        CueColor::None,
        CueColor::Red,
        CueColor::Orange,
        CueColor::Yellow,
        CueColor::Green,
        CueColor::Cyan,
        CueColor::Blue,
        CueColor::Purple,
        CueColor::Pink,
        CueColor::White,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            CueColor::None => "None",
            CueColor::Red => "Red",
            CueColor::Orange => "Orange",
            CueColor::Yellow => "Yellow",
            CueColor::Green => "Green",
            CueColor::Cyan => "Cyan",
            CueColor::Blue => "Blue",
            CueColor::Purple => "Purple",
            CueColor::Pink => "Pink",
            CueColor::White => "White",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum MidiTrigger {
    NoteOn {
        channel: u8,
        note: u8,
    },
    CC {
        channel: u8,
        cc: u8,
        value: Option<u8>,
    },
}

fn default_custom_fade_points() -> Vec<[f32; 2]> {
    vec![[0.0, 0.0], [1.0, 1.0]]
}

/// Playback speed and pitch controls, including independently editable waveform envelopes.
/// Automation points are `[absolute_source_time_seconds, value]`: speed is a ratio,
/// pitch is cents. `preserve_pitch_on_speed_change` enables time-stretching while
/// changing duration; `pitch_shift_changes_speed` makes pitch automation behave as
/// traditional varispeed instead of keeping the clip duration unchanged.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TimePitchSettings {
    #[serde(default = "default_playback_speed")]
    pub speed: f32,
    #[serde(default)]
    pub pitch_cents: f32,
    #[serde(default = "default_true")]
    pub preserve_pitch_on_speed_change: bool,
    #[serde(default)]
    pub pitch_shift_changes_speed: bool,
    #[serde(default)]
    pub speed_automation_enabled: bool,
    #[serde(default)]
    pub speed_automation: Vec<[f64; 2]>,
    #[serde(default)]
    pub pitch_automation_enabled: bool,
    #[serde(default)]
    pub pitch_automation: Vec<[f64; 2]>,
}

fn default_playback_speed() -> f32 {
    1.0
}
fn default_true() -> bool {
    true
}
fn default_time_trigger_time() -> String {
    "20:00".to_string()
}

impl Default for TimePitchSettings {
    fn default() -> Self {
        Self {
            speed: 1.0,
            pitch_cents: 0.0,
            preserve_pitch_on_speed_change: true,
            pitch_shift_changes_speed: false,
            speed_automation_enabled: false,
            speed_automation: Vec::new(),
            pitch_automation_enabled: false,
            pitch_automation: Vec::new(),
        }
    }
}

fn empty_waveform() -> Arc<[f32]> {
    Arc::from(Vec::<f32>::new())
}

fn default_eq_band_enabled() -> bool {
    true
}

fn default_eq_q() -> f32 {
    std::f32::consts::FRAC_1_SQRT_2
}

/// Filter topology for one Parametric EQ band.
///
/// Only the lowest-frequency band may use `Hpf`, and only the highest-frequency
/// band may use `Lpf`. Interior bands automatically normalize to `Bell`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum EqFilterType {
    #[default]
    Bell,
    LowShelf,
    HighShelf,
    Hpf,
    Lpf,
}

impl EqFilterType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Bell => "Bell",
            Self::LowShelf => "Low Shelf",
            Self::HighShelf => "High Shelf",
            Self::Hpf => "HPF",
            Self::Lpf => "LPF",
        }
    }

    pub fn uses_gain(self) -> bool {
        !matches!(self, Self::Hpf | Self::Lpf)
    }

    #[inline]
    pub fn to_index(self) -> usize {
        match self {
            Self::Bell => 0,
            Self::LowShelf => 1,
            Self::HighShelf => 2,
            Self::Hpf => 3,
            Self::Lpf => 4,
        }
    }

    #[inline]
    pub fn from_index(index: usize) -> Self {
        match index {
            1 => Self::LowShelf,
            2 => Self::HighShelf,
            3 => Self::Hpf,
            4 => Self::Lpf,
            _ => Self::Bell,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    pub id: u64,
    #[serde(default = "default_eq_band_enabled")]
    pub enabled: bool,
    pub filter_type: EqFilterType,
    pub freq_hz: f32,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default = "default_eq_q")]
    pub q: f32,
}

impl EqBand {
    pub fn new(id: u64, filter_type: EqFilterType, freq_hz: f32, gain_db: f32, q: f32) -> Self {
        let mut band = Self {
            id,
            enabled: true,
            filter_type,
            freq_hz,
            gain_db,
            q,
        };
        band.sanitize();
        band
    }

    pub fn sanitize(&mut self) {
        self.freq_hz = if self.freq_hz.is_finite() {
            self.freq_hz.clamp(20.0, 20_000.0)
        } else {
            1_000.0
        };
        self.gain_db = if self.filter_type.uses_gain() && self.gain_db.is_finite() {
            self.gain_db.clamp(-24.0, 24.0)
        } else {
            0.0
        };
        self.q = if self.q.is_finite() {
            self.q.clamp(0.1, 18.0)
        } else {
            default_eq_q()
        };
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ParametricEqSettings {
    #[serde(default)]
    pub bands: Vec<EqBand>,
    #[serde(default)]
    pub invert_polarity: bool,
}

impl ParametricEqSettings {
    pub const MIN_FREQ_HZ: f32 = 20.0;
    pub const MAX_FREQ_HZ: f32 = 20_000.0;
    pub const MIN_GAIN_DB: f32 = -24.0;
    pub const MAX_GAIN_DB: f32 = 24.0;
    pub const MIN_Q: f32 = 0.1;
    pub const MAX_Q: f32 = 18.0;

    pub fn next_band_id(&self) -> u64 {
        self.bands
            .iter()
            .map(|band| band.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
    }

    pub fn can_band_be_hpf(&self, index: usize) -> bool {
        !self.bands.is_empty() && index == 0
    }

    pub fn can_band_be_lpf(&self, index: usize) -> bool {
        !self.bands.is_empty() && index + 1 == self.bands.len()
    }

    /// Sorts bands by frequency and enforces that only the outermost bands may
    /// use `Hpf` (index 0) or `Lpf` (last index).
    pub fn normalize(&mut self) {
        let mut next_id = self
            .bands
            .iter()
            .map(|band| band.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let mut seen_ids = Vec::with_capacity(self.bands.len());
        for band in &mut self.bands {
            if band.id == 0 || seen_ids.contains(&band.id) {
                band.id = next_id;
                next_id = next_id.saturating_add(1);
            }
            seen_ids.push(band.id);
            band.sanitize();
        }
        self.bands.sort_by(|a, b| {
            a.freq_hz
                .total_cmp(&b.freq_hz)
                .then_with(|| a.id.cmp(&b.id))
        });
        let count = self.bands.len();
        if count >= 2 {
            for (index, band) in self.bands.iter_mut().enumerate() {
                if (band.filter_type == EqFilterType::Hpf && index != 0)
                    || (band.filter_type == EqFilterType::Lpf && index + 1 != count)
                {
                    band.filter_type = EqFilterType::Bell;
                }
                if !band.filter_type.uses_gain() {
                    band.gain_db = 0.0;
                }
            }
        } else if let Some(only) = self.bands.first_mut() {
            if !only.filter_type.uses_gain() {
                only.gain_db = 0.0;
            }
        }
    }

    /// Evaluates the exact cascaded magnitude response in dB at `freq_hz`.
    pub fn magnitude_db_at(&self, sample_rate_hz: f64, freq_hz: f64) -> f32 {
        let sr = sample_rate_hz.max(1.0);
        let w = 2.0 * std::f64::consts::PI * freq_hz.clamp(1.0, 0.499 * sr) / sr;
        let (sin_w, cos_w) = w.sin_cos();
        let cos_2w = 2.0 * cos_w * cos_w - 1.0;
        let sin_2w = 2.0 * sin_w * cos_w;

        let mut total_mag_sq = 1.0_f64;
        for band in &self.bands {
            if !band.enabled {
                continue;
            }
            let [b0, b1, b2, a1, a2] = biquad_coefficients_f64(
                band.filter_type,
                sr,
                f64::from(band.freq_hz),
                f64::from(band.gain_db),
                f64::from(band.q),
            );
            let num_re = b0 + b1 * cos_w + b2 * cos_2w;
            let num_im = -b1 * sin_w - b2 * sin_2w;
            let den_re = 1.0 + a1 * cos_w + a2 * cos_2w;
            let den_im = -a1 * sin_w - a2 * sin_2w;
            let num_sq = num_re * num_re + num_im * num_im;
            let den_sq = (den_re * den_re + den_im * den_im).max(1e-30);
            total_mag_sq *= num_sq / den_sq;
        }
        (10.0 * total_mag_sq.max(1e-24).log10()) as f32
    }
}

/// Computes normalized Direct Form II Transposed RBJ biquad `[b0, b1, b2, a1, a2]`.
pub fn biquad_coefficients_f64(
    filter_type: EqFilterType,
    sample_rate_hz: f64,
    freq_hz: f64,
    gain_db: f64,
    q: f64,
) -> [f64; 5] {
    let sr = sample_rate_hz.max(1.0);
    let fc = freq_hz.clamp(10.0, 0.49 * sr);
    let q = q.clamp(0.05, 40.0);
    if matches!(
        filter_type,
        EqFilterType::Bell | EqFilterType::LowShelf | EqFilterType::HighShelf
    ) && gain_db.abs() < 1e-4
    {
        return [1.0, 0.0, 0.0, 0.0, 0.0];
    }

    let w0 = 2.0 * std::f64::consts::PI * fc / sr;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * q);
    let a = 10.0_f64.powf(gain_db / 40.0);
    let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

    let (b0, b1, b2, a0, a1, a2) = match filter_type {
        EqFilterType::Bell => (
            1.0 + alpha * a,
            -2.0 * cos_w0,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos_w0,
            1.0 - alpha / a,
        ),
        EqFilterType::LowShelf => (
            a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
            a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
            (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
            -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
            (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
        ),
        EqFilterType::HighShelf => (
            a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
            a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
            (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
            2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
            (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
        ),
        EqFilterType::Hpf => (
            (1.0 + cos_w0) * 0.5,
            -(1.0 + cos_w0),
            (1.0 + cos_w0) * 0.5,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        ),
        EqFilterType::Lpf => (
            (1.0 - cos_w0) * 0.5,
            1.0 - cos_w0,
            (1.0 - cos_w0) * 0.5,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        ),
    };

    let inv_a0 = 1.0 / a0;
    [
        b0 * inv_a0,
        b1 * inv_a0,
        b2 * inv_a0,
        a1 * inv_a0,
        a2 * inv_a0,
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DynamicsDetectorMode {
    #[default]
    Rms,
    Peak,
}

impl DynamicsDetectorMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rms => "RMS",
            Self::Peak => "Peak",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DynamicsLinkMode {
    #[default]
    Linked,
    PerChannel,
}

impl DynamicsLinkMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Linked => "Linked",
            Self::PerChannel => "Per-Ch",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CompStyle {
    #[default]
    Clean,
    Classic,
    Opto,
    Vocal,
    Mastering,
    Bus,
    Punch,
    Pumping,
}

impl CompStyle {
    pub const ALL: [Self; 8] = [
        Self::Clean,
        Self::Classic,
        Self::Opto,
        Self::Vocal,
        Self::Mastering,
        Self::Bus,
        Self::Punch,
        Self::Pumping,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Clean => "Clean",
            Self::Classic => "Classic",
            Self::Opto => "Opto",
            Self::Vocal => "Vocal",
            Self::Mastering => "Mastering",
            Self::Bus => "Bus",
            Self::Punch => "Punch",
            Self::Pumping => "Pumping",
        }
    }

    pub fn to_index(self) -> usize {
        Self::ALL.iter().position(|&s| s == self).unwrap_or(0)
    }

    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or(Self::Clean)
    }

    #[inline]
    pub fn knee_bonus_db(self) -> f32 {
        match self {
            Self::Clean => 0.0,
            Self::Classic => 2.0,
            Self::Opto => 6.0,
            Self::Vocal => 8.0,
            Self::Mastering => 4.0,
            Self::Bus => 3.0,
            Self::Punch => 0.0,
            Self::Pumping => 0.0,
        }
    }
}

impl CompressorSettings {
    /// Applies the selected Pro-C 2 `Style` voicing (Attack, Release, Knee, Auto-Release,
    /// Detector) while preserving the user's Threshold, Ratio, Range, Makeup, Mix, and Sidechain.
    pub fn apply_style_voicing(&mut self, style: CompStyle) {
        self.style = style;
        match style {
            CompStyle::Clean => {
                self.knee_db = 6.0;
                self.attack_ms = 12.0;
                self.hold_ms = 0.0;
                self.release_ms = 150.0;
                self.auto_release = false;
                self.detector = DynamicsDetectorMode::Rms;
            }
            CompStyle::Classic => {
                self.knee_db = 8.0;
                self.attack_ms = 8.0;
                self.hold_ms = 0.0;
                self.release_ms = 120.0;
                self.auto_release = false;
                self.detector = DynamicsDetectorMode::Rms;
            }
            CompStyle::Opto => {
                self.knee_db = 12.0;
                self.attack_ms = 22.0;
                self.hold_ms = 10.0;
                self.release_ms = 320.0;
                self.auto_release = true;
                self.detector = DynamicsDetectorMode::Rms;
            }
            CompStyle::Vocal => {
                self.knee_db = 10.0;
                self.attack_ms = 4.0;
                self.hold_ms = 0.0;
                self.release_ms = 110.0;
                self.auto_release = true;
                self.detector = DynamicsDetectorMode::Rms;
            }
            CompStyle::Mastering => {
                self.knee_db = 14.0;
                self.attack_ms = 28.0;
                self.hold_ms = 0.0;
                self.release_ms = 220.0;
                self.auto_release = true;
                self.detector = DynamicsDetectorMode::Rms;
            }
            CompStyle::Bus => {
                self.knee_db = 6.0;
                self.attack_ms = 18.0;
                self.hold_ms = 0.0;
                self.release_ms = 140.0;
                self.auto_release = true;
                self.detector = DynamicsDetectorMode::Rms;
            }
            CompStyle::Punch => {
                self.knee_db = 2.0;
                self.attack_ms = 1.5;
                self.hold_ms = 15.0;
                self.release_ms = 75.0;
                self.auto_release = false;
                self.detector = DynamicsDetectorMode::Peak;
            }
            CompStyle::Pumping => {
                self.knee_db = 1.0;
                self.attack_ms = 0.8;
                self.hold_ms = 0.0;
                self.release_ms = 45.0;
                self.auto_release = false;
                self.detector = DynamicsDetectorMode::Peak;
            }
        }
        self.normalize();
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompressorSettings {
    pub style: CompStyle,
    pub threshold_db: f32,
    pub ratio: f32,
    pub knee_db: f32,
    pub range_db: f32,
    pub attack_ms: f32,
    pub hold_ms: f32,
    pub release_ms: f32,
    pub auto_release: bool,
    pub lookahead_ms: f32,
    pub makeup_db: f32,
    pub auto_makeup: bool,
    pub mix: f32,
    pub detector: DynamicsDetectorMode,
    pub link: DynamicsLinkMode,
    pub sc_hpf_enabled: bool,
    pub sc_hpf_hz: f32,
    pub sc_lpf_enabled: bool,
    pub sc_lpf_hz: f32,
    pub sc_audition: bool,
}

impl Default for CompressorSettings {
    fn default() -> Self {
        Self {
            style: CompStyle::Clean,
            threshold_db: -18.0,
            ratio: 3.0,
            knee_db: 6.0,
            range_db: 60.0,
            attack_ms: 12.0,
            hold_ms: 0.0,
            release_ms: 150.0,
            auto_release: false,
            lookahead_ms: 0.0,
            makeup_db: 0.0,
            auto_makeup: false,
            mix: 1.0,
            detector: DynamicsDetectorMode::Rms,
            link: DynamicsLinkMode::Linked,
            sc_hpf_enabled: false,
            sc_hpf_hz: 100.0,
            sc_lpf_enabled: false,
            sc_lpf_hz: 8_000.0,
            sc_audition: false,
        }
    }
}

impl CompressorSettings {
    pub fn normalize(&mut self) {
        self.threshold_db = if self.threshold_db.is_finite() {
            self.threshold_db.clamp(-60.0, 0.0)
        } else {
            -18.0
        };
        self.ratio = if self.ratio.is_finite() {
            self.ratio.clamp(1.0, 20.0)
        } else {
            3.0
        };
        self.knee_db = if self.knee_db.is_finite() {
            self.knee_db.clamp(0.0, 24.0)
        } else {
            6.0
        };
        self.range_db = if self.range_db.is_finite() {
            self.range_db.clamp(0.0, 60.0)
        } else {
            60.0
        };
        self.attack_ms = if self.attack_ms.is_finite() {
            self.attack_ms.clamp(0.05, 250.0)
        } else {
            12.0
        };
        self.hold_ms = if self.hold_ms.is_finite() {
            self.hold_ms.clamp(0.0, 500.0)
        } else {
            0.0
        };
        self.release_ms = if self.release_ms.is_finite() {
            self.release_ms.clamp(5.0, 2500.0)
        } else {
            150.0
        };
        self.lookahead_ms = if self.lookahead_ms.is_finite() {
            self.lookahead_ms.clamp(0.0, 20.0)
        } else {
            0.0
        };
        self.makeup_db = if self.makeup_db.is_finite() {
            self.makeup_db.clamp(-12.0, 24.0)
        } else {
            0.0
        };
        self.mix = if self.mix.is_finite() {
            self.mix.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.sc_hpf_hz = if self.sc_hpf_hz.is_finite() {
            self.sc_hpf_hz.clamp(20.0, 2_000.0)
        } else {
            100.0
        };
        self.sc_lpf_hz = if self.sc_lpf_hz.is_finite() {
            self.sc_lpf_hz.clamp(1_000.0, 20_000.0)
        } else {
            8_000.0
        };
        if self.sc_hpf_hz > self.sc_lpf_hz * 0.85 {
            self.sc_hpf_hz = (self.sc_lpf_hz * 0.85).clamp(20.0, 2_000.0);
        }
    }

    /// Evaluates static gain reduction (<= 0 dB) for an input detector level in dBFS.
    #[inline]
    pub fn static_gain_reduction_db(
        input_db: f32,
        threshold_db: f32,
        ratio: f32,
        knee_db: f32,
    ) -> f32 {
        let ratio = ratio.max(1.0);
        let slope_minus_one = 1.0 / ratio - 1.0;
        let half_knee = (knee_db * 0.5).max(0.0);
        let diff = input_db - threshold_db;
        if half_knee > 1e-4 && diff > -half_knee && diff < half_knee {
            let over = diff + half_knee;
            slope_minus_one * (over * over) / (2.0 * knee_db)
        } else if diff > 0.0 {
            slope_minus_one * diff
        } else {
            0.0
        }
    }

    /// Evaluates static gain reduction capped by `Range (dB)` (`<= 0 dB`, `>= -range_db`).
    #[inline]
    pub fn static_gain_reduction_with_range_db(
        input_db: f32,
        threshold_db: f32,
        ratio: f32,
        knee_db: f32,
        range_db: f32,
    ) -> f32 {
        Self::static_gain_reduction_db(input_db, threshold_db, ratio, knee_db)
            .max(-range_db.clamp(0.0, 60.0))
    }

    #[inline]
    pub fn auto_makeup_db(threshold_db: f32, ratio: f32) -> f32 {
        let ratio = ratio.max(1.0);
        0.5 * (1.0 - 1.0 / ratio) * (-threshold_db).max(0.0)
    }

    #[inline]
    pub fn effective_makeup_db(&self) -> f32 {
        let auto = if self.auto_makeup {
            Self::auto_makeup_db(self.threshold_db, self.ratio)
        } else {
            0.0
        };
        self.makeup_db + auto
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LimStyle {
    Transparent,
    Punchy,
    Dynamic,
    #[default]
    Allround,
    Aggressive,
    Modern,
    Bus,
    Safe,
}

impl LimStyle {
    pub const ALL: [Self; 8] = [
        Self::Transparent,
        Self::Punchy,
        Self::Dynamic,
        Self::Allround,
        Self::Aggressive,
        Self::Modern,
        Self::Bus,
        Self::Safe,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Transparent => "Transparent",
            Self::Punchy => "Punchy",
            Self::Dynamic => "Dynamic",
            Self::Allround => "Allround",
            Self::Aggressive => "Aggressive",
            Self::Modern => "Modern",
            Self::Bus => "Bus",
            Self::Safe => "Safe",
        }
    }

    pub fn to_index(self) -> usize {
        Self::ALL.iter().position(|&s| s == self).unwrap_or(3)
    }

    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or(Self::Allround)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LimOversampling {
    #[default]
    Off,
    X2,
    X4,
}

impl LimOversampling {
    pub const ALL: [Self; 3] = [Self::Off, Self::X2, Self::X4];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "1x",
            Self::X2 => "2x",
            Self::X4 => "4x",
        }
    }

    pub fn factor(self) -> usize {
        match self {
            Self::Off => 1,
            Self::X2 => 2,
            Self::X4 => 4,
        }
    }

    pub fn to_index(self) -> usize {
        match self {
            Self::Off => 0,
            Self::X2 => 1,
            Self::X4 => 2,
        }
    }

    pub fn from_index(index: usize) -> Self {
        match index {
            1 => Self::X2,
            2 => Self::X4,
            _ => Self::Off,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LimiterSettings {
    pub style: LimStyle,
    pub ceiling_db: f32,
    pub input_gain_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub lookahead_ms: f32,
    pub true_peak: bool,
    pub oversampling: LimOversampling,
    pub soft_clip: bool,
    pub link: DynamicsLinkMode,
    pub audition_delta: bool,
}

impl Default for LimiterSettings {
    fn default() -> Self {
        Self {
            style: LimStyle::Allround,
            ceiling_db: -1.0,
            input_gain_db: 0.0,
            attack_ms: 0.5,
            release_ms: 100.0,
            lookahead_ms: 1.5,
            true_peak: true,
            oversampling: LimOversampling::Off,
            soft_clip: true,
            link: DynamicsLinkMode::Linked,
            audition_delta: false,
        }
    }
}

impl LimiterSettings {
    pub fn normalize(&mut self) {
        self.ceiling_db = if self.ceiling_db.is_finite() {
            self.ceiling_db.clamp(-24.0, 0.0)
        } else {
            -1.0
        };
        self.input_gain_db = if self.input_gain_db.is_finite() {
            self.input_gain_db.clamp(-12.0, 24.0)
        } else {
            0.0
        };
        self.attack_ms = if self.attack_ms.is_finite() {
            self.attack_ms.clamp(0.05, 50.0)
        } else {
            0.5
        };
        self.release_ms = if self.release_ms.is_finite() {
            self.release_ms.clamp(5.0, 1000.0)
        } else {
            100.0
        };
        self.lookahead_ms = if self.lookahead_ms.is_finite() {
            self.lookahead_ms.clamp(0.0, 10.0)
        } else {
            1.5
        };
    }
}

pub const MIN_DELAY_MS: f32 = 5.0;
pub const MAX_DELAY_MS: f32 = 4000.0;
pub const MAX_SPATIAL_PARTICIPATION_CHANNELS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DelayTimeMode {
    #[default]
    Ms,
    BpmSync,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DelayNoteDivision {
    Whole,
    Half,
    #[default]
    Quarter,
    Eighth,
    Sixteenth,
    EighthDotted,
    QuarterDotted,
    EighthTriplet,
    QuarterTriplet,
}

impl DelayNoteDivision {
    pub const ALL: [Self; 9] = [
        Self::Whole,
        Self::Half,
        Self::Quarter,
        Self::Eighth,
        Self::Sixteenth,
        Self::EighthDotted,
        Self::QuarterDotted,
        Self::EighthTriplet,
        Self::QuarterTriplet,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Whole => "1/1",
            Self::Half => "1/2",
            Self::Quarter => "1/4",
            Self::Eighth => "1/8",
            Self::Sixteenth => "1/16",
            Self::EighthDotted => "1/8 D",
            Self::QuarterDotted => "1/4 D",
            Self::EighthTriplet => "1/8 T",
            Self::QuarterTriplet => "1/4 T",
        }
    }

    pub fn beats(self) -> f32 {
        match self {
            Self::Whole => 4.0,
            Self::Half => 2.0,
            Self::Quarter => 1.0,
            Self::Eighth => 0.5,
            Self::Sixteenth => 0.25,
            Self::EighthDotted => 0.75,
            Self::QuarterDotted => 1.5,
            Self::EighthTriplet => 1.0 / 3.0,
            Self::QuarterTriplet => 2.0 / 3.0,
        }
    }

    pub fn to_index(self) -> usize {
        Self::ALL.iter().position(|&d| d == self).unwrap_or(2)
    }

    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or(Self::Quarter)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DelayRoutingMode {
    #[default]
    Parallel,
    PingPong,
}

impl DelayRoutingMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Parallel => "Parallel",
            Self::PingPong => "Ping-Pong",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DelaySettings {
    pub time_mode: DelayTimeMode,
    pub delay_ms: f32,
    pub bpm: f32,
    pub division: DelayNoteDivision,
    pub link_channels: bool,
    pub secondary_delay_ms: f32,
    pub secondary_division: DelayNoteDivision,
    pub spread_ms: f32,
    pub routing_mode: DelayRoutingMode,
    pub feedback: f32,
    pub cross_feed: f32,
    pub hpf_hz: f32,
    pub lpf_hz: f32,
    pub drive: f32,
    pub mod_rate_hz: f32,
    pub mod_depth_ms: f32,
    pub channel_participation: Vec<f32>,
    pub dry_db: f32,
    pub wet_db: f32,
    pub mix: f32,
}

impl Default for DelaySettings {
    fn default() -> Self {
        Self {
            time_mode: DelayTimeMode::Ms,
            delay_ms: 360.0,
            bpm: 120.0,
            division: DelayNoteDivision::Quarter,
            link_channels: true,
            secondary_delay_ms: 240.0,
            secondary_division: DelayNoteDivision::EighthDotted,
            spread_ms: 0.0,
            routing_mode: DelayRoutingMode::Parallel,
            feedback: 0.35,
            cross_feed: 0.0,
            hpf_hz: 120.0,
            lpf_hz: 6_500.0,
            drive: 0.0,
            mod_rate_hz: 0.6,
            mod_depth_ms: 0.0,
            channel_participation: Vec::new(),
            dry_db: 0.0,
            wet_db: 0.0,
            mix: 0.35,
        }
    }
}

impl DelaySettings {
    pub fn default_for_fx_return() -> Self {
        Self {
            dry_db: -60.0,
            wet_db: 0.0,
            mix: 1.0,
            ..Self::default()
        }
    }

    pub fn normalize(&mut self) {
        self.delay_ms = if self.delay_ms.is_finite() {
            self.delay_ms.clamp(MIN_DELAY_MS, MAX_DELAY_MS)
        } else {
            360.0
        };
        self.bpm = if self.bpm.is_finite() {
            self.bpm.clamp(20.0, 300.0)
        } else {
            120.0
        };
        self.secondary_delay_ms = if self.secondary_delay_ms.is_finite() {
            self.secondary_delay_ms.clamp(MIN_DELAY_MS, MAX_DELAY_MS)
        } else {
            240.0
        };
        self.spread_ms = if self.spread_ms.is_finite() {
            self.spread_ms.clamp(0.0, 250.0)
        } else {
            0.0
        };
        self.feedback = if self.feedback.is_finite() {
            self.feedback.clamp(0.0, 0.98)
        } else {
            0.35
        };
        self.cross_feed = if self.cross_feed.is_finite() {
            self.cross_feed.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        self.hpf_hz = if self.hpf_hz.is_finite() {
            self.hpf_hz.clamp(20.0, 2_000.0)
        } else {
            120.0
        };
        self.lpf_hz = if self.lpf_hz.is_finite() {
            self.lpf_hz.clamp(200.0, 20_000.0)
        } else {
            6_500.0
        };
        if self.hpf_hz > self.lpf_hz * 0.9 {
            self.hpf_hz = (self.lpf_hz * 0.9).clamp(20.0, 2_000.0);
        }
        self.drive = if self.drive.is_finite() {
            self.drive.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.mod_rate_hz = if self.mod_rate_hz.is_finite() {
            self.mod_rate_hz.clamp(0.05, 8.0)
        } else {
            0.6
        };
        self.mod_depth_ms = if self.mod_depth_ms.is_finite() {
            self.mod_depth_ms.clamp(0.0, 15.0)
        } else {
            0.0
        };
        if self.channel_participation.len() > MAX_SPATIAL_PARTICIPATION_CHANNELS {
            self.channel_participation
                .truncate(MAX_SPATIAL_PARTICIPATION_CHANNELS);
        }
        for p in &mut self.channel_participation {
            *p = if p.is_finite() {
                p.clamp(0.0, 1.0)
            } else {
                1.0
            };
        }
        self.dry_db = if self.dry_db.is_finite() {
            self.dry_db.clamp(-60.0, 12.0)
        } else {
            0.0
        };
        self.wet_db = if self.wet_db.is_finite() {
            self.wet_db.clamp(-60.0, 12.0)
        } else {
            0.0
        };
        self.mix = if self.mix.is_finite() {
            self.mix.clamp(0.0, 1.0)
        } else {
            0.35
        };
    }

    #[inline]
    pub fn effective_primary_ms(&self) -> f32 {
        match self.time_mode {
            DelayTimeMode::Ms => self.delay_ms.clamp(MIN_DELAY_MS, MAX_DELAY_MS),
            DelayTimeMode::BpmSync => {
                let beat_ms = 60_000.0 / self.bpm.clamp(20.0, 300.0);
                (beat_ms * self.division.beats()).clamp(MIN_DELAY_MS, MAX_DELAY_MS)
            }
        }
    }

    #[inline]
    pub fn effective_secondary_ms(&self) -> f32 {
        if self.link_channels {
            return self.effective_primary_ms();
        }
        match self.time_mode {
            DelayTimeMode::Ms => self.secondary_delay_ms.clamp(MIN_DELAY_MS, MAX_DELAY_MS),
            DelayTimeMode::BpmSync => {
                let beat_ms = 60_000.0 / self.bpm.clamp(20.0, 300.0);
                (beat_ms * self.secondary_division.beats()).clamp(MIN_DELAY_MS, MAX_DELAY_MS)
            }
        }
    }

    #[inline]
    pub fn channel_weight(&self, channel_index: usize) -> f32 {
        self.channel_participation
            .get(channel_index)
            .copied()
            .map(|v| {
                if v.is_finite() {
                    v.clamp(0.0, 1.0)
                } else {
                    1.0
                }
            })
            .unwrap_or(1.0)
    }

    #[inline]
    pub fn channel_delay_ms(&self, active_rank: usize, active_total: usize) -> f32 {
        let base = if !self.link_channels && active_rank % 2 == 1 {
            self.effective_secondary_ms()
        } else {
            self.effective_primary_ms()
        };
        let spread = if active_total > 1 && self.spread_ms > 0.0 {
            self.spread_ms * (active_rank as f32 / (active_total - 1) as f32)
        } else {
            0.0
        };
        (base + spread).clamp(MIN_DELAY_MS, MAX_DELAY_MS)
    }
}

pub const MIN_REVERB_DECAY_SECS: f32 = 0.05;
pub const MAX_REVERB_DECAY_SECS: f32 = 25.0;
pub const MAX_REVERB_PRE_DELAY_MS: f32 = 500.0;
pub const MAX_REVERB_DECAY_NODES: usize = 16;
pub const MAX_REVERB_POST_EQ_BANDS: usize = 16;
pub const MIN_DECAY_NODE_Q: f32 = 0.25;
pub const MAX_DECAY_NODE_Q: f32 = 8.0;

fn default_decay_node_q() -> f32 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReverbDecayNode {
    pub id: u64,
    #[serde(default)]
    pub filter_type: EqFilterType,
    pub freq_hz: f32,
    /// RT60 multiplier in `0.25..=4.0` (>1.0 = longer decay, <1.0 = faster damping).
    pub rate: f32,
    #[serde(default = "default_decay_node_q")]
    pub q: f32,
    pub enabled: bool,
}

impl Default for ReverbDecayNode {
    fn default() -> Self {
        Self {
            id: 0,
            filter_type: EqFilterType::Bell,
            freq_hz: 1_000.0,
            rate: 1.0,
            q: 1.0,
            enabled: true,
        }
    }
}

impl ReverbDecayNode {
    pub fn new(id: u64, freq_hz: f32, rate: f32) -> Self {
        Self::with_filter(id, EqFilterType::Bell, freq_hz, rate, 1.0)
    }

    pub fn with_filter(
        id: u64,
        filter_type: EqFilterType,
        freq_hz: f32,
        rate: f32,
        q: f32,
    ) -> Self {
        Self {
            id,
            filter_type,
            freq_hz: if freq_hz.is_finite() {
                freq_hz.clamp(20.0, 20_000.0)
            } else {
                1_000.0
            },
            rate: if rate.is_finite() && filter_type.uses_gain() {
                rate.clamp(0.25, 4.0)
            } else {
                1.0
            },
            q: if q.is_finite() {
                q.clamp(MIN_DECAY_NODE_Q, MAX_DECAY_NODE_Q)
            } else {
                1.0
            },
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReverbSettings {
    pub space: f32,
    pub decay_secs: f32,
    pub brightness: f32,
    pub character: f32,
    pub distance: f32,
    pub pre_delay_ms: f32,
    pub stereo_width: f32,
    pub ducking_amount: f32,
    pub ducking_attack_ms: f32,
    pub ducking_release_ms: f32,
    pub auto_gate_enabled: bool,
    pub auto_gate_threshold_db: f32,
    pub auto_gate_release_ms: f32,
    pub freeze: bool,
    pub decay_nodes: Vec<ReverbDecayNode>,
    pub post_eq: ParametricEqSettings,
    pub channel_participation: Vec<f32>,
    pub dry_db: f32,
    pub wet_db: f32,
    pub mix: f32,
}

impl ReverbSettings {
    pub fn next_decay_node_id(&self) -> u64 {
        self.decay_nodes
            .iter()
            .map(|n| n.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
    }

    pub fn can_decay_node_be_hpf(&self, index: usize) -> bool {
        !self.decay_nodes.is_empty() && index == 0
    }

    pub fn can_decay_node_be_lpf(&self, index: usize) -> bool {
        !self.decay_nodes.is_empty() && index + 1 == self.decay_nodes.len()
    }

    pub fn default_for_fx_return() -> Self {
        Self {
            dry_db: -60.0,
            wet_db: 0.0,
            mix: 1.0,
            ..Self::default()
        }
    }

    pub fn normalize(&mut self) {
        self.space = if self.space.is_finite() {
            self.space.clamp(0.0, 1.0)
        } else {
            0.55
        };
        self.decay_secs = if self.decay_secs.is_finite() {
            self.decay_secs
                .clamp(MIN_REVERB_DECAY_SECS, MAX_REVERB_DECAY_SECS)
        } else {
            2.2
        };
        self.brightness = if self.brightness.is_finite() {
            self.brightness.clamp(-1.0, 1.0)
        } else {
            0.1
        };
        self.character = if self.character.is_finite() {
            self.character.clamp(0.0, 1.0)
        } else {
            0.45
        };
        self.distance = if self.distance.is_finite() {
            self.distance.clamp(0.0, 1.0)
        } else {
            0.55
        };
        self.pre_delay_ms = if self.pre_delay_ms.is_finite() {
            self.pre_delay_ms.clamp(0.0, MAX_REVERB_PRE_DELAY_MS)
        } else {
            18.0
        };
        self.stereo_width = if self.stereo_width.is_finite() {
            self.stereo_width.clamp(0.0, 1.5)
        } else {
            1.0
        };
        self.ducking_amount = if self.ducking_amount.is_finite() {
            self.ducking_amount.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.ducking_attack_ms = if self.ducking_attack_ms.is_finite() {
            self.ducking_attack_ms.clamp(1.0, 100.0)
        } else {
            12.0
        };
        self.ducking_release_ms = if self.ducking_release_ms.is_finite() {
            self.ducking_release_ms.clamp(20.0, 1_500.0)
        } else {
            250.0
        };
        self.auto_gate_threshold_db = if self.auto_gate_threshold_db.is_finite() {
            self.auto_gate_threshold_db.clamp(-80.0, -18.0)
        } else {
            -54.0
        };
        self.auto_gate_release_ms = if self.auto_gate_release_ms.is_finite() {
            self.auto_gate_release_ms.clamp(30.0, 1_500.0)
        } else {
            220.0
        };

        if self.decay_nodes.len() > MAX_REVERB_DECAY_NODES {
            self.decay_nodes.truncate(MAX_REVERB_DECAY_NODES);
        }
        let mut next_node_id = self
            .decay_nodes
            .iter()
            .map(|n| n.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let mut seen_node_ids = Vec::with_capacity(self.decay_nodes.len());
        for node in &mut self.decay_nodes {
            if node.id == 0 || seen_node_ids.contains(&node.id) {
                node.id = next_node_id;
                next_node_id = next_node_id.saturating_add(1);
            }
            seen_node_ids.push(node.id);
            node.freq_hz = if node.freq_hz.is_finite() {
                node.freq_hz.clamp(20.0, 20_000.0)
            } else {
                1_000.0
            };
            node.rate = if node.rate.is_finite() && node.filter_type.uses_gain() {
                node.rate.clamp(0.25, 4.0)
            } else {
                1.0
            };
            node.q = if node.q.is_finite() {
                node.q.clamp(MIN_DECAY_NODE_Q, MAX_DECAY_NODE_Q)
            } else {
                1.0
            };
        }
        self.decay_nodes.sort_by(|a, b| {
            a.freq_hz
                .total_cmp(&b.freq_hz)
                .then_with(|| a.id.cmp(&b.id))
        });
        let node_count = self.decay_nodes.len();
        if node_count >= 2 {
            for (index, node) in self.decay_nodes.iter_mut().enumerate() {
                if (node.filter_type == EqFilterType::Hpf && index != 0)
                    || (node.filter_type == EqFilterType::Lpf && index + 1 != node_count)
                {
                    node.filter_type = EqFilterType::Bell;
                }
                if !node.filter_type.uses_gain() {
                    node.rate = 1.0;
                }
            }
        } else if let Some(only) = self.decay_nodes.first_mut() {
            if !only.filter_type.uses_gain() {
                only.rate = 1.0;
            }
        }

        if self.post_eq.bands.len() > MAX_REVERB_POST_EQ_BANDS {
            self.post_eq.bands.truncate(MAX_REVERB_POST_EQ_BANDS);
        }
        self.post_eq.invert_polarity = false;
        self.post_eq.normalize();

        if self.channel_participation.len() > MAX_SPATIAL_PARTICIPATION_CHANNELS {
            self.channel_participation
                .truncate(MAX_SPATIAL_PARTICIPATION_CHANNELS);
        }
        for p in &mut self.channel_participation {
            *p = if p.is_finite() {
                p.clamp(0.0, 1.0)
            } else {
                1.0
            };
        }
        self.dry_db = if self.dry_db.is_finite() {
            self.dry_db.clamp(-60.0, 12.0)
        } else {
            0.0
        };
        self.wet_db = if self.wet_db.is_finite() {
            self.wet_db.clamp(-60.0, 12.0)
        } else {
            -3.0
        };
        self.mix = if self.mix.is_finite() {
            self.mix.clamp(0.0, 1.0)
        } else {
            0.30
        };
    }

    #[inline]
    pub fn channel_weight(&self, channel_index: usize) -> f32 {
        self.channel_participation
            .get(channel_index)
            .copied()
            .map(|v| {
                if v.is_finite() {
                    v.clamp(0.0, 1.0)
                } else {
                    1.0
                }
            })
            .unwrap_or(1.0)
    }

    /// Evaluates effective RT60 decay multiplier (`0.15..=4.5`) from an arbitrary node slice and brightness tilt without heap allocations.
    pub fn evaluate_decay_multiplier(
        nodes: &[ReverbDecayNode],
        brightness: f32,
        freq_hz: f32,
    ) -> f32 {
        let f = freq_hz.clamp(20.0, 20_000.0);
        let log_f = f.log2();
        let mut log2_sum = 0.0_f32;
        for node in nodes.iter().take(MAX_REVERB_DECAY_NODES) {
            if !node.enabled {
                continue;
            }
            let nf = node.freq_hz.clamp(20.0, 20_000.0);
            let d = log_f - nf.log2();
            let q = node.q.clamp(MIN_DECAY_NODE_Q, MAX_DECAY_NODE_Q);
            let log2_rate = node.rate.clamp(0.25, 4.0).log2();
            let delta = match node.filter_type {
                EqFilterType::Bell => {
                    let width_oct = (1.5 / q).clamp(0.18, 4.5);
                    log2_rate * (-0.5 * (d / width_oct).powi(2)).exp()
                }
                EqFilterType::LowShelf => {
                    let slope = (2.2 * q.sqrt()).clamp(1.0, 7.0);
                    let w = 1.0 / (1.0 + (d * slope).exp());
                    log2_rate * w
                }
                EqFilterType::HighShelf => {
                    let slope = (2.2 * q.sqrt()).clamp(1.0, 7.0);
                    let w = 1.0 / (1.0 + (-d * slope).exp());
                    log2_rate * w
                }
                EqFilterType::Hpf => {
                    let slope = (2.0 * q.sqrt()).clamp(1.2, 6.0);
                    let w = 1.0 / (1.0 + ((d + 0.25) * slope).exp());
                    -2.74 * w
                }
                EqFilterType::Lpf => {
                    let slope = (2.0 * q.sqrt()).clamp(1.2, 6.0);
                    let w = 1.0 / (1.0 + ((-d + 0.25) * slope).exp());
                    -2.74 * w
                }
            };
            log2_sum += delta;
        }
        let node_mul = log2_sum.clamp(-2.8, 2.2).exp2();

        // Brightness tilt around 1 kHz: positive brightens (longer highs, tighter lows).
        let norm_pos = ((f / 1_000.0).log2() / 4.321928).clamp(-1.0, 1.0);
        let tilt = (brightness.clamp(-1.0, 1.0) * norm_pos * 0.55).exp2();
        (node_mul * tilt).clamp(0.15, 4.5)
    }

    /// Evaluates effective RT60 decay multiplier (`0.15..=4.5` with brightness tilt) at `freq_hz`.
    pub fn decay_multiplier_at(&self, freq_hz: f32) -> f32 {
        Self::evaluate_decay_multiplier(&self.decay_nodes, self.brightness, freq_hz)
    }

    pub fn post_eq_magnitude_db_at(&self, freq_hz: f32, sample_rate_hz: f64) -> f32 {
        self.post_eq
            .magnitude_db_at(sample_rate_hz, f64::from(freq_hz))
    }
}

impl Default for ReverbSettings {
    fn default() -> Self {
        Self {
            space: 0.55,
            decay_secs: 2.2,
            brightness: 0.1,
            character: 0.45,
            distance: 0.55,
            pre_delay_ms: 18.0,
            stereo_width: 1.0,
            ducking_amount: 0.0,
            ducking_attack_ms: 12.0,
            ducking_release_ms: 250.0,
            auto_gate_enabled: false,
            auto_gate_threshold_db: -54.0,
            auto_gate_release_ms: 220.0,
            freeze: false,
            decay_nodes: Vec::new(),
            post_eq: ParametricEqSettings::default(),
            channel_participation: Vec::new(),
            dry_db: 0.0,
            wet_db: -3.0,
            mix: 0.30,
        }
    }
}

pub const MAX_SUPPRESSOR_BANDS: usize = 16;
pub const MIN_SUPPRESSOR_BAND_Q: f32 = 0.25;
pub const MAX_SUPPRESSOR_BAND_Q: f32 = 8.0;
pub const MIN_SUPPRESSOR_SENSITIVITY_DB: f32 = -24.0;
pub const MAX_SUPPRESSOR_SENSITIVITY_DB: f32 = 24.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SuppressorMode {
    #[default]
    Soft,
    Hard,
}

impl SuppressorMode {
    pub const ALL: [Self; 2] = [Self::Soft, Self::Hard];

    pub fn label(self) -> &'static str {
        match self {
            Self::Soft => "Soft",
            Self::Hard => "Hard",
        }
    }

    pub fn to_index(self) -> usize {
        match self {
            Self::Soft => 0,
            Self::Hard => 1,
        }
    }

    pub fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Hard,
            _ => Self::Soft,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SuppressorQuality {
    LowLatency,
    #[default]
    Normal,
    High,
    Ultra,
}

impl SuppressorQuality {
    pub const ALL: [Self; 4] = [Self::LowLatency, Self::Normal, Self::High, Self::Ultra];

    pub fn label(self) -> &'static str {
        match self {
            Self::LowLatency => "Low Latency",
            Self::Normal => "Normal",
            Self::High => "High",
            Self::Ultra => "Ultra",
        }
    }

    pub fn fft_size(self) -> usize {
        match self {
            Self::LowLatency => 512,
            Self::Normal => 1024,
            Self::High => 2048,
            Self::Ultra => 4096,
        }
    }

    pub fn to_index(self) -> usize {
        match self {
            Self::LowLatency => 0,
            Self::Normal => 1,
            Self::High => 2,
            Self::Ultra => 3,
        }
    }

    pub fn from_index(index: usize) -> Self {
        match index {
            0 => Self::LowLatency,
            2 => Self::High,
            3 => Self::Ultra,
            _ => Self::Normal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SuppressorLinkMode {
    #[default]
    Linked,
    MidSide,
    PerChannel,
}

impl SuppressorLinkMode {
    pub const ALL: [Self; 3] = [Self::Linked, Self::MidSide, Self::PerChannel];

    pub fn label(self) -> &'static str {
        match self {
            Self::Linked => "Linked",
            Self::MidSide => "Mid/Side",
            Self::PerChannel => "Per-Ch",
        }
    }

    pub fn to_index(self) -> usize {
        match self {
            Self::Linked => 0,
            Self::MidSide => 1,
            Self::PerChannel => 2,
        }
    }

    pub fn from_index(index: usize) -> Self {
        match index {
            1 => Self::MidSide,
            2 => Self::PerChannel,
            _ => Self::Linked,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SuppressorBand {
    pub id: u64,
    pub filter_type: EqFilterType,
    pub freq_hz: f32,
    pub sensitivity_db: f32,
    pub q: f32,
    pub enabled: bool,
}

impl Default for SuppressorBand {
    fn default() -> Self {
        Self {
            id: 1,
            filter_type: EqFilterType::Bell,
            freq_hz: 2_500.0,
            sensitivity_db: 6.0,
            q: 1.0,
            enabled: true,
        }
    }
}

impl SuppressorBand {
    pub fn new(
        id: u64,
        filter_type: EqFilterType,
        freq_hz: f32,
        sensitivity_db: f32,
        q: f32,
    ) -> Self {
        Self {
            id,
            filter_type,
            freq_hz: if freq_hz.is_finite() {
                freq_hz.clamp(20.0, 20_000.0)
            } else {
                2_500.0
            },
            sensitivity_db: if sensitivity_db.is_finite() && filter_type.uses_gain() {
                sensitivity_db.clamp(MIN_SUPPRESSOR_SENSITIVITY_DB, MAX_SUPPRESSOR_SENSITIVITY_DB)
            } else {
                0.0
            },
            q: if q.is_finite() {
                q.clamp(MIN_SUPPRESSOR_BAND_Q, MAX_SUPPRESSOR_BAND_Q)
            } else {
                1.0
            },
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ResonanceSuppressorSettings {
    pub mode: SuppressorMode,
    pub quality: SuppressorQuality,
    pub oversampling: LimOversampling,
    pub depth: f32,
    pub sharpness: f32,
    pub selectivity: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub link_mode: SuppressorLinkMode,
    pub ms_balance: f32,
    pub delta: bool,
    pub trim_db: f32,
    pub mix: f32,
    pub bands: Vec<SuppressorBand>,
    pub channel_participation: Vec<f32>,
}

impl ResonanceSuppressorSettings {
    pub fn next_band_id(&self) -> u64 {
        self.bands
            .iter()
            .map(|b| b.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
    }

    pub fn can_band_be_hpf(&self, index: usize) -> bool {
        !self.bands.is_empty() && index == 0
    }

    pub fn can_band_be_lpf(&self, index: usize) -> bool {
        !self.bands.is_empty() && index + 1 == self.bands.len()
    }

    #[inline]
    pub fn channel_weight(&self, channel_index: usize) -> f32 {
        self.channel_participation
            .get(channel_index)
            .copied()
            .map(|v| {
                if v.is_finite() {
                    v.clamp(0.0, 1.0)
                } else {
                    1.0
                }
            })
            .unwrap_or(1.0)
    }

    pub fn normalize(&mut self) {
        self.depth = if self.depth.is_finite() {
            self.depth.clamp(0.0, 10.0)
        } else {
            3.5
        };
        self.sharpness = if self.sharpness.is_finite() {
            self.sharpness.clamp(0.0, 10.0)
        } else {
            4.0
        };
        self.selectivity = if self.selectivity.is_finite() {
            self.selectivity.clamp(0.0, 10.0)
        } else {
            4.5
        };
        self.attack_ms = if self.attack_ms.is_finite() {
            self.attack_ms.clamp(0.1, 200.0)
        } else {
            5.0
        };
        self.release_ms = if self.release_ms.is_finite() {
            self.release_ms.clamp(5.0, 1_000.0)
        } else {
            80.0
        };
        self.ms_balance = if self.ms_balance.is_finite() {
            self.ms_balance.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        self.trim_db = if self.trim_db.is_finite() {
            self.trim_db.clamp(-24.0, 24.0)
        } else {
            0.0
        };
        self.mix = if self.mix.is_finite() {
            self.mix.clamp(0.0, 1.0)
        } else {
            1.0
        };

        if self.bands.len() > MAX_SUPPRESSOR_BANDS {
            self.bands.truncate(MAX_SUPPRESSOR_BANDS);
        }
        let mut next_band_id = self
            .bands
            .iter()
            .map(|b| b.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let mut seen_ids = Vec::with_capacity(self.bands.len());
        for band in &mut self.bands {
            if band.id == 0 || seen_ids.contains(&band.id) {
                band.id = next_band_id;
                next_band_id = next_band_id.saturating_add(1);
            }
            seen_ids.push(band.id);
            band.freq_hz = if band.freq_hz.is_finite() {
                band.freq_hz.clamp(20.0, 20_000.0)
            } else {
                2_500.0
            };
            band.sensitivity_db = if band.sensitivity_db.is_finite() && band.filter_type.uses_gain()
            {
                band.sensitivity_db
                    .clamp(MIN_SUPPRESSOR_SENSITIVITY_DB, MAX_SUPPRESSOR_SENSITIVITY_DB)
            } else {
                0.0
            };
            band.q = if band.q.is_finite() {
                band.q.clamp(MIN_SUPPRESSOR_BAND_Q, MAX_SUPPRESSOR_BAND_Q)
            } else {
                1.0
            };
        }
        self.bands.sort_by(|a, b| {
            a.freq_hz
                .total_cmp(&b.freq_hz)
                .then_with(|| a.id.cmp(&b.id))
        });
        let band_count = self.bands.len();
        if band_count >= 2 {
            for (index, band) in self.bands.iter_mut().enumerate() {
                if (band.filter_type == EqFilterType::Hpf && index != 0)
                    || (band.filter_type == EqFilterType::Lpf && index + 1 != band_count)
                {
                    band.filter_type = EqFilterType::Bell;
                }
                if !band.filter_type.uses_gain() {
                    band.sensitivity_db = 0.0;
                }
            }
        } else if let Some(only) = self.bands.first_mut() {
            if !only.filter_type.uses_gain() {
                only.sensitivity_db = 0.0;
            }
        }

        if self.channel_participation.len() > MAX_SPATIAL_PARTICIPATION_CHANNELS {
            self.channel_participation
                .truncate(MAX_SPATIAL_PARTICIPATION_CHANNELS);
        }
        for weight in &mut self.channel_participation {
            *weight = if weight.is_finite() {
                weight.clamp(0.0, 1.0)
            } else {
                1.0
            };
        }
    }

    /// Evaluates weighting curve sensitivity in dB (`-48..+24 dB`) at `freq_hz` without heap allocations.
    pub fn evaluate_weighting_db(bands: &[SuppressorBand], freq_hz: f32) -> f32 {
        let f = freq_hz.clamp(20.0, 20_000.0);
        let log_f = f.log2();
        let mut sum_db = 0.0_f32;
        for band in bands.iter().take(MAX_SUPPRESSOR_BANDS) {
            if !band.enabled {
                continue;
            }
            let bf = band.freq_hz.clamp(20.0, 20_000.0);
            let d = log_f - bf.log2();
            let q = band.q.clamp(MIN_SUPPRESSOR_BAND_Q, MAX_SUPPRESSOR_BAND_Q);
            let sens = band
                .sensitivity_db
                .clamp(MIN_SUPPRESSOR_SENSITIVITY_DB, MAX_SUPPRESSOR_SENSITIVITY_DB);
            let delta = match band.filter_type {
                EqFilterType::Bell => {
                    let width_oct = (1.5 / q).clamp(0.18, 4.5);
                    sens * (-0.5 * (d / width_oct).powi(2)).exp()
                }
                EqFilterType::LowShelf => {
                    let slope = (2.2 * q.sqrt()).clamp(1.0, 7.0);
                    let w = 1.0 / (1.0 + (d * slope).exp());
                    sens * w
                }
                EqFilterType::HighShelf => {
                    let slope = (2.2 * q.sqrt()).clamp(1.0, 7.0);
                    let w = 1.0 / (1.0 + (-d * slope).exp());
                    sens * w
                }
                EqFilterType::Hpf => {
                    // Low Cut rolls sensitivity smoothly down to -48 dB below cutoff.
                    let slope = (2.4 * q.sqrt()).clamp(1.4, 7.5);
                    let w = 1.0 / (1.0 + ((d + 0.15) * slope).exp());
                    -48.0 * w
                }
                EqFilterType::Lpf => {
                    // High Cut rolls sensitivity smoothly down to -48 dB above cutoff.
                    let slope = (2.4 * q.sqrt()).clamp(1.4, 7.5);
                    let w = 1.0 / (1.0 + ((-d + 0.15) * slope).exp());
                    -48.0 * w
                }
            };
            sum_db += delta;
        }
        sum_db.clamp(-48.0, 24.0)
    }

    #[inline]
    pub fn weighting_db_at(&self, freq_hz: f32) -> f32 {
        Self::evaluate_weighting_db(&self.bands, freq_hz)
    }

    /// Converts weighting dB into linear sensitivity multiplier (`0.0..=16.0`), cutting off cleanly near -47 dB.
    #[inline]
    pub fn evaluate_weighting_gain(bands: &[SuppressorBand], freq_hz: f32) -> f32 {
        let db = Self::evaluate_weighting_db(bands, freq_hz);
        if db <= -47.0 {
            0.0
        } else {
            10.0_f32.powf(db / 20.0)
        }
    }
}

impl Default for ResonanceSuppressorSettings {
    fn default() -> Self {
        Self {
            mode: SuppressorMode::Soft,
            quality: SuppressorQuality::Normal,
            oversampling: LimOversampling::Off,
            depth: 3.5,
            sharpness: 4.0,
            selectivity: 4.5,
            attack_ms: 5.0,
            release_ms: 80.0,
            link_mode: SuppressorLinkMode::Linked,
            ms_balance: 0.0,
            delta: false,
            trim_db: 0.0,
            mix: 1.0,
            bands: Vec::new(),
            channel_participation: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CueInsertEffect {
    ParametricEq(ParametricEqSettings),
    Compressor(CompressorSettings),
    Limiter(LimiterSettings),
    Delay(DelaySettings),
    Reverb(ReverbSettings),
    ResonanceSuppressor(ResonanceSuppressorSettings),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CueInsertSlot {
    pub id: u64,
    #[serde(default)]
    pub bypass: bool,
    pub effect: CueInsertEffect,
}

impl CueInsertSlot {
    pub fn label(&self) -> &'static str {
        match &self.effect {
            CueInsertEffect::ParametricEq(_) => "Parametric EQ",
            CueInsertEffect::Compressor(_) => "Compressor",
            CueInsertEffect::Limiter(_) => "Limiter",
            CueInsertEffect::Delay(_) => "Delay",
            CueInsertEffect::Reverb(_) => "Reverb",
            CueInsertEffect::ResonanceSuppressor(_) => "Resonance Suppressor",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cue {
    pub id: Uuid,
    pub number: String,
    pub name: String,
    pub color: CueColor,
    pub notes: String,
    pub armed: bool,
    pub cue_type: CueType,
    pub pre_wait_secs: f64,
    pub post_wait_secs: f64,
    pub continue_mode: ContinueMode,
    #[serde(skip)]
    pub state: CueState,
    #[serde(skip)]
    pub position_secs: f64,
    #[serde(skip)]
    pub loop_repeats_remaining: Option<i32>,
    /// Runtime-only wait clock. A future start time supports Fade duration + post-wait.
    #[serde(skip)]
    pub wait_phase: WaitPhase,
    #[serde(skip)]
    pub wait_started_at: Option<Instant>,
    #[serde(skip)]
    pub wait_paused_at: Option<Instant>,
    #[serde(skip)]
    pub wait_duration_secs: f64,
    #[serde(skip)]
    pub paused_from_waiting: bool,
    pub file_path: PathBuf,
    #[serde(default)]
    pub audio_channels: usize,
    pub volume: f32,
    /// Playback speed, pitch shift and their independent automation curves.
    #[serde(default)]
    pub time_pitch: TimePitchSettings,
    /// Per-Audio-Cue serial Insert chain (empty on legacy cues and Groups).
    #[serde(default)]
    pub inserts: Vec<CueInsertSlot>,
    /// Sends targeting project FX Return buses (used by Audio Cues and Groups).
    #[serde(default)]
    pub sends: Vec<crate::cue::CueSendSlot>,
    /// Per-cue volume envelope as [absolute source time in seconds, linear gain 0..1].
    #[serde(default)]
    pub volume_automation_enabled: bool,
    #[serde(default)]
    pub volume_automation: Vec<[f64; 2]>,
    pub fade_in_secs: f64,
    pub fade_out_secs: f64,
    pub fade_curve: FadeCurve,
    #[serde(default = "default_custom_fade_points")]
    pub custom_fade_points: Vec<[f32; 2]>,
    pub start_secs: f64,
    #[serde(default)]
    pub end_secs: Option<f64>,
    pub loop_region: LoopRegion,
    pub io: IoRouting,
    pub midi_trigger: Option<MidiTrigger>,
    #[serde(default)]
    pub hotkey: Option<String>,
    /// Daily trigger in the computer's local 24-hour clock (HH:MM:SS).
    #[serde(default)]
    pub time_trigger_enabled: bool,
    #[serde(default = "default_time_trigger_time")]
    pub time_trigger_time: String,
    #[serde(skip_serializing, skip_deserializing, default = "empty_waveform")]
    pub waveform: Arc<[f32]>,
    #[serde(skip)]
    pub duration_secs: f64,
}

impl Cue {
    pub fn new_audio(file_path: PathBuf) -> Self {
        let name = file_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled")
            .to_string();
        Self {
            id: Uuid::new_v4(),
            number: String::new(),
            name,
            color: CueColor::None,
            notes: String::new(),
            armed: true,
            cue_type: CueType::Audio,
            pre_wait_secs: 0.0,
            post_wait_secs: 0.0,
            continue_mode: ContinueMode::Nothing,
            state: CueState::Stopped,
            position_secs: 0.0,
            loop_repeats_remaining: None,
            wait_phase: WaitPhase::None,
            wait_started_at: None,
            wait_paused_at: None,
            wait_duration_secs: 0.0,
            paused_from_waiting: false,
            file_path,
            audio_channels: 2,
            volume: 1.0,
            time_pitch: TimePitchSettings::default(),
            inserts: Vec::new(),
            sends: Vec::new(),
            volume_automation_enabled: false,
            volume_automation: Vec::new(),
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
            fade_curve: FadeCurve::Linear,
            custom_fade_points: default_custom_fade_points(),
            start_secs: 0.0,
            end_secs: None,
            loop_region: LoopRegion::default(),
            io: IoRouting::default(),
            midi_trigger: None,
            hotkey: None,
            time_trigger_enabled: false,
            time_trigger_time: default_time_trigger_time(),
            waveform: empty_waveform(),
            duration_secs: 0.0,
        }
    }

    pub fn new_typed(cue_type: CueType) -> Self {
        let name = cue_type.label().to_string();
        Self {
            id: Uuid::new_v4(),
            number: String::new(),
            name,
            color: CueColor::None,
            notes: String::new(),
            armed: true,
            cue_type,
            pre_wait_secs: 0.0,
            post_wait_secs: 0.0,
            continue_mode: ContinueMode::Nothing,
            state: CueState::Stopped,
            position_secs: 0.0,
            loop_repeats_remaining: None,
            wait_phase: WaitPhase::None,
            wait_started_at: None,
            wait_paused_at: None,
            wait_duration_secs: 0.0,
            paused_from_waiting: false,
            file_path: PathBuf::new(),
            audio_channels: 0,
            volume: 1.0,
            time_pitch: TimePitchSettings::default(),
            inserts: Vec::new(),
            sends: Vec::new(),
            volume_automation_enabled: false,
            volume_automation: Vec::new(),
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
            fade_curve: FadeCurve::Linear,
            custom_fade_points: default_custom_fade_points(),
            start_secs: 0.0,
            end_secs: None,
            loop_region: LoopRegion::default(),
            io: IoRouting::default(),
            midi_trigger: None,
            hotkey: None,
            time_trigger_enabled: false,
            time_trigger_time: default_time_trigger_time(),
            waveform: empty_waveform(),
            duration_secs: 0.0,
        }
    }

    pub fn clear_wait_runtime(&mut self) {
        self.wait_phase = WaitPhase::None;
        self.wait_started_at = None;
        self.wait_paused_at = None;
        self.wait_duration_secs = 0.0;
        self.paused_from_waiting = false;
    }

    pub fn is_active(&self) -> bool {
        self.state.is_active()
    }

    pub fn effective_end_secs(&self) -> f64 {
        self.end_secs
            .unwrap_or(self.duration_secs)
            .min(self.duration_secs)
            .max(self.start_secs)
    }

    pub fn effective_duration(&self) -> f64 {
        match &self.cue_type {
            CueType::Audio => (self.effective_end_secs() - self.start_secs).max(0.0),
            CueType::Fade { duration_secs, .. } => *duration_secs,
            CueType::Comment { .. } => 0.0,
            _ => self.duration_secs,
        }
    }

    /// Maximum Playback Fade duration for this Cue, based only on its own
    /// Start/End span. Loop regions do not shorten the Cue-level envelopes.
    pub fn playback_fade_duration_limit_secs(&self) -> f64 {
        let duration = if self.duration_secs.is_finite() && self.duration_secs > 0.0 {
            self.duration_secs
        } else {
            0.0
        };
        let explicit_end = self.end_secs.filter(|end| end.is_finite() && *end > 0.0);
        let media_end = if duration > 0.0 {
            duration
        } else {
            explicit_end.unwrap_or(0.0)
        };
        let effective_end = explicit_end.unwrap_or(media_end).min(media_end).max(0.0);
        let start = if self.start_secs.is_finite() {
            self.start_secs.max(0.0)
        } else {
            0.0
        };

        if effective_end > 0.0 {
            (effective_end - start).max(0.0)
        } else {
            // Retain the existing fallback while media duration is unknown.
            60.0
        }
    }

    /// Progress range used by the Cue List Duration bar.
    ///
    /// Start Point and End Point take precedence when they coincide with a
    /// Loop boundary. A Start Point strictly inside the Loop displays from
    /// Loop Start; an End Point strictly inside the Loop shortens the range
    /// only while the final finite pass is being rendered.
    fn duration_progress_range(&self) -> (f64, f64) {
        let cue_start = if self.start_secs.is_finite() {
            self.start_secs.max(0.0)
        } else {
            0.0
        };
        let cue_end = self.effective_end_secs();

        if !self.loop_region.enabled {
            return (cue_start, cue_end);
        }

        let loop_start = self.loop_region.start_secs;
        let loop_end = self.loop_region.end_secs;
        let loop_has_repeats = self.loop_region.count == -1 || self.loop_region.count > 1;
        if !loop_has_repeats
            || !loop_start.is_finite()
            || !loop_end.is_finite()
            || loop_start < 0.0
            || loop_end <= loop_start
            || loop_end <= cue_start
            || loop_start >= cue_end
        {
            return (cue_start, cue_end);
        }

        // Boundaries are exclusive: a point exactly on Loop Start/End is
        // still the authoritative Cue Start/End Point.
        let start_inside_loop = cue_start > loop_start && cue_start < loop_end;
        let end_inside_loop = cue_end > loop_start && cue_end < loop_end;
        let range_start = if start_inside_loop {
            loop_start
        } else {
            cue_start
        };

        let playback_inside_loop =
            self.position_secs >= loop_start && self.position_secs < loop_end;
        let final_pass_ends_inside_loop =
            end_inside_loop && playback_inside_loop && self.loop_repeats_remaining == Some(0);
        let range_end = if end_inside_loop && !final_pass_ends_inside_loop {
            loop_end
        } else {
            cue_end
        };

        (range_start, range_end)
    }

    pub fn progress(&self) -> f32 {
        let (range_start, range_end) = self.duration_progress_range();
        let span = (range_end - range_start).max(0.001);
        if range_end <= 0.0 {
            0.0
        } else {
            ((self.position_secs - range_start) / span).clamp(0.0, 1.0) as f32
        }
    }

    pub fn remaining_secs(&self) -> f64 {
        (self.effective_end_secs() - self.position_secs).max(0.0)
    }
}

#[cfg(test)]
mod fade_status_tests {
    use super::*;

    fn assert_duration_progress_range(cue: &Cue, expected_start: f64, expected_end: f64) {
        let (actual_start, actual_end) = cue.duration_progress_range();
        assert!((actual_start - expected_start).abs() < 1.0e-9);
        assert!((actual_end - expected_end).abs() < 1.0e-9);
    }

    #[test]
    fn clear_wait_runtime_resets_wait_clock() {
        let mut cue = Cue::new_typed(CueType::Midi {
            channel: 1,
            message: MidiMessageKind::ProgramChange { program: 1 },
            raw_hex: String::new(),
        });
        cue.wait_phase = WaitPhase::Post;
        cue.wait_started_at = Some(Instant::now());
        cue.wait_duration_secs = 3.0;

        cue.clear_wait_runtime();

        assert_eq!(cue.wait_phase, WaitPhase::None);
        assert!(cue.wait_started_at.is_none());
        assert_eq!(cue.wait_duration_secs, 0.0);
    }

    #[test]
    fn runtime_loop_counter_is_not_serialized_into_project_cues() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.loop_repeats_remaining = Some(3);

        let serialized = serde_json::to_string(&cue).expect("cue serializes");
        assert!(!serialized.contains("loop_repeats_remaining"));

        let restored: Cue = serde_json::from_str(&serialized).expect("cue deserializes");
        assert_eq!(restored.loop_repeats_remaining, None);
    }

    #[test]
    fn legacy_control_targets_with_null_id_migrate_to_none_not_all_active() {
        let pause: CueType = serde_json::from_str(r#"{"Pause":{"target_id":null}}"#)
            .expect("legacy Pause cue deserializes");
        assert_eq!(
            pause,
            CueType::Pause {
                target_id: None,
                all_active: false,
            }
        );

        let stop: CueType = serde_json::from_str(r#"{"Stop":{"target_id":null}}"#)
            .expect("legacy Stop cue deserializes");
        assert_eq!(
            stop,
            CueType::Stop {
                target_id: None,
                all_active: false,
            }
        );

        let all_active: CueType =
            serde_json::from_str(r#"{"Pause":{"target_id":null,"all_active":true}}"#)
                .expect("explicit All Active target deserializes");
        assert_eq!(
            all_active,
            CueType::Pause {
                target_id: None,
                all_active: true,
            }
        );

        let mut legacy_fade = serde_json::to_value(CueType::Fade {
            target_id: None,
            all_active: false,
            fade_in: true,
            duration_secs: 3.0,
            stop_on_finish: false,
            target_volume: None,
            fade_curve: FadeCurve::Linear,
            custom_fade_points: Vec::new(),
        })
        .expect("Fade cue serializes");
        assert!(legacy_fade["Fade"]
            .as_object_mut()
            .expect("Fade is represented as an object")
            .remove("all_active")
            .is_some());
        let restored_fade: CueType = serde_json::from_value(legacy_fade)
            .expect("legacy Fade cue deserializes without All Active field");
        assert_eq!(
            restored_fade,
            CueType::Fade {
                target_id: None,
                all_active: false,
                fade_in: true,
                duration_secs: 3.0,
                stop_on_finish: false,
                target_volume: None,
                fade_curve: FadeCurve::Linear,
                custom_fade_points: Vec::new(),
            }
        );
    }

    #[test]
    fn comment_cue_is_a_zero_duration_passive_marker() {
        let cue = Cue::new_typed(CueType::Comment {
            text: "Stand by for blackout".to_string(),
        });

        assert_eq!(cue.cue_type.label(), "Comment");
        assert_eq!(cue.cue_type.icon(), "comment");
        assert_eq!(cue.effective_duration(), 0.0);
        assert_eq!(cue.continue_mode, ContinueMode::Nothing);
    }

    #[test]
    fn playback_fade_duration_limit_uses_media_duration_without_loop() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.duration_secs = 20.0;
        cue.start_secs = 3.0;

        assert!((cue.playback_fade_duration_limit_secs() - 17.0).abs() < 0.0001);
    }

    #[test]
    fn playback_fade_duration_limit_ignores_loop_region() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.duration_secs = 20.0;
        cue.loop_region = LoopRegion {
            enabled: true,
            start_secs: 5.0,
            end_secs: 20.0,
            count: -1,
        };

        assert!((cue.playback_fade_duration_limit_secs() - 20.0).abs() < 0.0001);
    }

    #[test]
    fn playback_fade_duration_limit_respects_cue_span_with_loop_enabled() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.duration_secs = 20.0;
        cue.start_secs = 12.0;
        cue.loop_region = LoopRegion {
            enabled: true,
            start_secs: 5.0,
            end_secs: 20.0,
            count: 3,
        };

        assert!((cue.playback_fade_duration_limit_secs() - 8.0).abs() < 0.0001);
    }

    #[test]
    fn playback_fade_duration_limit_respects_explicit_cue_end() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.duration_secs = 20.0;
        cue.end_secs = Some(12.0);
        cue.loop_region = LoopRegion {
            enabled: true,
            start_secs: 0.0,
            end_secs: 20.0,
            count: -1,
        };

        assert!((cue.playback_fade_duration_limit_secs() - 12.0).abs() < 0.0001);
    }

    #[test]
    fn playback_fade_duration_limit_falls_back_while_media_duration_is_unknown() {
        let cue = Cue::new_audio(PathBuf::from("audio.wav"));
        assert!((cue.playback_fade_duration_limit_secs() - 60.0).abs() < 0.0001);
    }

    #[test]
    fn duration_progress_uses_loop_range_when_loop_contains_cue_region() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.duration_secs = 40.0;
        cue.start_secs = 10.0;
        cue.end_secs = Some(15.0);
        cue.loop_region.enabled = true;
        cue.loop_region.start_secs = 5.0;
        cue.loop_region.end_secs = 20.0;
        cue.loop_region.count = 3;
        cue.position_secs = 12.5;

        assert_duration_progress_range(&cue, 5.0, 20.0);
        assert!((cue.progress() - 0.5).abs() < 0.001);
    }

    #[test]
    fn duration_progress_keeps_cue_region_when_it_contains_loop_region() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.duration_secs = 40.0;
        cue.start_secs = 5.0;
        cue.end_secs = Some(30.0);
        cue.loop_region.enabled = true;
        cue.loop_region.start_secs = 10.0;
        cue.loop_region.end_secs = 20.0;
        cue.loop_region.count = 3;
        cue.position_secs = 15.0;

        assert_duration_progress_range(&cue, 5.0, 30.0);
        assert!((cue.progress() - 0.4).abs() < 0.001);
    }

    #[test]
    fn duration_progress_keeps_cue_start_before_loop_on_final_shortened_pass() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.duration_secs = 40.0;
        cue.start_secs = 0.0;
        cue.end_secs = Some(12.0);
        cue.loop_region.enabled = true;
        cue.loop_region.start_secs = 5.0;
        cue.loop_region.end_secs = 20.0;
        cue.loop_region.count = 3;
        cue.loop_repeats_remaining = Some(0);
        cue.position_secs = 8.5;

        assert_duration_progress_range(&cue, 0.0, 12.0);
        assert!((cue.progress() - (8.5 / 12.0)).abs() < 0.001);
    }

    #[test]
    fn duration_progress_uses_full_loop_range_before_final_pass() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.duration_secs = 40.0;
        cue.start_secs = 0.0;
        cue.end_secs = Some(12.0);
        cue.loop_region.enabled = true;
        cue.loop_region.start_secs = 5.0;
        cue.loop_region.end_secs = 20.0;
        cue.loop_region.count = 3;
        cue.loop_repeats_remaining = Some(1);
        cue.position_secs = 8.5;

        assert_duration_progress_range(&cue, 0.0, 20.0);
        assert!((cue.progress() - (8.5 / 20.0)).abs() < 0.001);
    }

    #[test]
    fn duration_progress_uses_cue_start_before_loop_for_partial_overlap() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.duration_secs = 40.0;
        cue.start_secs = 0.0;
        cue.end_secs = Some(12.0);
        cue.loop_region.enabled = true;
        cue.loop_region.start_secs = 5.0;
        cue.loop_region.end_secs = 20.0;
        cue.loop_region.count = 3;

        cue.position_secs = 3.0;
        assert_duration_progress_range(&cue, 0.0, 20.0);
        assert!((cue.progress() - 0.15).abs() < 0.001);

        cue.position_secs = 8.0;
        assert_duration_progress_range(&cue, 0.0, 20.0);
        assert!((cue.progress() - 0.4).abs() < 0.001);
    }

    #[test]
    fn duration_progress_starts_at_loop_start_when_cue_start_is_inside_and_end_is_outside() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.duration_secs = 40.0;
        cue.start_secs = 10.0;
        cue.end_secs = Some(25.0);
        cue.loop_region.enabled = true;
        cue.loop_region.start_secs = 5.0;
        cue.loop_region.end_secs = 20.0;
        cue.loop_region.count = 3;
        cue.position_secs = 17.5;

        assert_duration_progress_range(&cue, 5.0, 25.0);
        assert!((cue.progress() - 0.625).abs() < 0.001);
    }

    #[test]
    fn duration_progress_keeps_cue_start_before_loop_until_final_pass_end() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.duration_secs = 40.0;
        cue.start_secs = 2.0;
        cue.end_secs = Some(12.0);
        cue.loop_region.enabled = true;
        cue.loop_region.start_secs = 5.0;
        cue.loop_region.end_secs = 20.0;
        cue.loop_region.count = 3;
        cue.position_secs = 8.5;

        assert_duration_progress_range(&cue, 2.0, 20.0);

        cue.loop_repeats_remaining = Some(0);
        assert_duration_progress_range(&cue, 2.0, 12.0);
    }

    #[test]
    fn duration_progress_uses_loop_start_for_inside_start_on_final_pass() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.duration_secs = 40.0;
        cue.start_secs = 10.0;
        cue.end_secs = Some(12.0);
        cue.loop_region.enabled = true;
        cue.loop_region.start_secs = 5.0;
        cue.loop_region.end_secs = 20.0;
        cue.loop_region.count = 3;
        cue.loop_repeats_remaining = Some(0);
        cue.position_secs = 11.0;

        assert_duration_progress_range(&cue, 5.0, 12.0);
    }

    #[test]
    fn duration_progress_treats_loop_boundaries_as_outside_for_cue_points() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.duration_secs = 40.0;
        cue.start_secs = 20.0;
        cue.end_secs = Some(30.0);
        cue.loop_region.enabled = true;
        cue.loop_region.start_secs = 5.0;
        cue.loop_region.end_secs = 20.0;
        cue.loop_region.count = 3;
        cue.position_secs = 25.0;

        // Start Point at Loop End is outside, so the preceding Loop is ignored.
        assert_duration_progress_range(&cue, 20.0, 30.0);

        cue.start_secs = 5.0;
        cue.end_secs = Some(12.0);
        cue.loop_repeats_remaining = None;
        cue.position_secs = 8.0;
        // Start Point at Loop Start is outside, but has the same displayed origin.
        assert_duration_progress_range(&cue, 5.0, 20.0);

        cue.start_secs = 2.0;
        cue.end_secs = Some(20.0);
        cue.loop_repeats_remaining = Some(0);
        cue.position_secs = 8.0;
        // End Point at Loop End is outside, so it is never shortened.
        assert_duration_progress_range(&cue, 2.0, 20.0);

        cue.end_secs = Some(5.0);
        // End Point at Loop Start is outside and does not activate the Loop.
        assert_duration_progress_range(&cue, 2.0, 5.0);
    }

    #[test]
    fn duration_progress_ignores_loop_region_after_cue_end() {
        let mut cue = Cue::new_audio(PathBuf::from("audio.wav"));
        cue.duration_secs = 40.0;
        cue.start_secs = 2.0;
        cue.end_secs = Some(8.0);
        cue.loop_region.enabled = true;
        cue.loop_region.start_secs = 10.0;
        cue.loop_region.end_secs = 20.0;
        cue.loop_region.count = 3;
        cue.position_secs = 5.0;

        assert_duration_progress_range(&cue, 2.0, 8.0);
        assert!((cue.progress() - 0.5).abs() < 0.001);
    }

    #[test]
    fn fade_status_uses_runtime_elapsed_time() {
        let mut cue = Cue::new_typed(CueType::Fade {
            target_id: None,
            all_active: false,
            fade_in: true,
            duration_secs: 4.0,
            stop_on_finish: false,
            target_volume: None,
            fade_curve: FadeCurve::Linear,
            custom_fade_points: default_custom_fade_points(),
        });
        cue.state = CueState::FadingIn;
        cue.duration_secs = 4.0;
        cue.position_secs = 1.5;

        assert!((cue.progress() - 0.375).abs() < 0.001);
        assert!((cue.remaining_secs() - 2.5).abs() < 0.001);
    }

    #[test]
    fn logical_cue_routes_remain_unchanged_by_other_output_settings() {
        let mut routing = IoRouting::default();
        routing.ensure_channel_routes_with_defaults(2, 6, &[2, 3]);
        assert_eq!(routing.channel_routes[0].output_channels, vec![2]);
        assert_eq!(routing.channel_routes[1].output_channels, vec![3]);
        let original = routing.clone();
        // Logical Output Mapping is an engine setting; the Cue must never
        // receive or apply a native-channel permutation itself.
        let _new_hardware_order = [4, 5, 0, 1, 2, 3];
        assert_eq!(routing, original);
    }

    #[test]
    fn old_native_route_is_upgraded_once_to_logical_slots() {
        let mut routing = IoRouting::default();
        routing.ensure_channel_routes_with_defaults(2, 6, &[4, 5]);
        routing.output_gains_db = vec![0.0, 0.0, 0.0, 0.0, -6.0, -3.0];
        routing.upgrade_native_routes_to_logical(&[4, 5, 0, 1, 2, 3]);
        assert_eq!(routing.channel_routes[0].output_channels, vec![0]);
        assert_eq!(routing.channel_routes[1].output_channels, vec![1]);
        assert_eq!(routing.output_gains_db[0], -6.0);
        assert_eq!(routing.output_gains_db[1], -3.0);
    }

    #[test]
    fn stereo_shared_output_detection_finds_only_common_active_destinations() {
        let left = ChannelRoute {
            active: true,
            master_enabled: true,
            output_channel: 0,
            output_channels: vec![0, 2],
            gain_db: 0.0,
        };
        let right = ChannelRoute {
            active: true,
            master_enabled: true,
            output_channel: 1,
            output_channels: vec![1, 2],
            gain_db: 0.0,
        };
        assert_eq!(shared_stereo_output_destinations(&left, &right), vec![2]);
    }

    #[test]
    fn stereo_shared_output_detection_ignores_inactive_source_routes() {
        let left = ChannelRoute {
            active: true,
            master_enabled: true,
            output_channel: 0,
            output_channels: vec![0],
            gain_db: 0.0,
        };
        let right = ChannelRoute {
            active: false,
            master_enabled: true,
            output_channel: 0,
            output_channels: vec![0],
            gain_db: 0.0,
        };
        assert!(shared_stereo_output_destinations(&left, &right).is_empty());
    }

    #[test]
    fn new_routes_use_device_specific_default_output_indices() {
        let mut routing = IoRouting::default();
        routing.ensure_channel_routes_with_defaults(2, 6, &[4, 5]);

        assert_eq!(routing.channel_routes[0].output_channel, 4);
        assert_eq!(routing.channel_routes[0].output_channels, vec![4]);
        assert_eq!(routing.channel_routes[1].output_channel, 5);
        assert_eq!(routing.channel_routes[1].output_channels, vec![5]);
        assert_eq!(routing.output_gains_db, vec![0.0; 6]);
    }

    #[test]
    fn stereo_routes_outside_selected_endpoint_reset_to_default_stereo_pair() {
        let mut routing = IoRouting::default();
        routing.channel_routes = vec![
            ChannelRoute {
                active: true,
                master_enabled: true,
                output_channel: 4,
                output_channels: vec![4],
                gain_db: -3.0,
            },
            ChannelRoute {
                active: true,
                master_enabled: false,
                output_channel: 5,
                output_channels: vec![5],
                gain_db: -6.0,
            },
        ];

        // The new endpoint only has four outputs; its configured default pair is 2/3.
        routing.ensure_channel_routes_with_defaults(2, 4, &[2, 3]);

        assert_eq!(routing.channel_routes[0].output_channel, 2);
        assert_eq!(routing.channel_routes[0].output_channels, vec![2]);
        assert_eq!(routing.channel_routes[1].output_channel, 3);
        assert_eq!(routing.channel_routes[1].output_channels, vec![3]);

        // Reset destinations only; preserve the Cue's channel controls.
        assert_eq!(routing.channel_routes[0].gain_db, -3.0);
        assert_eq!(routing.channel_routes[1].gain_db, -6.0);
        assert!(routing.channel_routes[0].active);
        assert!(routing.channel_routes[1].active);
        assert!(routing.channel_routes[0].master_enabled);
        assert!(!routing.channel_routes[1].master_enabled);
    }

    #[test]
    fn stereo_route_5_6_switching_to_two_channel_endpoint_uses_left_right_outputs() {
        let mut routing = IoRouting::default();
        routing.channel_routes = vec![
            ChannelRoute {
                active: true,
                master_enabled: true,
                output_channel: 4,
                output_channels: vec![4],
                gain_db: 0.0,
            },
            ChannelRoute {
                active: true,
                master_enabled: true,
                output_channel: 5,
                output_channels: vec![5],
                gain_db: 0.0,
            },
        ];

        routing.ensure_channel_routes_with_defaults(2, 2, &[0, 1]);

        assert_eq!(routing.channel_routes[0].output_channels, vec![0]);
        assert_eq!(routing.channel_routes[1].output_channels, vec![1]);
        assert_ne!(
            routing.channel_routes[0].output_channels,
            routing.channel_routes[1].output_channels
        );
    }

    #[test]
    fn one_invalid_stereo_destination_resets_both_sides_to_default_pair() {
        let mut routing = IoRouting::default();
        routing.channel_routes = vec![
            ChannelRoute {
                active: true,
                master_enabled: true,
                output_channel: 0,
                output_channels: vec![0],
                gain_db: 0.0,
            },
            ChannelRoute {
                active: true,
                master_enabled: true,
                output_channel: 5,
                output_channels: vec![1, 5],
                gain_db: 0.0,
            },
        ];

        routing.ensure_channel_routes_with_defaults(2, 4, &[2, 3]);

        assert_eq!(routing.channel_routes[0].output_channels, vec![2]);
        assert_eq!(routing.channel_routes[1].output_channels, vec![3]);
    }

    #[test]
    fn valid_stereo_routes_are_preserved_when_switching_to_another_endpoint() {
        let mut routing = IoRouting::default();
        routing.channel_routes = vec![
            ChannelRoute {
                active: true,
                master_enabled: true,
                output_channel: 0,
                output_channels: vec![0, 2],
                gain_db: -1.0,
            },
            ChannelRoute {
                active: true,
                master_enabled: true,
                output_channel: 1,
                output_channels: vec![1, 3],
                gain_db: -2.0,
            },
        ];
        let original = routing.channel_routes.clone();

        routing.ensure_channel_routes_with_defaults(2, 4, &[2, 3]);

        assert_eq!(routing.channel_routes, original);
    }

    #[test]
    fn multichannel_routes_are_not_automatically_reduced_to_default_stereo_pair() {
        let mut routing = IoRouting::default();
        routing.channel_routes = (0..6)
            .map(|channel| ChannelRoute {
                active: true,
                master_enabled: true,
                output_channel: channel,
                output_channels: vec![channel],
                gain_db: 0.0,
            })
            .collect();

        routing.ensure_channel_routes_with_defaults(6, 4, &[2, 3]);

        // Multichannel-to-stereo downmix is a separate routing decision.
        // This fallback is intentionally limited to stereo source files.
        assert_eq!(routing.channel_routes[0].output_channels, vec![0]);
        assert_eq!(routing.channel_routes[1].output_channels, vec![1]);
        assert_eq!(routing.channel_routes[2].output_channels, vec![2]);
        assert_eq!(routing.channel_routes[3].output_channels, vec![3]);
    }

    #[test]
    fn mono_endpoint_does_not_claim_to_have_a_default_stereo_pair() {
        let mut routing = IoRouting::default();
        routing.channel_routes = vec![
            ChannelRoute {
                active: true,
                master_enabled: true,
                output_channel: 4,
                output_channels: vec![4],
                gain_db: 0.0,
            },
            ChannelRoute {
                active: true,
                master_enabled: true,
                output_channel: 5,
                output_channels: vec![5],
                gain_db: 0.0,
            },
        ];

        routing.ensure_channel_routes_with_defaults(2, 1, &[0, 0]);

        assert_eq!(routing.channel_routes[0].output_channels, vec![0]);
        assert_eq!(routing.channel_routes[1].output_channels, vec![0]);
    }

    #[test]
    fn per_cue_output_gains_resize_to_the_selected_device_channels() {
        let mut routing = IoRouting::default();
        routing.ensure_channel_routes_with_defaults(2, 4, &[0, 1]);
        routing.output_gains_db[2] = -8.0;
        routing.ensure_channel_routes_with_defaults(2, 6, &[0, 1]);

        assert_eq!(routing.output_gains_db.len(), 6);
        assert_eq!(routing.output_gains_db[2], -8.0);
        assert_eq!(routing.output_gains_db[5], 0.0);
    }

    #[test]
    fn legacy_io_routing_without_backend_deserializes_as_global_backend_route() {
        let routing: IoRouting = serde_json::from_str(
            r#"{
                "output_device":"Focusrite USB",
                "input_device":null,
                "output_channel":0,
                "left_gain_db":0.0,
                "right_gain_db":0.0,
                "left_enabled":true,
                "right_enabled":true,
                "channel_routes":[],
                "output_gains_db":[]
            }"#,
        )
        .expect("legacy I/O routing should deserialize");

        assert_eq!(routing.output_device.as_deref(), Some("Focusrite USB"));
        assert!(routing.output_device_id.is_none());
        assert!(routing.output_backend.is_none());
    }

    #[test]
    fn legacy_route_without_matrix_destinations_migrates_to_its_primary_output() {
        let legacy: ChannelRoute =
            serde_json::from_str(r#"{"active":true,"output_channel":3,"gain_db":0.0}"#)
                .expect("legacy route should deserialize");
        let mut routing = IoRouting::default();
        routing.channel_routes.push(legacy);
        routing.ensure_channel_routes(1, 6);

        assert_eq!(routing.channel_routes[0].output_channels, vec![3]);
    }

    #[test]
    fn custom_fade_curve_is_continuous_at_zero_and_unity_endpoints() {
        let points = vec![[0.2, 0.2], [0.8, 0.8]];
        assert!((FadeCurve::Custom.apply_with_points(0.0, &points) - 0.0).abs() < 0.0001);
        assert!((FadeCurve::Custom.apply_with_points(0.1, &points) - 0.1).abs() < 0.0001);
        assert!((FadeCurve::Custom.apply_with_points(1.0, &points) - 1.0).abs() < 0.0001);
    }

    #[test]
    fn playback_fade_in_uses_the_selected_curve_for_all_curve_types() {
        let points = vec![[0.0, 0.0], [0.3, 0.12], [0.7, 0.88], [1.0, 1.0]];
        let curves = [
            FadeCurve::Linear,
            FadeCurve::SCurve,
            FadeCurve::Logarithmic,
            FadeCurve::Exponential,
            FadeCurve::Custom,
        ];

        for curve in curves {
            assert_eq!(curve.playback_fade_in_gain(0.0, 1.0, &points), 0.0);
            assert_eq!(curve.playback_fade_in_gain(1.0, 1.0, &points), 1.0);
        }
    }

    #[test]
    fn playback_fade_out_uses_remaining_time_to_match_audio_engine() {
        let points = vec![[0.0, 0.0], [0.3, 0.12], [0.7, 0.88], [1.0, 1.0]];
        let curve = FadeCurve::Logarithmic;
        let remaining_secs = 0.75;
        let actual = curve.playback_fade_out_gain(remaining_secs, 1.0, &points);
        let expected = curve.apply_with_points(0.75, &points);
        let vertically_inverted = 1.0 - curve.apply_with_points(0.25, &points);

        assert!((actual - expected).abs() < 0.0001);
        assert!((actual - vertically_inverted).abs() > 0.01);
        assert_eq!(curve.playback_fade_out_gain(1.0, 1.0, &points), 1.0);
        assert_eq!(curve.playback_fade_out_gain(0.0, 1.0, &points), 0.0);
    }

    #[test]
    fn playback_fade_in_samples_match_each_builtin_and_custom_curve() {
        let custom_points = vec![[0.0, 0.0], [0.5, 0.2], [1.0, 1.0]];

        assert!((FadeCurve::Linear.playback_fade_in_gain(0.25, 1.0, &[]) - 0.25).abs() < 0.0001);
        assert!((FadeCurve::SCurve.playback_fade_in_gain(0.25, 1.0, &[]) - 0.15625).abs() < 0.0001);
        assert!(
            (FadeCurve::Exponential.playback_fade_in_gain(0.25, 1.0, &[]) - 0.0625).abs() < 0.0001
        );
        assert!(
            (FadeCurve::Logarithmic.playback_fade_in_gain(0.25, 1.0, &[]) - 3.25_f32.log10()).abs()
                < 0.0001
        );
        assert!(
            (FadeCurve::Custom.playback_fade_in_gain(0.25, 1.0, &custom_points) - 0.1).abs()
                < 0.0001
        );
    }

    #[test]
    fn adding_routes_does_not_overwrite_existing_user_routing() {
        let mut routing = IoRouting::default();
        routing.channel_routes.push(ChannelRoute {
            active: true,
            master_enabled: true,
            output_channel: 1,
            output_channels: vec![1],
            gain_db: -3.0,
        });
        routing.ensure_channel_routes_with_defaults(2, 6, &[4, 5]);

        assert_eq!(routing.channel_routes[0].output_channel, 1);
        assert_eq!(routing.channel_routes[0].gain_db, -3.0);
        assert_eq!(routing.channel_routes[1].output_channel, 5);
    }

    #[test]
    fn legacy_channel_route_defaults_master_enabled() {
        let route: ChannelRoute = serde_json::from_str(
            r#"{"active":true,"output_channel":0,"output_channels":[0],"gain_db":0.0}"#,
        )
        .unwrap();
        assert!(route.master_enabled);
    }

    #[test]
    fn parametric_eq_normalize_enforces_hpf_lpf_only_on_outermost_bands() {
        let mut single = ParametricEqSettings {
            bands: vec![EqBand::new(1, EqFilterType::Hpf, 100.0, 6.0, 0.707)],
            invert_polarity: true,
        };
        single.normalize();
        assert_eq!(single.bands[0].filter_type, EqFilterType::Hpf);
        assert_eq!(single.bands[0].gain_db, 0.0);

        let mut single_lpf = ParametricEqSettings {
            bands: vec![EqBand::new(1, EqFilterType::Lpf, 12_000.0, -3.0, 0.707)],
            invert_polarity: false,
        };
        single_lpf.normalize();
        assert_eq!(single_lpf.bands[0].filter_type, EqFilterType::Lpf);

        let mut multi = ParametricEqSettings {
            bands: vec![
                EqBand::new(1, EqFilterType::Hpf, 80.0, 0.0, 0.707),
                EqBand::new(2, EqFilterType::Hpf, 400.0, 0.0, 1.0),
                EqBand::new(3, EqFilterType::Lpf, 2_000.0, 0.0, 1.0),
                EqBand::new(4, EqFilterType::Lpf, 14_000.0, 0.0, 0.707),
            ],
            invert_polarity: false,
        };
        multi.normalize();
        assert_eq!(multi.bands[0].filter_type, EqFilterType::Hpf);
        assert_eq!(multi.bands[1].filter_type, EqFilterType::Bell);
        assert_eq!(multi.bands[2].filter_type, EqFilterType::Bell);
        assert_eq!(multi.bands[3].filter_type, EqFilterType::Lpf);

        // Moving HPF past the next band demotes it cleanly and keeps invariant.
        multi.bands[0].freq_hz = 600.0;
        multi.normalize();
        assert_eq!(multi.bands[0].freq_hz, 400.0);
        assert_eq!(multi.bands[1].filter_type, EqFilterType::Bell);
    }

    #[test]
    fn cue_without_inserts_deserializes_empty_and_roundtrips_inserts() {
        let legacy_cue = Cue::new_typed(CueType::Audio);
        let mut json_value = serde_json::to_value(&legacy_cue).unwrap();
        json_value.as_object_mut().unwrap().remove("inserts");
        let parsed: Cue = serde_json::from_value(json_value).unwrap();
        assert!(parsed.inserts.is_empty());

        let mut eq = ParametricEqSettings {
            bands: vec![
                EqBand::new(1, EqFilterType::Hpf, 90.0, 0.0, 0.707),
                EqBand::new(2, EqFilterType::Bell, 1_200.0, 4.5, 1.5),
            ],
            invert_polarity: true,
        };
        eq.normalize();
        let mut cue_with_insert = Cue::new_typed(CueType::Audio);
        cue_with_insert.inserts.push(CueInsertSlot {
            id: 1,
            bypass: false,
            effect: CueInsertEffect::ParametricEq(eq),
        });
        let roundtrip: Cue =
            serde_json::from_str(&serde_json::to_string(&cue_with_insert).unwrap()).unwrap();
        assert_eq!(roundtrip.inserts, cue_with_insert.inserts);
    }
}
