//! Lock-free, real-time safe FX Return bus mixing and Cue/Group Send taps.
//!
//! Each output endpoint worker owns one `EndpointReturnSendAccum` (shared
//! lock-free with every Cue source on that endpoint) and one
//! `EndpointReturnProcessor` (running right after dry mix in the endpoint's
//! output callback so FX Return tails continue after source Cues end).

use crate::audio::dsp::control::{normalize_cue_inserts, CueInsertControl, DspRenderOwner};
use crate::audio::dsp::dynamics::{
    DynamicsMeterSnapshot, DynamicsTelemetryTarget, SuppressorSpectrumData,
};
use crate::audio::dsp::rta::{RtaAnalyzer, RtaSpectrumFrame, RtaTap};
use crate::audio::dsp::{
    DspAudioBlock, DspChain, DspFormat, DspProcessSpec, MAX_DSP_LATENCY_FRAMES,
};
use crate::cue::{ChannelRoute, CueInsertSlot, OutputChannelSetting, SendTap};
use crossbeam_channel::{bounded, Receiver, Sender};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use uuid::Uuid;

pub const MAX_FX_RETURNS_PER_ENDPOINT: usize = 64;

#[inline]
fn fx_db_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        1.0
    } else if db <= -60.0 {
        0.0
    } else {
        10.0_f32.powf(db / 20.0)
    }
}

