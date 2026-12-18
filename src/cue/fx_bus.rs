use crate::cue::{ChannelRoute, CueInsertSlot};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const MAX_LOGICAL_FX_RETURNS: usize = 16;
pub const SEND_MIN_DB: f32 = -60.0;
pub const SEND_MAX_DB: f32 = 12.0;
pub const RETURN_MAX_LINEAR_GAIN: f32 = 4.0;

fn default_true() -> bool {
    true
}

fn default_unity_volume() -> f32 {
    1.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SendTap {
    /// Post-Cue Insert and post-Master, before Cue Volume & Playback/Dynamic Fade.
    PreFader,
    /// Post-Cue Insert, post-Cue Volume, post-Fade, and post-Master.
    #[default]
    PostFader,
}

impl SendTap {
    pub fn label(self) -> &'static str {
        match self {
            Self::PreFader => "Pre",
            Self::PostFader => "Post",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CueSendSlot {
    pub id: u64,
    pub target_return_id: Uuid,
    #[serde(default)]
    pub level_db: f32,
    #[serde(default)]
    pub tap: SendTap,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl CueSendSlot {
    pub fn new(id: u64, target_return_id: Uuid) -> Self {
        Self {
            id,
            target_return_id,
            level_db: -6.0,
            tap: SendTap::PostFader,
            enabled: true,
        }
    }

    pub fn linear_gain(&self) -> f32 {
        if !self.enabled {
            0.0
        } else {
            send_level_db_to_linear(self.level_db)
        }
    }
}

#[inline]
pub fn send_level_db_to_linear(level_db: f32) -> f32 {
    if !level_db.is_finite() || level_db <= SEND_MIN_DB + 0.05 {
        0.0
    } else {
        10.0_f32.powf(level_db.clamp(SEND_MIN_DB, SEND_MAX_DB) / 20.0)
    }
}

pub fn next_cue_send_id(sends: &[CueSendSlot]) -> u64 {
    sends
        .iter()
        .map(|slot| slot.id)
        .max()
        .unwrap_or(0)
        .saturating_add(1)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FxReturnBus {
    pub id: Uuid,
    pub name: String,
    pub inserts: Vec<CueInsertSlot>,
    #[serde(default = "default_unity_volume")]
    pub volume: f32,
    pub muted: bool,
}

impl Default for FxReturnBus {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            name: "FX Return 1".to_string(),
            inserts: Vec::new(),
            volume: 1.0,
            muted: false,
        }
    }
}

impl FxReturnBus {
    pub fn new(name: String) -> Self {
        Self {
            name,
            ..Self::default()
        }
    }

    pub fn sanitized_volume(&self) -> f32 {
        if self.volume.is_finite() {
            self.volume.clamp(0.0, RETURN_MAX_LINEAR_GAIN)
        } else {
            1.0
        }
    }
}

/// Resolves canonical 2-channel `[L, R]` destinations for an FX Return serving
/// Cues whose native routing on the endpoint is `cue_routes`.
///
/// Mono Cues (`cue_routes.len() == 1`) route only the Left stereo bus channel to
/// the Cue's active destinations while leaving Right inactive, so return gain
/// matches the Cue without doubling and never bleeds into output channel 2.
pub fn derive_stereo_return_routes(
    cue_routes: &[ChannelRoute],
    output_channels: usize,
) -> Vec<ChannelRoute> {
    let out_ch = output_channels.max(1);
    let collect_dests = |route: &ChannelRoute, out: &mut Vec<usize>| {
        if !route.active || !route.master_enabled {
            return;
        }
        if route.output_channels.is_empty() {
            if route.output_channel < out_ch {
                out.push(route.output_channel);
            }
        } else {
            for &ch in &route.output_channels {
                if ch < out_ch {
                    out.push(ch);
                }
            }
        }
    };

    if cue_routes.is_empty() {
        let l = 0_usize;
        let r = if out_ch > 1 { 1 } else { 0 };
        return vec![
            ChannelRoute {
                active: true,
                master_enabled: true,
                output_channel: l,
                output_channels: vec![l],
                gain_db: 0.0,
            },
            ChannelRoute {
                active: true,
                master_enabled: true,
                output_channel: r,
                output_channels: vec![r],
                gain_db: 0.0,
            },
        ];
    }

    if cue_routes.len() == 1 {
        let mut dests = Vec::new();
        collect_dests(&cue_routes[0], &mut dests);
        dests.sort_unstable();
        dests.dedup();
        let l_active = !dests.is_empty();
        return vec![
            ChannelRoute {
                active: l_active,
                master_enabled: l_active,
                output_channel: dests.first().copied().unwrap_or(0),
                output_channels: dests,
                gain_db: 0.0,
            },
            ChannelRoute {
                active: false,
                master_enabled: false,
                output_channel: 0,
                output_channels: Vec::new(),
                gain_db: 0.0,
            },
        ];
    }

    let mut left_dests = Vec::new();
    let mut right_dests = Vec::new();
    for (idx, route) in cue_routes.iter().enumerate() {
        if idx % 2 == 0 {
            collect_dests(route, &mut left_dests);
        } else {
            collect_dests(route, &mut right_dests);
        }
    }
    left_dests.sort_unstable();
    left_dests.dedup();
    right_dests.sort_unstable();
    right_dests.dedup();

    let l_active = !left_dests.is_empty();
    let r_active = !right_dests.is_empty();
    vec![
        ChannelRoute {
            active: l_active,
            master_enabled: l_active,
            output_channel: left_dests.first().copied().unwrap_or(0),
            output_channels: left_dests,
            gain_db: 0.0,
        },
        ChannelRoute {
            active: r_active,
            master_enabled: r_active,
            output_channel: right_dests.first().copied().unwrap_or(0),
            output_channels: right_dests,
            gain_db: 0.0,
        },
    ]
}

/// Deterministic 64-bit FNV-1a signature for an FX Return's canonical stereo destinations.
/// Two Cues on the same endpoint with identical derived destinations share one DSP bus.
pub fn fx_route_signature(cue_routes: &[ChannelRoute], output_channels: usize) -> u64 {
    let canonical = derive_stereo_return_routes(cue_routes, output_channels);
    let mut hash: u64 = 0xcbf29ce484222325;
    let feed = |h: &mut u64, byte: u8| {
        *h ^= u64::from(byte);
        *h = h.wrapping_mul(0x100000001b3);
    };
    let feed_usize = |h: &mut u64, v: usize| {
        for b in (v as u64).to_le_bytes() {
            feed(h, b);
        }
    };
    feed_usize(&mut hash, canonical.len());
    for route in &canonical {
        feed(&mut hash, u8::from(route.active && route.master_enabled));
        feed_usize(&mut hash, route.output_channels.len());
        for &dst in &route.output_channels {
            feed_usize(&mut hash, dst);
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_level_db_converts_floor_to_zero_and_unity_to_one() {
        assert_eq!(send_level_db_to_linear(-60.0), 0.0);
        assert_eq!(send_level_db_to_linear(f32::NAN), 0.0);
        assert!((send_level_db_to_linear(0.0) - 1.0).abs() < 1e-6);
        assert!((send_level_db_to_linear(-6.0) - 0.5011872).abs() < 1e-5);
    }

    #[test]
    fn fx_return_bus_round_trips_and_defaults_legacy_json() {
        let bus = FxReturnBus::new("Hall Reverb".to_string());
        let json = serde_json::to_string(&bus).unwrap();
        let parsed: FxReturnBus = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, bus);

        let minimal: FxReturnBus = serde_json::from_str("{}").unwrap();
        assert_eq!(minimal.volume, 1.0);
        assert!(!minimal.muted);
    }

    #[test]
    fn derived_stereo_return_routes_preserve_mono_and_distinguish_output_pairs() {
        let mono_out3 = vec![ChannelRoute {
            active: true,
            master_enabled: true,
            output_channel: 2,
            output_channels: vec![2],
            gain_db: -3.0,
        }];
        let derived_mono = derive_stereo_return_routes(&mono_out3, 8);
        assert_eq!(derived_mono.len(), 2);
        assert!(derived_mono[0].active);
        assert_eq!(derived_mono[0].output_channels, vec![2]);
        assert!(!derived_mono[1].active);
        assert!(derived_mono[1].output_channels.is_empty());

        let pair_1_2 = vec![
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
                output_channel: 1,
                output_channels: vec![1],
                gain_db: 0.0,
            },
        ];
        let pair_3_4 = vec![
            ChannelRoute {
                active: true,
                master_enabled: true,
                output_channel: 2,
                output_channels: vec![2],
                gain_db: 0.0,
            },
            ChannelRoute {
                active: true,
                master_enabled: true,
                output_channel: 3,
                output_channels: vec![3],
                gain_db: 0.0,
            },
        ];
        assert_ne!(
            fx_route_signature(&pair_1_2, 8),
            fx_route_signature(&pair_3_4, 8)
        );
    }

    #[test]
    fn cue_send_slot_defaults_enabled_and_post_fader() {
        let target = Uuid::new_v4();
        let raw = format!(r#"{{"id":1,"target_return_id":"{target}"}}"#);
        let parsed: CueSendSlot = serde_json::from_str(&raw).unwrap();
        assert!(parsed.enabled);
        assert_eq!(parsed.tap, SendTap::PostFader);
        assert_eq!(parsed.level_db, 0.0);
        assert!((parsed.linear_gain() - 1.0).abs() < 1e-6);
    }
}