fn default_unity_volume() -> f32 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompiledSend {
    pub return_id: Uuid,
    #[serde(default)]
    pub route_signature: u64,
    pub gain_linear: f32,
    #[serde(default)]
    pub tap: SendTap,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FxReturnRuntimeSpec {
    pub id: Uuid,
    #[serde(default)]
    pub route_signature: u64,
    #[serde(default = "default_unity_volume")]
    pub volume: f32,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub inserts: Vec<CueInsertSlot>,
    #[serde(default)]
    pub channel_routes: Vec<ChannelRoute>,
    #[serde(default)]
    pub output_gains_db: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FxReturnMeterSnapshot {
    pub return_id: Uuid,
    pub peak: f32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ResolvedCueSend {
    pub slot_index: usize,
    pub gain_linear: f32,
    pub tap: SendTap,
}

struct ReturnAccumAtomics {
    active: AtomicBool,
    id_hi: AtomicU64,
    id_lo: AtomicU64,
    route_sig: AtomicU64,
    accum_l: AtomicU32,
    accum_r: AtomicU32,
}

impl ReturnAccumAtomics {
    fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            id_hi: AtomicU64::new(0),
            id_lo: AtomicU64::new(0),
            route_sig: AtomicU64::new(0),
            accum_l: AtomicU32::new(0.0_f32.to_bits()),
            accum_r: AtomicU32::new(0.0_f32.to_bits()),
        }
    }

    #[inline]
    fn matches(&self, id: Uuid, route_signature: u64) -> bool {
        if !self.active.load(Ordering::Acquire) {
            return false;
        }
        let (hi, lo) = id.as_u64_pair();
        self.id_hi.load(Ordering::Relaxed) == hi
            && self.id_lo.load(Ordering::Relaxed) == lo
            && self.route_sig.load(Ordering::Relaxed) == route_signature
    }

    #[inline]
    fn take_stereo(&self) -> [f32; 2] {
        let l = f32::from_bits(self.accum_l.swap(0.0_f32.to_bits(), Ordering::Relaxed));
        let r = f32::from_bits(self.accum_r.swap(0.0_f32.to_bits(), Ordering::Relaxed));
        [
            if l.is_finite() { l } else { 0.0 },
            if r.is_finite() { r } else { 0.0 },
        ]
    }
}

/// Lock-free endpoint accumulator written by Cue render sources and drained by `EndpointReturnProcessor`.
pub struct EndpointReturnSendAccum {
    slots: [ReturnAccumAtomics; MAX_FX_RETURNS_PER_ENDPOINT],
    topology_revision: AtomicU64,
    master_gain_bits: AtomicU32,
}

impl EndpointReturnSendAccum {
    pub fn new() -> Self {
        Self {
            slots: std::array::from_fn(|_| ReturnAccumAtomics::new()),
            topology_revision: AtomicU64::new(0),
            master_gain_bits: AtomicU32::new(1.0_f32.to_bits()),
        }
    }

    pub fn set_master_gain(&self, linear_gain: f32) {
        let gain = if linear_gain.is_finite() {
            linear_gain.clamp(0.0, 2.0)
        } else {
            1.0
        };
        self.master_gain_bits
            .store(gain.to_bits(), Ordering::Release);
    }

    #[inline]
    pub fn master_gain(&self) -> f32 {
        let raw = f32::from_bits(self.master_gain_bits.load(Ordering::Acquire));
        if raw.is_finite() {
            raw.clamp(0.0, 2.0)
        } else {
            1.0
        }
    }

    #[inline]
    pub fn topology_revision(&self) -> u64 {
        self.topology_revision.load(Ordering::Acquire)
    }

    fn set_slot_identity(&self, index: usize, identity: Option<(Uuid, u64)>) {
        let Some(slot) = self.slots.get(index) else {
            return;
        };
        match identity {
            Some((uuid, route_signature)) => {
                let (hi, lo) = uuid.as_u64_pair();
                slot.id_hi.store(hi, Ordering::Relaxed);
                slot.id_lo.store(lo, Ordering::Relaxed);
                slot.route_sig.store(route_signature, Ordering::Relaxed);
                slot.accum_l.store(0.0_f32.to_bits(), Ordering::Relaxed);
                slot.accum_r.store(0.0_f32.to_bits(), Ordering::Relaxed);
                slot.active.store(true, Ordering::Release);
            }
            None => {
                slot.active.store(false, Ordering::Release);
                slot.id_hi.store(0, Ordering::Relaxed);
                slot.id_lo.store(0, Ordering::Relaxed);
                slot.route_sig.store(0, Ordering::Relaxed);
                slot.accum_l.store(0.0_f32.to_bits(), Ordering::Relaxed);
                slot.accum_r.store(0.0_f32.to_bits(), Ordering::Relaxed);
            }
        }
        self.topology_revision.fetch_add(1, Ordering::Release);
    }

    pub fn resolve_sends_into(
        &self,
        sends: &[CompiledSend],
        out: &mut Vec<ResolvedCueSend>,
    ) -> bool {
        out.clear();
        for send in sends {
            if !send.gain_linear.is_finite() || send.gain_linear <= 0.0 {
                continue;
            }
            if let Some(slot_index) = self
                .slots
                .iter()
                .position(|s| s.matches(send.return_id, send.route_signature))
            {
                if out.len() < out.capacity() {
                    out.push(ResolvedCueSend {
                        slot_index,
                        gain_linear: send.gain_linear,
                        tap: send.tap,
                    });
                }
            }
        }
        true
    }

    /// Downmixes one source frame (`frame.len()` channels) into stereo and pushes to matching sends.
    #[inline]
    pub(crate) fn push_source_frame(
        &self,
        resolved: &[ResolvedCueSend],
        frame: &[f32],
        tap_filter: SendTap,
        extra_scale: f32,
    ) {
        if resolved.is_empty() || frame.is_empty() {
            return;
        }
        let scale = if extra_scale.is_finite() {
            extra_scale
        } else {
            0.0
        };
        if scale == 0.0 {
            return;
        }

        let (src_l, src_r) = source_frame_to_stereo(frame);
        let scaled_l = src_l * scale;
        let scaled_r = src_r * scale;

        for send in resolved {
            if send.tap != tap_filter {
                continue;
            }
            if let Some(slot) = self.slots.get(send.slot_index) {
                if slot.active.load(Ordering::Relaxed) {
                    let prev_l = f32::from_bits(slot.accum_l.load(Ordering::Relaxed));
                    let prev_r = f32::from_bits(slot.accum_r.load(Ordering::Relaxed));
                    slot.accum_l.store(
                        (prev_l + scaled_l * send.gain_linear).to_bits(),
                        Ordering::Relaxed,
                    );
                    slot.accum_r.store(
                        (prev_r + scaled_r * send.gain_linear).to_bits(),
                        Ordering::Relaxed,
                    );
                }
            }
        }
    }
}

impl Default for EndpointReturnSendAccum {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn source_frame_to_stereo(frame: &[f32]) -> (f32, f32) {
    match frame.len() {
        0 => (0.0, 0.0),
        1 => (frame[0], frame[0]),
        2 => (frame[0], frame[1]),
        _ => {
            let mut l = frame[0];
            let mut r = frame[1];
            for (idx, &sample) in frame.iter().enumerate().skip(2) {
                if idx % 2 == 0 {
                    l += sample * 0.5;
                } else {
                    r += sample * 0.5;
                }
            }
            (l, r)
        }
    }
}

/// Control-to-render lock-free live Send list updater for an active Cue.
pub struct CueSendsControl {
    tx: Sender<Vec<CompiledSend>>,
    retired_rx: Receiver<Vec<CompiledSend>>,
}

impl CueSendsControl {
    pub fn new(initial: Vec<CompiledSend>) -> (Self, CueSendsReader) {
        let (tx, rx) = bounded::<Vec<CompiledSend>>(16);
        let (retired_tx, retired_rx) = bounded::<Vec<CompiledSend>>(16);
        let control = Self { tx, retired_rx };
        let reader = CueSendsReader {
            rx,
            retired_tx,
            active: initial,
            resolved: Vec::with_capacity(MAX_FX_RETURNS_PER_ENDPOINT * 2),
            last_topology_revision: u64::MAX,
        };
        (control, reader)
    }

    pub fn update(&self, sends: Vec<CompiledSend>) {
        while let Ok(retired) = self.retired_rx.try_recv() {
            drop(retired);
        }
        let _ = self.tx.try_send(sends);
    }
}

pub struct CueSendsReader {
    rx: Receiver<Vec<CompiledSend>>,
    retired_tx: Sender<Vec<CompiledSend>>,
    active: Vec<CompiledSend>,
    resolved: Vec<ResolvedCueSend>,
    last_topology_revision: u64,
}

impl CueSendsReader {
    #[inline]
    pub fn poll_and_resolve(&mut self, accum: &EndpointReturnSendAccum) {
        let mut updated = false;
        while let Ok(next) = self.rx.try_recv() {
            let prev = std::mem::replace(&mut self.active, next);
            let _ = self.retired_tx.try_send(prev);
            updated = true;
        }
        let rev = accum.topology_revision();
        if updated || self.last_topology_revision != rev {
            accum.resolve_sends_into(&self.active, &mut self.resolved);
            self.last_topology_revision = rev;
        }
    }

    #[inline]
    pub fn push_pre_fader(&self, accum: &EndpointReturnSendAccum, frame: &[f32]) {
        if self.resolved.is_empty() {
            return;
        }
        accum.push_source_frame(
            &self.resolved,
            frame,
            SendTap::PreFader,
            accum.master_gain(),
        );
    }

    #[inline]
    pub fn push_post_fader(&self, accum: &EndpointReturnSendAccum, frame: &[f32]) {
        if self.resolved.is_empty() {
            return;
        }
        accum.push_source_frame(&self.resolved, frame, SendTap::PostFader, 1.0);
    }
}

impl Drop for CueSendsReader {
    fn drop(&mut self) {
        let active = std::mem::take(&mut self.active);
        if active.capacity() > 0 {
            let _ = self.retired_tx.try_send(active);
        }
    }
}

struct ReturnSlotInstall {
    slot_index: usize,
    dsp_owner: DspRenderOwner,
    wet_ring: Vec<f32>,
    volume_bits: Arc<AtomicU32>,
    muted: Arc<AtomicBool>,
    flush_requested: Arc<AtomicBool>,
    peak_bits: Arc<AtomicU32>,
    rta_tap: Arc<RtaTap>,
    routes: Arc<RwLock<Vec<ChannelRoute>>>,
    output_gains: Arc<RwLock<Vec<f32>>>,
    route_revision: Arc<AtomicU64>,
}

enum ReturnRenderCmd {
    InstallSlot(Box<ReturnSlotInstall>),
    ClearSlot { slot_index: usize },
}

struct ManagedReturnSlot {
    id: Uuid,
    route_signature: u64,
    dsp_control: CueInsertControl,
    volume_bits: Arc<AtomicU32>,
    muted: Arc<AtomicBool>,
    flush_requested: Arc<AtomicBool>,
    peak_bits: Arc<AtomicU32>,
    rta_tap: Arc<RtaTap>,
    routes: Arc<RwLock<Vec<ChannelRoute>>>,
    output_gains: Arc<RwLock<Vec<f32>>>,
    route_revision: Arc<AtomicU64>,
}

/// Worker control handle for all FX Return buses on one output endpoint.
pub struct EndpointReturnControl {
    output_channels: usize,
    sample_rate: u32,
    accum: Arc<EndpointReturnSendAccum>,
    cmd_tx: Sender<ReturnRenderCmd>,
    slots: [Option<ManagedReturnSlot>; MAX_FX_RETURNS_PER_ENDPOINT],
    active_keys: Vec<(Uuid, u64)>,
    rta_target: Option<Uuid>,
}

impl EndpointReturnControl {
    pub fn new(
        output_channels: usize,
        sample_rate: u32,
        output_settings: Arc<RwLock<Vec<OutputChannelSetting>>>,
        retired_dsp_tx: Option<Sender<DspChain>>,
    ) -> (Self, EndpointReturnProcessor, Arc<EndpointReturnSendAccum>) {
        let output_channels = output_channels.max(1);
        let sample_rate = sample_rate.max(1);
        let accum = Arc::new(EndpointReturnSendAccum::new());
        let (cmd_tx, cmd_rx) = bounded::<ReturnRenderCmd>(128);
        let control = Self {
            output_channels,
            sample_rate,
            accum: accum.clone(),
            cmd_tx,
            slots: std::array::from_fn(|_| None),
            active_keys: Vec::with_capacity(MAX_FX_RETURNS_PER_ENDPOINT),
            rta_target: None,
        };
        let processor = EndpointReturnProcessor {
            output_channels,
            sample_rate,
            accum: accum.clone(),
            cmd_rx,
            output_settings,
            retired_dsp_tx,
            cached_output_settings: vec![CachedOutputSetting::default(); output_channels],
            settings_refresh_countdown: 0,
            slots: std::array::from_fn(|_| None),
            dry_ring: vec![0.0; output_channels * MAX_DSP_LATENCY_FRAMES],
            dry_pos: 0,
        };
        (control, processor, accum)
    }

    pub fn set_master_gain(&self, linear_gain: f32) {
        self.accum.set_master_gain(linear_gain);
    }

    /// Reconciles live endpoint FX Return slots without disturbing untouched return buses' DSP state.
    pub fn configure_returns(&mut self, specs: &[FxReturnRuntimeSpec]) {
        self.active_keys.clear();
        for spec in specs.iter().take(MAX_FX_RETURNS_PER_ENDPOINT) {
            self.active_keys.push((spec.id, spec.route_signature));
        }

        // 1. Remove slots no longer present in `specs`.
        for idx in 0..MAX_FX_RETURNS_PER_ENDPOINT {
            if let Some(slot) = &self.slots[idx] {
                if !self.active_keys.contains(&(slot.id, slot.route_signature)) {
                    self.slots[idx] = None;
                    self.accum.set_slot_identity(idx, None);
                    let _ = self
                        .cmd_tx
                        .send(ReturnRenderCmd::ClearSlot { slot_index: idx });
                }
            }
        }

        // 2. Update existing slots in place or install new ones into free indices.
        for spec in specs.iter().take(MAX_FX_RETURNS_PER_ENDPOINT) {
            let mut normalized_inserts = spec.inserts.clone();
            normalize_cue_inserts(&mut normalized_inserts);

            if let Some(existing_idx) = self.slots.iter().position(|s| {
                s.as_ref().is_some_and(|slot| {
                    slot.id == spec.id && slot.route_signature == spec.route_signature
                })
            }) {
                let slot = self.slots[existing_idx].as_mut().unwrap();
                let vol = if spec.volume.is_finite() {
                    spec.volume.clamp(0.0, 4.0)
                } else {
                    1.0
                };
                slot.volume_bits.store(vol.to_bits(), Ordering::Release);
                slot.muted.store(spec.muted, Ordering::Release);
                slot.dsp_control.apply_inserts(normalized_inserts);
                {
                    let mut routes_guard = slot.routes.write();
                    *routes_guard =
                        sanitize_stereo_routes(&spec.channel_routes, self.output_channels);
                }
                {
                    let mut gains_guard = slot.output_gains.write();
                    *gains_guard = spec
                        .output_gains_db
                        .iter()
                        .take(self.output_channels)
                        .map(|&db| fx_db_to_linear(db))
                        .collect();
                    gains_guard.resize(self.output_channels, 1.0);
                }
                slot.route_revision.fetch_add(1, Ordering::Release);
            } else if let Some(free_idx) = self.slots.iter().position(Option::is_none) {
                let Some(dsp_format) = DspFormat::new(self.sample_rate, 2) else {
                    continue;
                };
                let Some(dsp_spec) = DspProcessSpec::new(dsp_format, 64) else {
                    continue;
                };
                let (dsp_control, dsp_owner) = CueInsertControl::new(dsp_spec, normalized_inserts);
                let vol = if spec.volume.is_finite() {
                    spec.volume.clamp(0.0, 4.0)
                } else {
                    1.0
                };
                let volume_bits = Arc::new(AtomicU32::new(vol.to_bits()));
                let muted = Arc::new(AtomicBool::new(spec.muted));
                let flush_requested = Arc::new(AtomicBool::new(false));
                let peak_bits = Arc::new(AtomicU32::new(0.0_f32.to_bits()));
                let rta_tap = Arc::new(RtaTap::new(self.sample_rate));
                rta_tap.set_enabled(self.rta_target == Some(spec.id));
                let routes = Arc::new(RwLock::new(sanitize_stereo_routes(
                    &spec.channel_routes,
                    self.output_channels,
                )));
                let mut gains_vec: Vec<f32> = spec
                    .output_gains_db
                    .iter()
                    .take(self.output_channels)
                    .map(|&db| fx_db_to_linear(db))
                    .collect();
                gains_vec.resize(self.output_channels, 1.0);
                let output_gains = Arc::new(RwLock::new(gains_vec));
                let route_revision = Arc::new(AtomicU64::new(1));

                self.accum
                    .set_slot_identity(free_idx, Some((spec.id, spec.route_signature)));
                let _ =
                    self.cmd_tx
                        .send(ReturnRenderCmd::InstallSlot(Box::new(ReturnSlotInstall {
                            slot_index: free_idx,
                            dsp_owner,
                            // Allocated here on the control thread so the render
                            // thread never allocates when the slot is installed.
                            wet_ring: vec![0.0; 2 * MAX_DSP_LATENCY_FRAMES],
                            volume_bits: volume_bits.clone(),
                            muted: muted.clone(),
                            flush_requested: flush_requested.clone(),
                            peak_bits: peak_bits.clone(),
                            rta_tap: rta_tap.clone(),
                            routes: routes.clone(),
                            output_gains: output_gains.clone(),
                            route_revision: route_revision.clone(),
                        })));

                self.slots[free_idx] = Some(ManagedReturnSlot {
                    id: spec.id,
                    route_signature: spec.route_signature,
                    dsp_control,
                    volume_bits,
                    muted,
                    flush_requested,
                    peak_bits,
                    rta_tap,
                    routes,
                    output_gains,
                    route_revision,
                });
            }
        }
    }

    pub fn update_mix(&self, return_id: Uuid, volume: f32, muted: bool) {
        let vol = if volume.is_finite() {
            volume.clamp(0.0, 4.0)
        } else {
            1.0
        };
        for slot in self
            .slots
            .iter()
            .flatten()
            .filter(|slot| slot.id == return_id)
        {
            slot.volume_bits.store(vol.to_bits(), Ordering::Release);
            slot.muted.store(muted, Ordering::Release);
        }
    }

    pub fn update_inserts(&mut self, return_id: Uuid, mut inserts: Vec<CueInsertSlot>) {
        normalize_cue_inserts(&mut inserts);
        for slot in self
            .slots
            .iter_mut()
            .flatten()
            .filter(|slot| slot.id == return_id)
        {
            slot.dsp_control.apply_inserts(inserts.clone());
        }
    }

    pub fn flush_return(&self, return_id: Uuid) {
        for slot in self
            .slots
            .iter()
            .flatten()
            .filter(|slot| slot.id == return_id)
        {
            slot.flush_requested.store(true, Ordering::Release);
        }
    }

    pub fn drain_control_receipts(&mut self) {
        for slot in self.slots.iter_mut().flatten() {
            slot.dsp_control.drain_receipts();
        }
    }

    pub fn take_meter_snapshots(&self) -> Vec<FxReturnMeterSnapshot> {
        let mut out: Vec<FxReturnMeterSnapshot> = Vec::new();
        for slot in self.slots.iter().flatten() {
            let raw = f32::from_bits(slot.peak_bits.swap(0.0_f32.to_bits(), Ordering::Relaxed));
            let peak = if raw.is_finite() { raw.max(0.0) } else { 0.0 };
            if let Some(existing) = out.iter_mut().find(|s| s.return_id == slot.id) {
                existing.peak = existing.peak.max(peak);
            } else {
                out.push(FxReturnMeterSnapshot {
                    return_id: slot.id,
                    peak,
                });
            }
        }
        out
    }

    pub fn take_dynamics_meter(&self, bus_id: Uuid, slot_id: u64) -> Option<DynamicsMeterSnapshot> {
        let mut merged: Option<DynamicsMeterSnapshot> = None;
        for slot in self.slots.iter().flatten().filter(|s| s.id == bus_id) {
            if let Some(reading) = slot.dsp_control.take_dynamics_meter(slot_id) {
                let target = DynamicsTelemetryTarget::FxReturn { bus_id, slot_id };
                merged = Some(match merged {
                    None => DynamicsMeterSnapshot {
                        target,
                        gr_db: reading.gr_db,
                        input_peak_db: reading.input_peak_db,
                        output_peak_db: reading.output_peak_db,
                        out_tp_db: reading.out_tp_db,
                        out_lufs_db: reading.out_lufs_db,
                        suppressor_spectrum: reading.suppressor_spectrum,
                    },
                    Some(prev) => DynamicsMeterSnapshot {
                        target,
                        gr_db: prev.gr_db.min(reading.gr_db),
                        input_peak_db: prev.input_peak_db.max(reading.input_peak_db),
                        output_peak_db: prev.output_peak_db.max(reading.output_peak_db),
                        out_tp_db: prev.out_tp_db.max(reading.out_tp_db),
                        out_lufs_db: prev.out_lufs_db.max(reading.out_lufs_db),
                        suppressor_spectrum: SuppressorSpectrumData::merge_max(
                            prev.suppressor_spectrum,
                            reading.suppressor_spectrum,
                        ),
                    },
                });
            }
        }
        merged
    }

    pub fn set_rta_target(&mut self, target_id: Option<Uuid>) {
        self.rta_target = target_id;
        for slot in self.slots.iter().flatten() {
            slot.rta_tap.set_enabled(target_id == Some(slot.id));
        }
    }

    pub fn analyze_rta_target(
        &self,
        analyzer: &mut RtaAnalyzer,
        target_id: Uuid,
    ) -> Option<RtaSpectrumFrame> {
        for slot in self.slots.iter().flatten() {
            if slot.id == target_id && slot.rta_tap.is_enabled() {
                if let Some(frame) = analyzer.analyze_tap(target_id, &slot.rta_tap) {
                    return Some(frame);
                }
            }
        }
        None
    }
}

fn sanitize_stereo_routes(raw: &[ChannelRoute], output_channels: usize) -> Vec<ChannelRoute> {
    if raw.len() == 2 {
        let out_ch = output_channels.max(1);
        return raw
            .iter()
            .map(|r| {
                let mut dests: Vec<usize> = if !r.active || !r.master_enabled {
                    Vec::new()
                } else {
                    r.output_channels
                        .iter()
                        .copied()
                        .filter(|&c| c < out_ch)
                        .collect()
                };
                dests.sort_unstable();
                dests.dedup();
                if dests.is_empty() && r.active && r.master_enabled && r.output_channel < out_ch {
                    dests.push(r.output_channel);
                }
                let active = r.active && r.master_enabled && !dests.is_empty();
                ChannelRoute {
                    active,
                    master_enabled: active,
                    output_channel: dests.first().copied().unwrap_or(0),
                    output_channels: dests,
                    gain_db: if r.gain_db.is_finite() {
                        r.gain_db
                    } else {
                        0.0
                    },
                }
            })
            .collect();
    }
    crate::cue::derive_stereo_return_routes(raw, output_channels)
}

#[derive(Clone, Copy)]
struct CachedOutputSetting {
    active: bool,
    gain_linear: f32,
}

impl Default for CachedOutputSetting {
    fn default() -> Self {
        Self {
            active: true,
            gain_linear: 1.0,
        }
    }
}

#[derive(Clone)]
struct CachedReturnRoute {
    active: bool,
    master_enabled: bool,
    gain_linear: f32,
    destinations: Vec<usize>,
}

struct ReturnRenderSlot {
    dsp_format: DspFormat,
    dsp_owner: DspRenderOwner,
    dsp_poll_countdown: usize,
    volume_bits: Arc<AtomicU32>,
    current_volume: f32,
    gain_step_per_frame: f32,
    muted: Arc<AtomicBool>,
    flush_requested: Arc<AtomicBool>,
    peak_bits: Arc<AtomicU32>,
    rta_tap: Arc<RtaTap>,
    routes: Arc<RwLock<Vec<ChannelRoute>>>,
    output_gains: Arc<RwLock<Vec<f32>>>,
    route_revision: Arc<AtomicU64>,
    last_route_revision: u64,
    cached_routes: [CachedReturnRoute; 2],
    cached_output_gains: Vec<f32>,
    stereo_buf: [f32; 2],
    /// Stereo delay line used to align this return with the endpoint's
    /// latency-compensated dry path.
    wet_ring: Vec<f32>,
    wet_pos: usize,
}

impl ReturnRenderSlot {
    /// Writes one stereo wet frame and returns the copy delayed by `delay` frames.
    #[inline]
    fn push_wet_delay(&mut self, wet: [f32; 2], delay: usize) -> [f32; 2] {
        let write = self.wet_pos * 2;
        self.wet_ring[write] = wet[0];
        self.wet_ring[write + 1] = wet[1];
        let out = if delay == 0 {
            wet
        } else {
            let read_pos = (self.wet_pos + MAX_DSP_LATENCY_FRAMES - delay) % MAX_DSP_LATENCY_FRAMES;
            let read = read_pos * 2;
            [self.wet_ring[read], self.wet_ring[read + 1]]
        };
        self.wet_pos = (self.wet_pos + 1) % MAX_DSP_LATENCY_FRAMES;
        out
    }

    fn refresh_routes_if_needed(&mut self, output_channels: usize) {
        let rev = self.route_revision.load(Ordering::Acquire);
        if rev == self.last_route_revision {
            return;
        }
        let Some(routes_guard) = self.routes.try_read() else {
            return;
        };
        let Some(gains_guard) = self.output_gains.try_read() else {
            return;
        };

        for (src, cached) in self.cached_routes.iter_mut().enumerate() {
            let default_dst = src.min(output_channels - 1);
            if let Some(route) = routes_guard.get(src) {
                cached.active = route.active;
                cached.master_enabled = route.master_enabled;
                cached.gain_linear = fx_db_to_linear(route.gain_db);
                cached.destinations.clear();
                for &dst in &route.output_channels {
                    if dst < output_channels && !cached.destinations.contains(&dst) {
                        cached.destinations.push(dst);
                    }
                }
                if cached.destinations.is_empty() && route.active {
                    cached
                        .destinations
                        .push(route.output_channel.min(output_channels - 1));
                }
            } else {
                cached.active = true;
                cached.master_enabled = true;
                cached.gain_linear = 1.0;
                cached.destinations.clear();
                cached.destinations.push(default_dst);
            }
        }
        for (dst, src) in self
            .cached_output_gains
            .iter_mut()
            .zip(gains_guard.iter().copied())
        {
            *dst = if src.is_finite() { src } else { 1.0 };
        }
        self.last_route_revision = rev;
    }
}

/// Real-time audio-callback processor executing FX Return chains and summing wet signal.
pub struct EndpointReturnProcessor {
    output_channels: usize,
    sample_rate: u32,
    accum: Arc<EndpointReturnSendAccum>,
    cmd_rx: Receiver<ReturnRenderCmd>,
    output_settings: Arc<RwLock<Vec<OutputChannelSetting>>>,
    retired_dsp_tx: Option<Sender<DspChain>>,
    cached_output_settings: Vec<CachedOutputSetting>,
    settings_refresh_countdown: usize,
    slots: [Option<ReturnRenderSlot>; MAX_FX_RETURNS_PER_ENDPOINT],
    /// Endpoint dry-frame history used for FX Return delay compensation.
    dry_ring: Vec<f32>,
    dry_pos: usize,
}

impl EndpointReturnProcessor {
    fn service_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match cmd {
                ReturnRenderCmd::InstallSlot(install) => {
                    let ReturnSlotInstall {
                        slot_index,
                        dsp_owner,
                        wet_ring,
                        volume_bits,
                        muted,
                        flush_requested,
                        peak_bits,
                        rta_tap,
                        routes,
                        output_gains,
                        route_revision,
                    } = *install;
                    if slot_index >= MAX_FX_RETURNS_PER_ENDPOINT {
                        continue;
                    }
                    if let Some(mut old) = self.slots[slot_index].take() {
                        if let Some(chain) = old.dsp_owner.take_active_for_reaper() {
                            if let Some(tx) = &self.retired_dsp_tx {
                                let _ = tx.try_send(chain);
                            }
                        }
                    }
                    let Some(dsp_format) = DspFormat::new(self.sample_rate, 2) else {
                        continue;
                    };
                    let initial_vol = f32::from_bits(volume_bits.load(Ordering::Acquire));
                    let initial_vol = if initial_vol.is_finite() {
                        initial_vol.clamp(0.0, 4.0)
                    } else {
                        1.0
                    };
                    let mut slot = ReturnRenderSlot {
                        dsp_format,
                        dsp_owner,
                        dsp_poll_countdown: 0,
                        volume_bits,
                        current_volume: initial_vol,
                        gain_step_per_frame: 1.0 / (self.sample_rate as f32 * 0.003).max(1.0),
                        muted,
                        flush_requested,
                        peak_bits,
                        rta_tap,
                        routes,
                        output_gains,
                        route_revision,
                        last_route_revision: 0,
                        cached_routes: [
                            CachedReturnRoute {
                                active: true,
                                master_enabled: true,
                                gain_linear: 1.0,
                                destinations: {
                                    let mut v = Vec::with_capacity(self.output_channels);
                                    v.push(0);
                                    v
                                },
                            },
                            CachedReturnRoute {
                                active: true,
                                master_enabled: true,
                                gain_linear: 1.0,
                                destinations: {
                                    let mut v = Vec::with_capacity(self.output_channels);
                                    v.push(if self.output_channels > 1 { 1 } else { 0 });
                                    v
                                },
                            },
                        ],
                        cached_output_gains: vec![1.0; self.output_channels],
                        stereo_buf: [0.0; 2],
                        wet_ring,
                        wet_pos: 0,
                    };
                    slot.refresh_routes_if_needed(self.output_channels);
                    self.slots[slot_index] = Some(slot);
                }
                ReturnRenderCmd::ClearSlot { slot_index } => {
                    if let Some(mut old) = self.slots.get_mut(slot_index).and_then(Option::take) {
                        if let Some(chain) = old.dsp_owner.take_active_for_reaper() {
                            if let Some(tx) = &self.retired_dsp_tx {
                                let _ = tx.try_send(chain);
                            }
                        }
                    }
                }
            }
        }
    }

    #[inline]
    fn refresh_output_settings(&mut self) {
        if self.settings_refresh_countdown > 0 {
            self.settings_refresh_countdown -= 1;
            return;
        }
        self.settings_refresh_countdown = 63;
        if let Some(settings) = self.output_settings.try_read() {
            for (idx, cached) in self.cached_output_settings.iter_mut().enumerate() {
                if let Some(setting) = settings.get(idx) {
                    cached.active = setting.active;
                    cached.gain_linear = fx_db_to_linear(setting.gain_db);
                } else {
                    *cached = CachedOutputSetting::default();
                }
            }
        }
    }

    /// Advances the endpoint dry-delay ring and replaces `output_frame` with its
    /// `latency`-frame delayed copy.
    #[inline]
    fn delay_dry_frame(&mut self, output_frame: &mut [f32], out_ch: usize, latency: usize) {
        let stride = self.output_channels.max(1);
        let write = self.dry_pos * stride;
        self.dry_ring[write..write + out_ch].copy_from_slice(&output_frame[..out_ch]);
        if latency > 0 {
            let read_pos =
                (self.dry_pos + MAX_DSP_LATENCY_FRAMES - latency) % MAX_DSP_LATENCY_FRAMES;
            let read = read_pos * stride;
            output_frame[..out_ch].copy_from_slice(&self.dry_ring[read..read + out_ch]);
        }
        self.dry_pos = (self.dry_pos + 1) % MAX_DSP_LATENCY_FRAMES;
    }

    /// Processes all active FX Return buses for one endpoint frame and sums their outputs into `output_frame`.
    ///
    /// FX Returns are parallel to the dry mix. Any chain that reports latency
    /// (for example the STFT Resonance Suppressor) would otherwise comb-filter
    /// against the undelayed dry signal, so the dry frame is delayed by the
    /// longest active return latency and each return is delayed by the
    /// remainder to match it.
    #[inline]
    pub fn process_output_frame(&mut self, output_frame: &mut [f32]) {
        self.service_commands();
        self.refresh_output_settings();

        let out_ch = self.output_channels.min(output_frame.len());

        // Poll control for every slot first so the latency compensation uses the
        // chain that will actually process this frame.
        let mut max_latency = 0usize;
        for slot in self.slots.iter_mut().flatten() {
            if slot.dsp_poll_countdown == 0 {
                slot.dsp_owner.service_commands_now();
                slot.dsp_poll_countdown = 31;
            } else {
                slot.dsp_poll_countdown -= 1;
            }
            max_latency = max_latency.max(slot.dsp_owner.active_chain_latency_frames());
        }
        let max_latency = max_latency.min(MAX_DSP_LATENCY_FRAMES - 1);
        if out_ch > 0 {
            self.delay_dry_frame(output_frame, out_ch, max_latency);
        }

        for idx in 0..MAX_FX_RETURNS_PER_ENDPOINT {
            let Some(slot) = &mut self.slots[idx] else {
                continue;
            };
            slot.refresh_routes_if_needed(self.output_channels);

            let input = self.accum.slots[idx].take_stereo();
            slot.stereo_buf = input;

            if slot.flush_requested.swap(false, Ordering::AcqRel) {
                slot.dsp_owner.reset_active_state();
                slot.stereo_buf = [0.0; 2];
                slot.wet_ring.fill(0.0);
                slot.wet_pos = 0;
            } else if slot.dsp_owner.has_active_chain()
                && (input[0] != 0.0
                    || input[1] != 0.0
                    || !slot.dsp_owner.is_active_chain_quiescent())
            {
                if let Ok(mut block) = DspAudioBlock::new(&mut slot.stereo_buf, slot.dsp_format) {
                    let _ = slot.dsp_owner.process_active_block(&mut block);
                }
            }
            slot.rta_tap.push_frame(&slot.stereo_buf);

            let target_vol = if slot.muted.load(Ordering::Acquire) {
                0.0
            } else {
                let raw = f32::from_bits(slot.volume_bits.load(Ordering::Acquire));
                if raw.is_finite() {
                    raw.clamp(0.0, 4.0)
                } else {
                    0.0
                }
            };
            let delta = target_vol - slot.current_volume;
            if delta.abs() <= slot.gain_step_per_frame {
                slot.current_volume = target_vol;
            } else {
                slot.current_volume += delta.signum() * slot.gain_step_per_frame;
            }

            let wet_l = slot.stereo_buf[0] * slot.current_volume;
            let wet_r = slot.stereo_buf[1] * slot.current_volume;

            let slot_latency = slot
                .dsp_owner
                .active_chain_latency_frames()
                .min(MAX_DSP_LATENCY_FRAMES - 1);
            let wet_delay = max_latency.saturating_sub(slot_latency);
            let wet_samples = slot.push_wet_delay([wet_l, wet_r], wet_delay);

            // Peak metering and silence skipping must look at the aligned output
            // sample, not the current input frame: a latency-compensated return
            // can emit history while its input is silent.
            if slot.current_volume == 0.0 {
                continue;
            }
            let frame_peak = wet_samples[0].abs().max(wet_samples[1].abs());
            if frame_peak > 0.0 {
                let prev_peak = f32::from_bits(slot.peak_bits.load(Ordering::Relaxed));
                if frame_peak > prev_peak || !prev_peak.is_finite() {
                    slot.peak_bits
                        .store(frame_peak.to_bits(), Ordering::Relaxed);
                }
            } else {
                continue;
            }

            for (src_idx, &wet_sample) in wet_samples.iter().enumerate() {
                let route = &slot.cached_routes[src_idx];
                if !route.active || !route.master_enabled {
                    continue;
                }
                let src_gain = route.gain_linear;
                for &dst in &route.destinations {
                    if dst >= out_ch {
                        continue;
                    }
                    let setting = self.cached_output_settings[dst];
                    if !setting.active {
                        continue;
                    }
                    let bus_out_gain = slot.cached_output_gains[dst];
                    output_frame[dst] += wet_sample * src_gain * bus_out_gain * setting.gain_linear;
                }
            }
        }
    }
}

impl Drop for EndpointReturnProcessor {
    fn drop(&mut self) {
        for slot in &mut self.slots {
            if let Some(mut old) = slot.take() {
                if let Some(chain) = old.dsp_owner.take_active_for_reaper() {
                    if let Some(tx) = &self.retired_dsp_tx {
                        let _ = tx.try_send(chain);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cue::{
        CueInsertEffect, EqBand, EqFilterType, ParametricEqSettings, ResonanceSuppressorSettings,
        SuppressorQuality,
    };

    fn configure_suppressor_return(
        control: &mut EndpointReturnControl,
        return_id: Uuid,
        bypass: bool,
    ) {
        control.configure_returns(&[FxReturnRuntimeSpec {
            id: return_id,
            route_signature: 0,
            volume: 1.0,
            muted: false,
            inserts: vec![CueInsertSlot {
                id: 1,
                bypass,
                effect: CueInsertEffect::ResonanceSuppressor(ResonanceSuppressorSettings::default()),
            }],
            channel_routes: Vec::new(),
            output_gains_db: vec![0.0, 0.0],
        }]);
    }

    /// Feeds an impulse through both the dry endpoint mix and a unity-gain send
    /// to a suppressor return, returning the endpoint output for channel 0.
    fn run_impulse_through_suppressor_return(bypass: bool) -> (Vec<f32>, usize) {
        let output_settings = Arc::new(RwLock::new(vec![OutputChannelSetting::default(); 2]));
        let (mut control, mut processor, accum) =
            EndpointReturnControl::new(2, 48_000, output_settings, None);
        let return_id = Uuid::new_v4();
        configure_suppressor_return(&mut control, return_id, bypass);

        let (_send_ctrl, mut reader) = CueSendsControl::new(vec![CompiledSend {
            return_id,
            route_signature: 0,
            gain_linear: 1.0,
            tap: SendTap::PostFader,
        }]);
        reader.poll_and_resolve(&accum);

        let latency = SuppressorQuality::Normal.fft_size() - 1;
        let frames = latency + 1024;
        let mut output = vec![0.0_f32; frames];
        for (t, out_sample) in output.iter_mut().enumerate() {
            let dry = if t == 0 { 1.0_f32 } else { 0.0 };
            let frame = [dry, dry];
            reader.push_post_fader(&accum, &frame);
            let mut out_frame = frame;
            processor.process_output_frame(&mut out_frame);
            *out_sample = out_frame[0];
        }
        (output, latency)
    }

    #[test]
    fn fx_return_delay_compensation_aligns_suppressor_wet_with_dry() {
        let (output, latency) = run_impulse_through_suppressor_return(false);
        assert!(
            output[0].abs() < 1e-3,
            "dry must be delayed by the return latency; got undelayed energy {}",
            output[0]
        );
        assert!(
            (output[latency] - 2.0).abs() < 0.01,
            "aligned dry+wet impulse must land on the common latency frame; got {}",
            output[latency]
        );
    }

    #[test]
    fn fx_return_delay_compensation_keeps_bypassed_suppressor_comb_free() {
        let (output, latency) = run_impulse_through_suppressor_return(true);
        assert!(
            output[0].abs() < 1e-3,
            "bypassed return must still delay dry to match its latency; got {}",
            output[0]
        );
        assert!(
            (output[latency] - 2.0).abs() < 1e-3,
            "bypassed return must add the delayed send aligned with the delayed dry; got {}",
            output[latency]
        );
    }

    #[test]
    fn fx_return_delay_compensation_aligns_zero_latency_return_with_suppressor_return() {
        let output_settings = Arc::new(RwLock::new(vec![OutputChannelSetting::default(); 2]));
        let (mut control, mut processor, accum) =
            EndpointReturnControl::new(2, 48_000, output_settings, None);
        let suppressor_id = Uuid::new_v4();
        let flat_id = Uuid::new_v4();
        control.configure_returns(&[
            FxReturnRuntimeSpec {
                id: suppressor_id,
                route_signature: 0,
                volume: 1.0,
                muted: false,
                inserts: vec![CueInsertSlot {
                    id: 1,
                    bypass: false,
                    effect: CueInsertEffect::ResonanceSuppressor(
                        ResonanceSuppressorSettings::default(),
                    ),
                }],
                channel_routes: Vec::new(),
                output_gains_db: vec![0.0, 0.0],
            },
            FxReturnRuntimeSpec {
                id: flat_id,
                route_signature: 0,
                volume: 1.0,
                muted: false,
                inserts: Vec::new(),
                channel_routes: Vec::new(),
                output_gains_db: vec![0.0, 0.0],
            },
        ]);

        let (_send_ctrl, mut reader) = CueSendsControl::new(vec![
            CompiledSend {
                return_id: suppressor_id,
                route_signature: 0,
                gain_linear: 1.0,
                tap: SendTap::PostFader,
            },
            CompiledSend {
                return_id: flat_id,
                route_signature: 0,
                gain_linear: 1.0,
                tap: SendTap::PostFader,
            },
        ]);
        reader.poll_and_resolve(&accum);

        let latency = SuppressorQuality::Normal.fft_size() - 1;
        let frames = latency + 1024;
        let mut output = vec![0.0_f32; frames];
        for (t, out_sample) in output.iter_mut().enumerate() {
            let dry = if t == 0 { 1.0_f32 } else { 0.0 };
            let frame = [dry, dry];
            reader.push_post_fader(&accum, &frame);
            let mut out_frame = frame;
            processor.process_output_frame(&mut out_frame);
            *out_sample = out_frame[0];
        }

        assert!(
            output[0].abs() < 1e-3,
            "endpoint dry must wait for the longest return latency; got {}",
            output[0]
        );
        assert!(
            (output[latency] - 3.0).abs() < 0.1,
            "dry, suppressed return and flat return must land on the same frame; got {}",
            output[latency]
        );
    }

    #[test]
    fn fx_return_processes_pre_and_post_fader_sends_and_clears_on_flush() {
        let output_settings = Arc::new(RwLock::new(vec![OutputChannelSetting::default(); 2]));
        let (mut control, mut processor, accum) =
            EndpointReturnControl::new(2, 48_000, output_settings, None);

        let return_id = Uuid::new_v4();
        let mut eq = ParametricEqSettings::default();
        eq.bands
            .push(EqBand::new(1, EqFilterType::Hpf, 2_000.0, 0.0, 0.707));
        eq.normalize();

        control.configure_returns(&[FxReturnRuntimeSpec {
            id: return_id,
            route_signature: 0,
            volume: 1.0,
            muted: false,
            inserts: vec![CueInsertSlot {
                id: 1,
                bypass: false,
                effect: CueInsertEffect::ParametricEq(eq),
            }],
            channel_routes: Vec::new(),
            output_gains_db: vec![0.0, 0.0],
        }]);

        let (_send_ctrl, mut reader) = CueSendsControl::new(vec![
            CompiledSend {
                return_id,
                route_signature: 0,
                gain_linear: 0.5,
                tap: SendTap::PreFader,
            },
            CompiledSend {
                return_id,
                route_signature: 0,
                gain_linear: 0.5,
                tap: SendTap::PostFader,
            },
        ]);
        reader.poll_and_resolve(&accum);

        let pre_frame = [0.4_f32, -0.4_f32];
        let post_frame = [0.2_f32, -0.2_f32]; // simulates cue fader at 0.5
        reader.push_pre_fader(&accum, &pre_frame);
        reader.push_post_fader(&accum, &post_frame);

        let mut out_frame = [0.0_f32, 0.0_f32];
        processor.process_output_frame(&mut out_frame);
        // Expected input sum = 0.4*0.5 + 0.2*0.5 = 0.30 before 2kHz HPF, step response > 0
        assert!(out_frame[0].abs() > 0.1);
        assert!((out_frame[0] + out_frame[1]).abs() < 1e-5);

        control.flush_return(return_id);
        let mut flushed = [0.0_f32, 0.0_f32];
        processor.process_output_frame(&mut flushed);
        assert_eq!(flushed, [0.0, 0.0]);
    }

    #[test]
    fn per_cue_route_signatures_isolate_outputs_for_shared_fx_return_bus() {
        use crate::cue::{derive_stereo_return_routes, fx_route_signature};

        let output_settings = Arc::new(RwLock::new(vec![OutputChannelSetting::default(); 4]));
        let (mut control, mut processor, accum) =
            EndpointReturnControl::new(4, 48_000, output_settings, None);

        let routes_12 = derive_stereo_return_routes(
            &[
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
            ],
            4,
        );
        let routes_34 = derive_stereo_return_routes(
            &[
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
            ],
            4,
        );
        let sig_12 = fx_route_signature(&routes_12, 4);
        let sig_34 = fx_route_signature(&routes_34, 4);
        assert_ne!(sig_12, sig_34);

        let return_id = Uuid::new_v4();
        control.configure_returns(&[
            FxReturnRuntimeSpec {
                id: return_id,
                route_signature: sig_12,
                volume: 1.0,
                muted: false,
                inserts: Vec::new(),
                channel_routes: routes_12,
                output_gains_db: Vec::new(),
            },
            FxReturnRuntimeSpec {
                id: return_id,
                route_signature: sig_34,
                volume: 1.0,
                muted: false,
                inserts: Vec::new(),
                channel_routes: routes_34,
                output_gains_db: Vec::new(),
            },
        ]);

        let (_send_a_ctrl, mut send_a_reader) = CueSendsControl::new(vec![CompiledSend {
            return_id,
            route_signature: sig_12,
            gain_linear: 0.5,
            tap: SendTap::PostFader,
        }]);
        let (_send_b_ctrl, mut send_b_reader) = CueSendsControl::new(vec![CompiledSend {
            return_id,
            route_signature: sig_34,
            gain_linear: 0.25,
            tap: SendTap::PostFader,
        }]);
        send_a_reader.poll_and_resolve(&accum);
        send_b_reader.poll_and_resolve(&accum);

        send_a_reader.push_post_fader(&accum, &[0.8, -0.8]);
        let mut frame = [0.0_f32; 4];
        processor.process_output_frame(&mut frame);
        assert!((frame[0] - 0.4).abs() < 1e-5);
        assert!((frame[1] + 0.4).abs() < 1e-5);
        assert_eq!(frame[2], 0.0);
        assert_eq!(frame[3], 0.0);

        control.update_mix(return_id, 0.5, false);
        send_b_reader.push_post_fader(&accum, &[0.8, 0.4]);
        frame.fill(0.0);
        processor.process_output_frame(&mut frame);
        assert_eq!(frame[0], 0.0);
        assert_eq!(frame[1], 0.0);
        assert!(frame[2] > 0.05 && frame[3] > 0.02);
    }

    #[test]
    fn fx_return_reverb_feeds_rta_tap_and_rings_out_after_send_stops() {
        use crate::cue::{CueInsertEffect, CueInsertSlot, ReverbSettings, SendTap};

        let output_settings = Arc::new(RwLock::new(vec![OutputChannelSetting::default(); 2]));
        let (mut control, mut processor, accum) =
            EndpointReturnControl::new(2, 48_000, output_settings, None);

        let return_id = Uuid::new_v4();
        let reverb = ReverbSettings {
            decay_secs: 0.6,
            pre_delay_ms: 1.0,
            ..ReverbSettings::default_for_fx_return()
        };
        control.configure_returns(&[FxReturnRuntimeSpec {
            id: return_id,
            route_signature: 0,
            volume: 1.0,
            muted: false,
            inserts: vec![CueInsertSlot {
                id: 1,
                bypass: false,
                effect: CueInsertEffect::Reverb(reverb),
            }],
            channel_routes: Vec::new(),
            output_gains_db: vec![0.0, 0.0],
        }]);
        control.set_rta_target(Some(return_id));

        let (_send_ctrl, mut send_reader) = CueSendsControl::new(vec![CompiledSend {
            return_id,
            route_signature: 0,
            gain_linear: 1.0,
            tap: SendTap::PostFader,
        }]);
        send_reader.poll_and_resolve(&accum);

        for i in 0..256 {
            let s = (i as f32 * 0.17).sin() * 0.5;
            send_reader.push_post_fader(&accum, &[s, -s]);
            let mut frame = [0.0_f32; 2];
            processor.process_output_frame(&mut frame);
        }

        // Stop feeding the send; Reverb tail must still emit wet energy for subsequent frames.
        let mut tail_energy = 0.0_f32;
        for _ in 0..2_048 {
            let mut frame = [0.0_f32; 2];
            processor.process_output_frame(&mut frame);
            tail_energy += frame[0].abs() + frame[1].abs();
        }
        assert!(
            tail_energy > 1.0,
            "FX Return Reverb tail must ring after send input stops: tail_energy={tail_energy}"
        );

        let mut analyzer = crate::audio::dsp::rta::RtaAnalyzer::new();
        let rta = control
            .analyze_rta_target(&mut analyzer, return_id)
            .expect("RTA tap for FX Return should emit a spectrum frame");
        assert!(rta.bins_db.iter().all(|v| v.is_finite()));
        let peak_bin = rta
            .bins_db
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            peak_bin > -85.0,
            "RTA spectrum on active FX Return Reverb should show signal energy, got {peak_bin} dB"
        );
    }
}
