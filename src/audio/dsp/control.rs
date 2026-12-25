//! Isolated, bounded control and ownership transport for one prepared DSP chain.
//!
//! The control port has a single owner and uses only non-blocking queue APIs.
//! The render owner applies a bounded number of commands at block boundaries.
//! Every accepted command produces a receipt in FIFO order. Rejected or
//! replaced chains travel back by ownership; when the receipt queue is full or
//! disconnected the render owner retains one pending receipt and stops
//! consuming commands. It continues processing its current chain.
//!
//! Build both ports and prepare chains off the render path. Consume receipts
//! and destroy their payloads on the control/reaper thread. At shutdown the
//! render owner itself must be moved out of the callback and destroyed on
//! that thread as well, including its active chain and queued commands.
//! Dropping the owner inside an audio callback is NOT supported.
//!
//! This is an isolated contract prototype, not a hard-real-time certification
//! of the queue implementation or the eventual endpoint shutdown adapter.

use super::delay::{
    DelayProcessor, DELAY_PARAM_BPM, DELAY_PARAM_BYPASS, DELAY_PARAM_CROSS_FEED,
    DELAY_PARAM_DELAY_MS, DELAY_PARAM_DIVISION, DELAY_PARAM_DRIVE, DELAY_PARAM_DRY_DB,
    DELAY_PARAM_FEEDBACK, DELAY_PARAM_HPF_HZ, DELAY_PARAM_LINK_CHANNELS, DELAY_PARAM_LPF_HZ,
    DELAY_PARAM_MIX, DELAY_PARAM_MOD_DEPTH_MS, DELAY_PARAM_MOD_RATE_HZ,
    DELAY_PARAM_PARTICIPATION_BASE, DELAY_PARAM_ROUTING_MODE, DELAY_PARAM_SECONDARY_DELAY_MS,
    DELAY_PARAM_SECONDARY_DIVISION, DELAY_PARAM_SPREAD_MS, DELAY_PARAM_TIME_MODE,
    DELAY_PARAM_WET_DB,
};
use super::dynamics::{
    CompressorProcessor, DynamicsMeterAtomics, DynamicsMeterReading, LimiterProcessor,
    SuppressorSpectrumData, COMP_PARAM_ATTACK_MS, COMP_PARAM_AUTO_MAKEUP, COMP_PARAM_AUTO_RELEASE,
    COMP_PARAM_BYPASS, COMP_PARAM_DETECTOR, COMP_PARAM_HOLD_MS, COMP_PARAM_KNEE_DB,
    COMP_PARAM_LINK, COMP_PARAM_LOOKAHEAD_MS, COMP_PARAM_MAKEUP_DB, COMP_PARAM_MIX,
    COMP_PARAM_RANGE_DB, COMP_PARAM_RATIO, COMP_PARAM_RELEASE_MS, COMP_PARAM_SC_AUDITION,
    COMP_PARAM_SC_HPF_ENABLED, COMP_PARAM_SC_HPF_HZ, COMP_PARAM_SC_LPF_ENABLED,
    COMP_PARAM_SC_LPF_HZ, COMP_PARAM_STYLE, COMP_PARAM_THRESHOLD_DB, LIM_PARAM_ATTACK_MS,
    LIM_PARAM_AUDITION_DELTA, LIM_PARAM_BYPASS, LIM_PARAM_CEILING_DB, LIM_PARAM_INPUT_GAIN_DB,
    LIM_PARAM_LINK, LIM_PARAM_LOOKAHEAD_MS, LIM_PARAM_OVERSAMPLING, LIM_PARAM_RELEASE_MS,
    LIM_PARAM_SOFT_CLIP, LIM_PARAM_STYLE, LIM_PARAM_TRUE_PEAK,
};
use super::parametric_eq::{
    eq_band_param_id, ParametricEqProcessor, EQ_BAND_FIELD_ENABLED, EQ_BAND_FIELD_FREQ_HZ,
    EQ_BAND_FIELD_GAIN_DB, EQ_BAND_FIELD_Q, EQ_PARAM_GLOBAL_BYPASS, EQ_PARAM_POLARITY,
};
use super::reverb::{
    ReverbProcessor, REVERB_DECAY_NODE_FIELD_ENABLED, REVERB_DECAY_NODE_FIELD_FREQ,
    REVERB_DECAY_NODE_FIELD_Q, REVERB_DECAY_NODE_FIELD_RATE, REVERB_DECAY_NODE_FIELD_TYPE,
    REVERB_DECAY_NODE_STRIDE, REVERB_PARAM_AUTO_GATE_ENABLED, REVERB_PARAM_AUTO_GATE_RELEASE_MS,
    REVERB_PARAM_AUTO_GATE_THRESHOLD_DB, REVERB_PARAM_BRIGHTNESS, REVERB_PARAM_BYPASS,
    REVERB_PARAM_CHARACTER, REVERB_PARAM_DECAY_NODE_BASE, REVERB_PARAM_DECAY_NODE_COUNT,
    REVERB_PARAM_DECAY_SECS, REVERB_PARAM_DISTANCE, REVERB_PARAM_DRY_DB,
    REVERB_PARAM_DUCKING_AMOUNT, REVERB_PARAM_DUCKING_ATTACK_MS, REVERB_PARAM_DUCKING_RELEASE_MS,
    REVERB_PARAM_FREEZE, REVERB_PARAM_MIX, REVERB_PARAM_PARTICIPATION_BASE,
    REVERB_PARAM_POST_EQ_BASE, REVERB_PARAM_POST_EQ_COUNT, REVERB_PARAM_PRE_DELAY_MS,
    REVERB_PARAM_SPACE, REVERB_PARAM_STEREO_WIDTH, REVERB_PARAM_WET_DB,
    REVERB_POST_EQ_FIELD_ENABLED, REVERB_POST_EQ_FIELD_FREQ, REVERB_POST_EQ_FIELD_GAIN,
    REVERB_POST_EQ_FIELD_Q, REVERB_POST_EQ_FIELD_TYPE, REVERB_POST_EQ_STRIDE,
};
use super::suppressor::{
    ResonanceSuppressorProcessor, SuppressorSpectrumAtomics, SUP_BAND_FIELD_ENABLED,
    SUP_BAND_FIELD_FREQ, SUP_BAND_FIELD_Q, SUP_BAND_FIELD_SENSITIVITY, SUP_BAND_FIELD_TYPE,
    SUP_BAND_STRIDE, SUP_PARAM_ATTACK_MS, SUP_PARAM_BAND_BASE, SUP_PARAM_BAND_COUNT,
    SUP_PARAM_BYPASS, SUP_PARAM_DELTA, SUP_PARAM_DEPTH, SUP_PARAM_LINK, SUP_PARAM_MIX,
    SUP_PARAM_MODE, SUP_PARAM_MS_BALANCE, SUP_PARAM_OVERSAMPLING, SUP_PARAM_PARTICIPATION_BASE,
    SUP_PARAM_QUALITY, SUP_PARAM_RELEASE_MS, SUP_PARAM_SELECTIVITY, SUP_PARAM_SHARPNESS,
    SUP_PARAM_TRIM_DB,
};
use super::{DspAudioBlock, DspChain, DspNode, DspParameterError, DspProcessError, DspProcessSpec};
use crate::cue::{
    CueInsertEffect, CueInsertSlot, DynamicsDetectorMode, DynamicsLinkMode, ParametricEqSettings,
};
use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError, TrySendError};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

struct CueTailInner {
    drain_requested: AtomicBool,
    dry_paused: AtomicBool,
    source_eof_reached: AtomicBool,
    tail_active: AtomicBool,
}

/// Lock-free bridge coordinating Cue EOF/Stop/Pause with spatial Insert tail ringing.
#[derive(Clone)]
pub struct CueTailControl {
    inner: Arc<CueTailInner>,
}

impl CueTailControl {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(CueTailInner {
                drain_requested: AtomicBool::new(false),
                dry_paused: AtomicBool::new(false),
                source_eof_reached: AtomicBool::new(false),
                tail_active: AtomicBool::new(false),
            }),
        }
    }

    #[inline]
    pub fn request_drain(&self) {
        self.inner.drain_requested.store(true, Ordering::Release);
    }

    #[inline]
    pub fn is_drain_requested(&self) -> bool {
        self.inner.drain_requested.load(Ordering::Acquire)
    }

    #[inline]
    pub fn set_dry_paused(&self, paused: bool) {
        self.inner.dry_paused.store(paused, Ordering::Release);
    }

    #[inline]
    pub fn is_dry_paused(&self) -> bool {
        self.inner.dry_paused.load(Ordering::Acquire)
    }

    #[inline]
    pub fn mark_source_eof(&self) {
        self.inner.source_eof_reached.store(true, Ordering::Release);
    }

    #[inline]
    pub fn is_source_eof(&self) -> bool {
        self.inner.source_eof_reached.load(Ordering::Acquire)
    }

    #[inline]
    pub fn set_tail_active(&self, active: bool) {
        self.inner.tail_active.store(active, Ordering::Release);
    }

    #[inline]
    pub fn has_active_tail(&self) -> bool {
        self.inner.tail_active.load(Ordering::Acquire)
    }
}

impl Default for CueTailControl {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy)]
pub struct DspControlLimits {
    commands: NonZeroUsize,
    receipts: NonZeroUsize,
    per_block: NonZeroUsize,
}

impl DspControlLimits {
    pub fn new(commands: usize, receipts: usize, per_block: usize) -> Option<Self> {
        Some(Self {
            commands: NonZeroUsize::new(commands)?,
            receipts: NonZeroUsize::new(receipts)?,
            per_block: NonZeroUsize::new(per_block)?,
        })
    }
}

/// A generation identifies the immutable chain topology in this render slot.
/// Use increasing nonzero generations for Install and Clear; parameter and
/// bypass commands address only the currently installed generation.
pub enum DspCommand {
    Install {
        generation: u64,
        chain: DspChain,
    },
    Clear {
        generation: u64,
    },
    #[allow(dead_code)]
    SetBypass {
        generation: u64,
        node_index: usize,
        bypassed: bool,
    },
    SetParameter {
        generation: u64,
        node_index: usize,
        parameter_id: u32,
        value: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DspControlError {
    StaleGeneration,
    IncompatibleSpec,
    NoActiveChain,
    UnknownNode,
    Parameter(DspParameterError),
}

/// Ownership of a replaced or rejected chain, returned to the control owner.
#[allow(dead_code)]
pub struct DspReturnedChain {
    pub generation: u64,
    pub chain: DspChain,
}

#[allow(dead_code)]
pub struct DspReceipt {
    pub generation: u64,
    pub result: Result<(), DspControlError>,
    pub returned: Option<DspReturnedChain>,
}

/// Non-Clone control-side port. Keep one producer to preserve command order.
/// Saturation or disconnection returns the original unsent command including
/// its prepared resources. Do not retry by busy-waiting on an audio thread.
pub struct DspControlPort {
    commands: Sender<DspCommand>,
    receipts: Receiver<DspReceipt>,
}

impl DspControlPort {
    pub fn try_submit(&mut self, command: DspCommand) -> Result<(), TrySendError<DspCommand>> {
        self.commands.try_send(command)
    }

    /// Drain and destroy returned chains on the control/reaper thread only.
    pub fn try_receive(&mut self) -> Result<DspReceipt, TryRecvError> {
        self.receipts.try_recv()
    }
}

/// One render-owned chain slot. This owner must have a non-render teardown
/// path before it can be connected to production playback.
pub struct DspRenderOwner {
    spec: DspProcessSpec,
    generation: u64,
    active: Option<DspChain>,
    commands: Receiver<DspCommand>,
    receipts: Sender<DspReceipt>,
    pending: Option<DspReceipt>,
    per_block: usize,
    tail_control: CueTailControl,
}

/// Allocate both bounded queues and the render owner off the audio callback.
pub fn prepare_control(
    spec: DspProcessSpec,
    limits: DspControlLimits,
) -> (DspControlPort, DspRenderOwner) {
    let (command_tx, command_rx) = bounded(limits.commands.get());
    let (receipt_tx, receipt_rx) = bounded(limits.receipts.get());
    (
        DspControlPort {
            commands: command_tx,
            receipts: receipt_rx,
        },
        DspRenderOwner {
            spec,
            generation: 0,
            active: None,
            commands: command_rx,
            receipts: receipt_tx,
            pending: None,
            per_block: limits.per_block.get(),
            tail_control: CueTailControl::new(),
        },
    )
}

impl DspRenderOwner {
    pub fn tail_control(&self) -> &CueTailControl {
        &self.tail_control
    }

    pub fn has_active_chain(&self) -> bool {
        self.active.is_some()
    }

    /// Latency of the currently installed render chain in frames (0 when empty).
    #[inline]
    pub fn active_chain_latency_frames(&self) -> usize {
        self.active.as_ref().map_or(0, DspChain::latency_frames)
    }

    #[inline]
    pub fn has_active_tail_now(&self) -> bool {
        self.first_tail_node_index().is_some() && !self.is_active_chain_quiescent()
    }

    pub fn service_commands_now(&mut self) {
        self.service_commands();
    }

    pub fn take_active_for_reaper(&mut self) -> Option<DspChain> {
        self.active.take()
    }

    pub fn reset_active_state(&mut self) {
        if let Some(chain) = &mut self.active {
            chain.reset_all();
        }
    }

    /// Processes an already-serviced active chain without polling commands on every 1-frame pull.
    pub fn process_active_block(
        &mut self,
        block: &mut DspAudioBlock<'_>,
    ) -> Result<(), DspProcessError> {
        self.spec.validate_block(block)?;
        if let Some(chain) = &mut self.active {
            chain.process(block)?;
        }
        Ok(())
    }

    #[inline]
    pub fn first_tail_node_index(&self) -> Option<usize> {
        self.active
            .as_ref()
            .and_then(DspChain::first_tail_node_index)
    }

    #[inline]
    pub fn is_active_chain_quiescent(&self) -> bool {
        self.active.as_ref().is_none_or(DspChain::is_quiescent)
    }

    #[inline]
    pub fn process_active_until(
        &mut self,
        block: &mut DspAudioBlock<'_>,
        end_exclusive: usize,
    ) -> Result<(), DspProcessError> {
        self.spec.validate_block(block)?;
        if let Some(chain) = &mut self.active {
            chain.process_until(block, end_exclusive)?;
        }
        Ok(())
    }

    #[inline]
    pub fn process_active_from(
        &mut self,
        block: &mut DspAudioBlock<'_>,
        start_inclusive: usize,
    ) -> Result<(), DspProcessError> {
        self.spec.validate_block(block)?;
        if let Some(chain) = &mut self.active {
            chain.process_from(block, start_inclusive)?;
        }
        Ok(())
    }

    #[inline]
    pub fn process_cue_frame_with_gain_stage<F>(
        &mut self,
        block: &mut DspAudioBlock<'_>,
        poll_control_now: bool,
        apply_sends_and_gain: F,
    ) where
        F: FnOnce(&mut [f32]),
    {
        if poll_control_now {
            self.service_commands();
        }
        let tail_idx = self.first_tail_node_index();
        match tail_idx {
            None => {
                if self.active.is_some() {
                    let _ = self.process_active_block(block);
                }
                apply_sends_and_gain(block.samples_mut());
                self.tail_control.set_tail_active(false);
            }
            Some(idx) => {
                let _ = self.process_active_until(block, idx);
                apply_sends_and_gain(block.samples_mut());
                let _ = self.process_active_from(block, idx);
                let active = self.has_active_tail_now();
                self.tail_control.set_tail_active(active);
            }
        }
    }

    /// Handle commands before processing the entire interleaved block.
    /// Invalid blocks do not change the control state. A valid zero-frame
    /// block may service commands but never invokes an effect's process().
    #[allow(dead_code)]
    pub fn process_block(&mut self, block: &mut DspAudioBlock<'_>) -> Result<(), DspProcessError> {
        self.spec.validate_block(block)?;
        self.service_commands();
        if let Some(chain) = &mut self.active {
            chain.process(block)?;
        }
        Ok(())
    }

    fn publish(&mut self, receipt: DspReceipt) -> bool {
        match self.receipts.try_send(receipt) {
            Ok(()) => true,
            Err(TrySendError::Full(receipt) | TrySendError::Disconnected(receipt)) => {
                self.pending = Some(receipt);
                false
            }
        }
    }

    fn service_commands(&mut self) {
        if self
            .pending
            .take()
            .is_some_and(|receipt| !self.publish(receipt))
        {
            return;
        }

        for _ in 0..self.per_block {
            let Ok(command) = self.commands.try_recv() else {
                break;
            };
            let receipt = self.apply(command);
            if !self.publish(receipt) {
                break;
            }
        }
    }

    fn apply(&mut self, command: DspCommand) -> DspReceipt {
        match command {
            DspCommand::Install { generation, chain } => {
                let error = if generation <= self.generation {
                    Some(DspControlError::StaleGeneration)
                } else if chain.spec() != self.spec {
                    Some(DspControlError::IncompatibleSpec)
                } else {
                    None
                };

                if let Some(error) = error {
                    return DspReceipt {
                        generation,
                        result: Err(error),
                        returned: Some(DspReturnedChain { generation, chain }),
                    };
                }

                let previous_generation = self.generation;
                let returned = self.active.replace(chain).map(|chain| DspReturnedChain {
                    generation: previous_generation,
                    chain,
                });
                self.generation = generation;
                DspReceipt {
                    generation,
                    result: Ok(()),
                    returned,
                }
            }
            DspCommand::Clear { generation } => {
                if generation <= self.generation {
                    return Self::receipt(generation, Err(DspControlError::StaleGeneration));
                }

                let previous_generation = self.generation;
                let returned = self.active.take().map(|chain| DspReturnedChain {
                    generation: previous_generation,
                    chain,
                });
                // Keep the generation watermark even with no active chain.
                self.generation = generation;
                DspReceipt {
                    generation,
                    result: Ok(()),
                    returned,
                }
            }
            DspCommand::SetBypass {
                generation,
                node_index,
                bypassed,
            } => {
                let result = self.active_for(generation).and_then(|chain| {
                    if chain.set_node_bypassed(node_index, bypassed) {
                        Ok(())
                    } else {
                        Err(DspControlError::UnknownNode)
                    }
                });
                Self::receipt(generation, result)
            }
            DspCommand::SetParameter {
                generation,
                node_index,
                parameter_id,
                value,
            } => {
                let result = self.active_for(generation).and_then(|chain| {
                    chain
                        .set_node_parameter(node_index, parameter_id, value)
                        .map_err(DspControlError::Parameter)
                });
                Self::receipt(generation, result)
            }
        }
    }

    fn active_for(&mut self, generation: u64) -> Result<&mut DspChain, DspControlError> {
        if generation != self.generation {
            return Err(DspControlError::StaleGeneration);
        }
        self.active.as_mut().ok_or(DspControlError::NoActiveChain)
    }

    fn receipt(generation: u64, result: Result<(), DspControlError>) -> DspReceipt {
        DspReceipt {
            generation,
            result,
            returned: None,
        }
    }
}

pub fn cue_inserts_latency_frames(inserts: &[CueInsertSlot]) -> usize {
    inserts
        .iter()
        .map(|slot| match &slot.effect {
            CueInsertEffect::ResonanceSuppressor(sup) => sup.quality.fft_size().saturating_sub(1),
            CueInsertEffect::ParametricEq(_)
            | CueInsertEffect::Compressor(_)
            | CueInsertEffect::Limiter(_)
            | CueInsertEffect::Delay(_)
            | CueInsertEffect::Reverb(_) => 0,
        })
        .sum()
}

pub fn normalize_cue_inserts(inserts: &mut [CueInsertSlot]) {
    for slot in inserts {
        match &mut slot.effect {
            CueInsertEffect::ParametricEq(eq) => eq.normalize(),
            CueInsertEffect::Compressor(comp) => comp.normalize(),
            CueInsertEffect::Limiter(lim) => lim.normalize(),
            CueInsertEffect::Delay(delay) => delay.normalize(),
            CueInsertEffect::Reverb(reverb) => reverb.normalize(),
            CueInsertEffect::ResonanceSuppressor(sup) => sup.normalize(),
        }
    }
}

type DynamicsMeterBindings = Vec<(u64, Arc<DynamicsMeterAtomics>)>;
type SuppressorSpectrumBindings = Vec<(u64, Arc<SuppressorSpectrumAtomics>)>;

fn build_cue_insert_chain(
    spec: DspProcessSpec,
    inserts: &[CueInsertSlot],
) -> Result<(DspChain, DynamicsMeterBindings, SuppressorSpectrumBindings), super::DspChainBuildError>
{
    let mut nodes = Vec::with_capacity(inserts.len());
    let mut meters = Vec::new();
    let mut spectra = Vec::new();
    for slot in inserts {
        match &slot.effect {
            CueInsertEffect::ParametricEq(eq) => {
                nodes.push(DspNode::new(ParametricEqProcessor::new(
                    eq.clone(),
                    slot.bypass,
                )));
            }
            CueInsertEffect::Compressor(comp) => {
                let meter = Arc::new(DynamicsMeterAtomics::new());
                meters.push((slot.id, meter.clone()));
                nodes.push(DspNode::new(CompressorProcessor::new(
                    comp.clone(),
                    slot.bypass,
                    meter,
                )));
            }
            CueInsertEffect::Limiter(lim) => {
                let meter = Arc::new(DynamicsMeterAtomics::new());
                meters.push((slot.id, meter.clone()));
                nodes.push(DspNode::new(LimiterProcessor::new(
                    lim.clone(),
                    slot.bypass,
                    meter,
                )));
            }
            CueInsertEffect::Delay(delay) => {
                let meter = Arc::new(DynamicsMeterAtomics::new());
                meters.push((slot.id, meter.clone()));
                nodes.push(DspNode::new(DelayProcessor::new(
                    delay.clone(),
                    slot.bypass,
                    Some(meter),
                )));
            }
            CueInsertEffect::Reverb(reverb) => {
                let meter = Arc::new(DynamicsMeterAtomics::new());
                meters.push((slot.id, meter.clone()));
                nodes.push(DspNode::new(ReverbProcessor::new(
                    reverb.clone(),
                    slot.bypass,
                    Some(meter),
                )));
            }
            CueInsertEffect::ResonanceSuppressor(sup) => {
                let meter = Arc::new(DynamicsMeterAtomics::new());
                let spectrum = Arc::new(SuppressorSpectrumAtomics::new());
                meters.push((slot.id, meter.clone()));
                spectra.push((slot.id, spectrum.clone()));
                nodes.push(DspNode::new(ResonanceSuppressorProcessor::new(
                    sup.clone(),
                    slot.bypass,
                    Some(meter),
                    Some(spectrum),
                )));
            }
        }
    }
    let chain = DspChain::prepare(spec, nodes)?;
    Ok((chain, meters, spectra))
}

fn eq_topology_matches(a: &ParametricEqSettings, b: &ParametricEqSettings) -> bool {
    a.bands.len() == b.bands.len()
        && a.bands
            .iter()
            .zip(&b.bands)
            .all(|(x, y)| x.id == y.id && x.filter_type == y.filter_type)
}

fn inserts_topology_matches(a: &[CueInsertSlot], b: &[CueInsertSlot]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(sa, sb)| {
            sa.id == sb.id
                && match (&sa.effect, &sb.effect) {
                    (CueInsertEffect::ParametricEq(ea), CueInsertEffect::ParametricEq(eb)) => {
                        eq_topology_matches(ea, eb)
                    }
                    (CueInsertEffect::Compressor(_), CueInsertEffect::Compressor(_)) => true,
                    (CueInsertEffect::Limiter(_), CueInsertEffect::Limiter(_)) => true,
                    (CueInsertEffect::Delay(_), CueInsertEffect::Delay(_)) => true,
                    (CueInsertEffect::Reverb(_), CueInsertEffect::Reverb(_)) => true,
                    (
                        CueInsertEffect::ResonanceSuppressor(_),
                        CueInsertEffect::ResonanceSuppressor(_),
                    ) => true,
                    _ => false,
                }
        })
}

/// Control-thread owner for one live Cue Insert chain.
///
/// Continuous parameter edits (dragging EQ bands, toggling bypass or polarity,
/// or adjusting Compressor / Limiter controls) translate to bounded `SetParameter`
/// commands without rebuilding the chain. Structural edits rebuild and prepare
/// a replacement chain off the audio thread and swap ownership cleanly,
/// destroying retired chains via receipts.
pub struct CueInsertControl {
    spec: DspProcessSpec,
    port: DspControlPort,
    generation: u64,
    installed: Vec<CueInsertSlot>,
    dynamics_meters: Vec<(u64, Arc<DynamicsMeterAtomics>)>,
    suppressor_spectra: Vec<(u64, Arc<SuppressorSpectrumAtomics>)>,
    tail_control: CueTailControl,
}

impl CueInsertControl {
    pub fn new(
        spec: DspProcessSpec,
        mut initial_inserts: Vec<CueInsertSlot>,
    ) -> (Self, DspRenderOwner) {
        normalize_cue_inserts(&mut initial_inserts);
        let limits = DspControlLimits::new(256, 128, 64).expect("non-zero DSP control limits");
        let (port, mut owner) = prepare_control(spec, limits);
        let tail_control = owner.tail_control().clone();
        let mut control = Self {
            spec,
            port,
            generation: 0,
            installed: Vec::new(),
            dynamics_meters: Vec::new(),
            suppressor_spectra: Vec::new(),
            tail_control,
        };
        if !initial_inserts.is_empty() {
            control.apply_inserts(initial_inserts);
            owner.service_commands_now();
        }
        (control, owner)
    }

    pub fn tail_control(&self) -> &CueTailControl {
        &self.tail_control
    }

    pub fn take_dynamics_meter(&self, slot_id: u64) -> Option<DynamicsMeterReading> {
        let mut reading = self
            .dynamics_meters
            .iter()
            .find(|(id, _)| *id == slot_id)
            .map(|(_, meter)| meter.take_reading())?;
        if let Some((_, spec)) = self
            .suppressor_spectra
            .iter()
            .find(|(id, _)| *id == slot_id)
        {
            reading.suppressor_spectrum =
                spec.take_reading()
                    .map(|(input_bins_db, reduction_db)| SuppressorSpectrumData {
                        input_bins_db,
                        reduction_db,
                    });
        }
        Some(reading)
    }

    pub fn drain_receipts(&mut self) {
        while let Ok(receipt) = self.port.try_receive() {
            drop(receipt);
        }
    }

    fn send_param_on(
        port: &mut DspControlPort,
        generation: u64,
        node_index: usize,
        parameter_id: u32,
        value: f32,
    ) {
        let _ = port.try_submit(DspCommand::SetParameter {
            generation,
            node_index,
            parameter_id,
            value,
        });
    }

    pub fn apply_inserts(&mut self, mut next_inserts: Vec<CueInsertSlot>) {
        self.drain_receipts();
        normalize_cue_inserts(&mut next_inserts);

        if self.installed == next_inserts {
            return;
        }

        if !self.installed.is_empty() && inserts_topology_matches(&self.installed, &next_inserts) {
            let gen = self.generation;
            let port = &mut self.port;
            let installed = &self.installed;
            for node_index in 0..next_inserts.len() {
                let old_slot = &installed[node_index];
                let new_slot = &next_inserts[node_index];
                if old_slot.bypass != new_slot.bypass {
                    let bypass_param_id = match &new_slot.effect {
                        CueInsertEffect::ParametricEq(_) => EQ_PARAM_GLOBAL_BYPASS,
                        CueInsertEffect::Compressor(_) => COMP_PARAM_BYPASS,
                        CueInsertEffect::Limiter(_) => LIM_PARAM_BYPASS,
                        CueInsertEffect::Delay(_) => DELAY_PARAM_BYPASS,
                        CueInsertEffect::Reverb(_) => REVERB_PARAM_BYPASS,
                        CueInsertEffect::ResonanceSuppressor(_) => SUP_PARAM_BYPASS,
                    };
                    Self::send_param_on(
                        port,
                        gen,
                        node_index,
                        bypass_param_id,
                        if new_slot.bypass { 1.0 } else { 0.0 },
                    );
                }
                match (&old_slot.effect, &new_slot.effect) {
                    (
                        CueInsertEffect::ParametricEq(old_eq),
                        CueInsertEffect::ParametricEq(new_eq),
                    ) => {
                        if old_eq.invert_polarity != new_eq.invert_polarity {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                EQ_PARAM_POLARITY,
                                if new_eq.invert_polarity { 1.0 } else { 0.0 },
                            );
                        }
                        for (band_index, (ob, nb)) in
                            old_eq.bands.iter().zip(&new_eq.bands).enumerate()
                        {
                            if ob.enabled != nb.enabled {
                                if let Some(param_id) =
                                    eq_band_param_id(band_index, EQ_BAND_FIELD_ENABLED)
                                {
                                    Self::send_param_on(
                                        port,
                                        gen,
                                        node_index,
                                        param_id,
                                        if nb.enabled { 1.0 } else { 0.0 },
                                    );
                                }
                            }
                            if (ob.freq_hz - nb.freq_hz).abs() > 1e-4 {
                                if let Some(param_id) =
                                    eq_band_param_id(band_index, EQ_BAND_FIELD_FREQ_HZ)
                                {
                                    Self::send_param_on(
                                        port, gen, node_index, param_id, nb.freq_hz,
                                    );
                                }
                            }
                            if (ob.gain_db - nb.gain_db).abs() > 1e-4 {
                                if let Some(param_id) =
                                    eq_band_param_id(band_index, EQ_BAND_FIELD_GAIN_DB)
                                {
                                    Self::send_param_on(
                                        port, gen, node_index, param_id, nb.gain_db,
                                    );
                                }
                            }
                            if (ob.q - nb.q).abs() > 1e-4 {
                                if let Some(param_id) =
                                    eq_band_param_id(band_index, EQ_BAND_FIELD_Q)
                                {
                                    Self::send_param_on(port, gen, node_index, param_id, nb.q);
                                }
                            }
                        }
                    }
                    (CueInsertEffect::Compressor(oc), CueInsertEffect::Compressor(nc)) => {
                        if (oc.threshold_db - nc.threshold_db).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_THRESHOLD_DB,
                                nc.threshold_db,
                            );
                        }
                        if (oc.ratio - nc.ratio).abs() > 1e-4 {
                            Self::send_param_on(port, gen, node_index, COMP_PARAM_RATIO, nc.ratio);
                        }
                        if (oc.knee_db - nc.knee_db).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_KNEE_DB,
                                nc.knee_db,
                            );
                        }
                        if (oc.attack_ms - nc.attack_ms).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_ATTACK_MS,
                                nc.attack_ms,
                            );
                        }
                        if (oc.release_ms - nc.release_ms).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_RELEASE_MS,
                                nc.release_ms,
                            );
                        }
                        if (oc.makeup_db - nc.makeup_db).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_MAKEUP_DB,
                                nc.makeup_db,
                            );
                        }
                        if oc.auto_makeup != nc.auto_makeup {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_AUTO_MAKEUP,
                                if nc.auto_makeup { 1.0 } else { 0.0 },
                            );
                        }
                        if (oc.mix - nc.mix).abs() > 1e-4 {
                            Self::send_param_on(port, gen, node_index, COMP_PARAM_MIX, nc.mix);
                        }
                        if oc.detector != nc.detector {
                            let val = match nc.detector {
                                DynamicsDetectorMode::Rms => 0.0,
                                DynamicsDetectorMode::Peak => 1.0,
                            };
                            Self::send_param_on(port, gen, node_index, COMP_PARAM_DETECTOR, val);
                        }
                        if oc.link != nc.link {
                            let val = match nc.link {
                                DynamicsLinkMode::Linked => 0.0,
                                DynamicsLinkMode::PerChannel => 1.0,
                            };
                            Self::send_param_on(port, gen, node_index, COMP_PARAM_LINK, val);
                        }
                        if oc.style != nc.style {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_STYLE,
                                nc.style.to_index() as f32,
                            );
                        }
                        if (oc.range_db - nc.range_db).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_RANGE_DB,
                                nc.range_db,
                            );
                        }
                        if (oc.hold_ms - nc.hold_ms).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_HOLD_MS,
                                nc.hold_ms,
                            );
                        }
                        if oc.auto_release != nc.auto_release {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_AUTO_RELEASE,
                                if nc.auto_release { 1.0 } else { 0.0 },
                            );
                        }
                        if (oc.lookahead_ms - nc.lookahead_ms).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_LOOKAHEAD_MS,
                                nc.lookahead_ms,
                            );
                        }
                        if oc.sc_hpf_enabled != nc.sc_hpf_enabled {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_SC_HPF_ENABLED,
                                if nc.sc_hpf_enabled { 1.0 } else { 0.0 },
                            );
                        }
                        if (oc.sc_hpf_hz - nc.sc_hpf_hz).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_SC_HPF_HZ,
                                nc.sc_hpf_hz,
                            );
                        }
                        if oc.sc_lpf_enabled != nc.sc_lpf_enabled {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_SC_LPF_ENABLED,
                                if nc.sc_lpf_enabled { 1.0 } else { 0.0 },
                            );
                        }
                        if (oc.sc_lpf_hz - nc.sc_lpf_hz).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_SC_LPF_HZ,
                                nc.sc_lpf_hz,
                            );
                        }
                        if oc.sc_audition != nc.sc_audition {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                COMP_PARAM_SC_AUDITION,
                                if nc.sc_audition { 1.0 } else { 0.0 },
                            );
                        }
                    }
                    (CueInsertEffect::Limiter(ol), CueInsertEffect::Limiter(nl)) => {
                        if (ol.ceiling_db - nl.ceiling_db).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                LIM_PARAM_CEILING_DB,
                                nl.ceiling_db,
                            );
                        }
                        if (ol.input_gain_db - nl.input_gain_db).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                LIM_PARAM_INPUT_GAIN_DB,
                                nl.input_gain_db,
                            );
                        }
                        if (ol.release_ms - nl.release_ms).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                LIM_PARAM_RELEASE_MS,
                                nl.release_ms,
                            );
                        }
                        if ol.soft_clip != nl.soft_clip {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                LIM_PARAM_SOFT_CLIP,
                                if nl.soft_clip { 1.0 } else { 0.0 },
                            );
                        }
                        if ol.link != nl.link {
                            let val = match nl.link {
                                DynamicsLinkMode::Linked => 0.0,
                                DynamicsLinkMode::PerChannel => 1.0,
                            };
                            Self::send_param_on(port, gen, node_index, LIM_PARAM_LINK, val);
                        }
                        if ol.style != nl.style {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                LIM_PARAM_STYLE,
                                nl.style.to_index() as f32,
                            );
                        }
                        if (ol.attack_ms - nl.attack_ms).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                LIM_PARAM_ATTACK_MS,
                                nl.attack_ms,
                            );
                        }
                        if (ol.lookahead_ms - nl.lookahead_ms).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                LIM_PARAM_LOOKAHEAD_MS,
                                nl.lookahead_ms,
                            );
                        }
                        if ol.true_peak != nl.true_peak {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                LIM_PARAM_TRUE_PEAK,
                                if nl.true_peak { 1.0 } else { 0.0 },
                            );
                        }
                        if ol.oversampling != nl.oversampling {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                LIM_PARAM_OVERSAMPLING,
                                nl.oversampling.to_index() as f32,
                            );
                        }
                        if ol.audition_delta != nl.audition_delta {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                LIM_PARAM_AUDITION_DELTA,
                                if nl.audition_delta { 1.0 } else { 0.0 },
                            );
                        }
                    }
                    (CueInsertEffect::Delay(od), CueInsertEffect::Delay(nd)) => {
                        if od.time_mode != nd.time_mode {
                            let val = match nd.time_mode {
                                crate::cue::DelayTimeMode::Ms => 0.0,
                                crate::cue::DelayTimeMode::BpmSync => 1.0,
                            };
                            Self::send_param_on(port, gen, node_index, DELAY_PARAM_TIME_MODE, val);
                        }
                        if (od.delay_ms - nd.delay_ms).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_DELAY_MS,
                                nd.delay_ms,
                            );
                        }
                        if (od.bpm - nd.bpm).abs() > 1e-4 {
                            Self::send_param_on(port, gen, node_index, DELAY_PARAM_BPM, nd.bpm);
                        }
                        if od.division != nd.division {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_DIVISION,
                                nd.division.to_index() as f32,
                            );
                        }
                        if od.link_channels != nd.link_channels {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_LINK_CHANNELS,
                                if nd.link_channels { 1.0 } else { 0.0 },
                            );
                        }
                        if (od.secondary_delay_ms - nd.secondary_delay_ms).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_SECONDARY_DELAY_MS,
                                nd.secondary_delay_ms,
                            );
                        }
                        if od.secondary_division != nd.secondary_division {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_SECONDARY_DIVISION,
                                nd.secondary_division.to_index() as f32,
                            );
                        }
                        if (od.spread_ms - nd.spread_ms).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_SPREAD_MS,
                                nd.spread_ms,
                            );
                        }
                        if od.routing_mode != nd.routing_mode {
                            let val = match nd.routing_mode {
                                crate::cue::DelayRoutingMode::Parallel => 0.0,
                                crate::cue::DelayRoutingMode::PingPong => 1.0,
                            };
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_ROUTING_MODE,
                                val,
                            );
                        }
                        if (od.feedback - nd.feedback).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_FEEDBACK,
                                nd.feedback,
                            );
                        }
                        if (od.cross_feed - nd.cross_feed).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_CROSS_FEED,
                                nd.cross_feed,
                            );
                        }
                        if (od.hpf_hz - nd.hpf_hz).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_HPF_HZ,
                                nd.hpf_hz,
                            );
                        }
                        if (od.lpf_hz - nd.lpf_hz).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_LPF_HZ,
                                nd.lpf_hz,
                            );
                        }
                        if (od.drive - nd.drive).abs() > 1e-4 {
                            Self::send_param_on(port, gen, node_index, DELAY_PARAM_DRIVE, nd.drive);
                        }
                        if (od.mod_rate_hz - nd.mod_rate_hz).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_MOD_RATE_HZ,
                                nd.mod_rate_hz,
                            );
                        }
                        if (od.mod_depth_ms - nd.mod_depth_ms).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_MOD_DEPTH_MS,
                                nd.mod_depth_ms,
                            );
                        }
                        if (od.dry_db - nd.dry_db).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_DRY_DB,
                                nd.dry_db,
                            );
                        }
                        if (od.wet_db - nd.wet_db).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                DELAY_PARAM_WET_DB,
                                nd.wet_db,
                            );
                        }
                        if (od.mix - nd.mix).abs() > 1e-4 {
                            Self::send_param_on(port, gen, node_index, DELAY_PARAM_MIX, nd.mix);
                        }
                        let ch_count = od
                            .channel_participation
                            .len()
                            .max(nd.channel_participation.len())
                            .min(crate::cue::MAX_SPATIAL_PARTICIPATION_CHANNELS);
                        for ch in 0..ch_count {
                            let ow = od.channel_weight(ch);
                            let nw = nd.channel_weight(ch);
                            if (ow - nw).abs() > 1e-4 {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    DELAY_PARAM_PARTICIPATION_BASE + ch as u32,
                                    nw,
                                );
                            }
                        }
                    }
                    (CueInsertEffect::Reverb(orv), CueInsertEffect::Reverb(nrv)) => {
                        for (old_val, new_val, param_id) in [
                            (orv.space, nrv.space, REVERB_PARAM_SPACE),
                            (orv.decay_secs, nrv.decay_secs, REVERB_PARAM_DECAY_SECS),
                            (orv.brightness, nrv.brightness, REVERB_PARAM_BRIGHTNESS),
                            (orv.character, nrv.character, REVERB_PARAM_CHARACTER),
                            (orv.distance, nrv.distance, REVERB_PARAM_DISTANCE),
                            (
                                orv.pre_delay_ms,
                                nrv.pre_delay_ms,
                                REVERB_PARAM_PRE_DELAY_MS,
                            ),
                            (
                                orv.stereo_width,
                                nrv.stereo_width,
                                REVERB_PARAM_STEREO_WIDTH,
                            ),
                            (
                                orv.ducking_amount,
                                nrv.ducking_amount,
                                REVERB_PARAM_DUCKING_AMOUNT,
                            ),
                            (
                                orv.ducking_attack_ms,
                                nrv.ducking_attack_ms,
                                REVERB_PARAM_DUCKING_ATTACK_MS,
                            ),
                            (
                                orv.ducking_release_ms,
                                nrv.ducking_release_ms,
                                REVERB_PARAM_DUCKING_RELEASE_MS,
                            ),
                            (
                                orv.auto_gate_threshold_db,
                                nrv.auto_gate_threshold_db,
                                REVERB_PARAM_AUTO_GATE_THRESHOLD_DB,
                            ),
                            (
                                orv.auto_gate_release_ms,
                                nrv.auto_gate_release_ms,
                                REVERB_PARAM_AUTO_GATE_RELEASE_MS,
                            ),
                            (orv.dry_db, nrv.dry_db, REVERB_PARAM_DRY_DB),
                            (orv.wet_db, nrv.wet_db, REVERB_PARAM_WET_DB),
                            (orv.mix, nrv.mix, REVERB_PARAM_MIX),
                        ] {
                            if (old_val - new_val).abs() > 1e-4 {
                                Self::send_param_on(port, gen, node_index, param_id, new_val);
                            }
                        }
                        if orv.auto_gate_enabled != nrv.auto_gate_enabled {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                REVERB_PARAM_AUTO_GATE_ENABLED,
                                if nrv.auto_gate_enabled { 1.0 } else { 0.0 },
                            );
                        }
                        if orv.freeze != nrv.freeze {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                REVERB_PARAM_FREEZE,
                                if nrv.freeze { 1.0 } else { 0.0 },
                            );
                        }
                        if orv.decay_nodes.len() != nrv.decay_nodes.len() {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                REVERB_PARAM_DECAY_NODE_COUNT,
                                nrv.decay_nodes
                                    .len()
                                    .min(crate::cue::MAX_REVERB_DECAY_NODES)
                                    as f32,
                            );
                        }
                        for (idx, nnode) in nrv
                            .decay_nodes
                            .iter()
                            .take(crate::cue::MAX_REVERB_DECAY_NODES)
                            .enumerate()
                        {
                            let base = REVERB_PARAM_DECAY_NODE_BASE
                                + (idx as u32) * REVERB_DECAY_NODE_STRIDE;
                            let onode = orv.decay_nodes.get(idx);
                            if onode.is_none_or(|o| (o.freq_hz - nnode.freq_hz).abs() > 1e-4) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + REVERB_DECAY_NODE_FIELD_FREQ,
                                    nnode.freq_hz,
                                );
                            }
                            if onode.is_none_or(|o| (o.rate - nnode.rate).abs() > 1e-4) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + REVERB_DECAY_NODE_FIELD_RATE,
                                    nnode.rate,
                                );
                            }
                            if onode.is_none_or(|o| o.enabled != nnode.enabled) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + REVERB_DECAY_NODE_FIELD_ENABLED,
                                    if nnode.enabled { 1.0 } else { 0.0 },
                                );
                            }
                            if onode.is_none_or(|o| o.filter_type != nnode.filter_type) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + REVERB_DECAY_NODE_FIELD_TYPE,
                                    nnode.filter_type.to_index() as f32,
                                );
                            }
                            if onode.is_none_or(|o| (o.q - nnode.q).abs() > 1e-4) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + REVERB_DECAY_NODE_FIELD_Q,
                                    nnode.q,
                                );
                            }
                        }
                        if orv.post_eq.bands.len() != nrv.post_eq.bands.len() {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                REVERB_PARAM_POST_EQ_COUNT,
                                nrv.post_eq
                                    .bands
                                    .len()
                                    .min(crate::cue::MAX_REVERB_POST_EQ_BANDS)
                                    as f32,
                            );
                        }
                        for (idx, nband) in nrv
                            .post_eq
                            .bands
                            .iter()
                            .take(crate::cue::MAX_REVERB_POST_EQ_BANDS)
                            .enumerate()
                        {
                            let base =
                                REVERB_PARAM_POST_EQ_BASE + (idx as u32) * REVERB_POST_EQ_STRIDE;
                            let oband = orv.post_eq.bands.get(idx);
                            if oband.is_none_or(|o| o.enabled != nband.enabled) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + REVERB_POST_EQ_FIELD_ENABLED,
                                    if nband.enabled { 1.0 } else { 0.0 },
                                );
                            }
                            if oband.is_none_or(|o| o.filter_type != nband.filter_type) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + REVERB_POST_EQ_FIELD_TYPE,
                                    nband.filter_type.to_index() as f32,
                                );
                            }
                            if oband.is_none_or(|o| (o.freq_hz - nband.freq_hz).abs() > 1e-4) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + REVERB_POST_EQ_FIELD_FREQ,
                                    nband.freq_hz,
                                );
                            }
                            if oband.is_none_or(|o| (o.gain_db - nband.gain_db).abs() > 1e-4) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + REVERB_POST_EQ_FIELD_GAIN,
                                    nband.gain_db,
                                );
                            }
                            if oband.is_none_or(|o| (o.q - nband.q).abs() > 1e-4) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + REVERB_POST_EQ_FIELD_Q,
                                    nband.q,
                                );
                            }
                        }
                        let ch_count = orv
                            .channel_participation
                            .len()
                            .max(nrv.channel_participation.len())
                            .min(crate::cue::MAX_SPATIAL_PARTICIPATION_CHANNELS);
                        for ch in 0..ch_count {
                            let ow = orv.channel_weight(ch);
                            let nw = nrv.channel_weight(ch);
                            if (ow - nw).abs() > 1e-4 {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    REVERB_PARAM_PARTICIPATION_BASE + ch as u32,
                                    nw,
                                );
                            }
                        }
                    }
                    (
                        CueInsertEffect::ResonanceSuppressor(os),
                        CueInsertEffect::ResonanceSuppressor(ns),
                    ) => {
                        if os.mode != ns.mode {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                SUP_PARAM_MODE,
                                ns.mode.to_index() as f32,
                            );
                        }
                        if os.quality != ns.quality {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                SUP_PARAM_QUALITY,
                                ns.quality.to_index() as f32,
                            );
                        }
                        if os.oversampling != ns.oversampling {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                SUP_PARAM_OVERSAMPLING,
                                ns.oversampling.to_index() as f32,
                            );
                        }
                        if (os.depth - ns.depth).abs() > 1e-4 {
                            Self::send_param_on(port, gen, node_index, SUP_PARAM_DEPTH, ns.depth);
                        }
                        if (os.sharpness - ns.sharpness).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                SUP_PARAM_SHARPNESS,
                                ns.sharpness,
                            );
                        }
                        if (os.selectivity - ns.selectivity).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                SUP_PARAM_SELECTIVITY,
                                ns.selectivity,
                            );
                        }
                        if (os.attack_ms - ns.attack_ms).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                SUP_PARAM_ATTACK_MS,
                                ns.attack_ms,
                            );
                        }
                        if (os.release_ms - ns.release_ms).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                SUP_PARAM_RELEASE_MS,
                                ns.release_ms,
                            );
                        }
                        if os.link_mode != ns.link_mode {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                SUP_PARAM_LINK,
                                ns.link_mode.to_index() as f32,
                            );
                        }
                        if (os.ms_balance - ns.ms_balance).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                SUP_PARAM_MS_BALANCE,
                                ns.ms_balance,
                            );
                        }
                        if os.delta != ns.delta {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                SUP_PARAM_DELTA,
                                if ns.delta { 1.0 } else { 0.0 },
                            );
                        }
                        if (os.trim_db - ns.trim_db).abs() > 1e-4 {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                SUP_PARAM_TRIM_DB,
                                ns.trim_db,
                            );
                        }
                        if (os.mix - ns.mix).abs() > 1e-4 {
                            Self::send_param_on(port, gen, node_index, SUP_PARAM_MIX, ns.mix);
                        }
                        if os.bands.len() != ns.bands.len() {
                            Self::send_param_on(
                                port,
                                gen,
                                node_index,
                                SUP_PARAM_BAND_COUNT,
                                ns.bands.len().min(crate::cue::MAX_SUPPRESSOR_BANDS) as f32,
                            );
                        }
                        for (idx, nband) in ns
                            .bands
                            .iter()
                            .take(crate::cue::MAX_SUPPRESSOR_BANDS)
                            .enumerate()
                        {
                            let base = SUP_PARAM_BAND_BASE + (idx as u32) * SUP_BAND_STRIDE;
                            let oband = os.bands.get(idx);
                            if oband.is_none_or(|o| o.enabled != nband.enabled) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + SUP_BAND_FIELD_ENABLED,
                                    if nband.enabled { 1.0 } else { 0.0 },
                                );
                            }
                            if oband.is_none_or(|o| o.filter_type != nband.filter_type) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + SUP_BAND_FIELD_TYPE,
                                    nband.filter_type.to_index() as f32,
                                );
                            }
                            if oband.is_none_or(|o| (o.freq_hz - nband.freq_hz).abs() > 1e-4) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + SUP_BAND_FIELD_FREQ,
                                    nband.freq_hz,
                                );
                            }
                            if oband.is_none_or(|o| {
                                (o.sensitivity_db - nband.sensitivity_db).abs() > 1e-4
                            }) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + SUP_BAND_FIELD_SENSITIVITY,
                                    nband.sensitivity_db,
                                );
                            }
                            if oband.is_none_or(|o| (o.q - nband.q).abs() > 1e-4) {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    base + SUP_BAND_FIELD_Q,
                                    nband.q,
                                );
                            }
                        }
                        let ch_count = os
                            .channel_participation
                            .len()
                            .max(ns.channel_participation.len())
                            .min(crate::cue::MAX_SPATIAL_PARTICIPATION_CHANNELS);
                        for ch in 0..ch_count {
                            let ow = os.channel_weight(ch);
                            let nw = ns.channel_weight(ch);
                            if (ow - nw).abs() > 1e-4 {
                                Self::send_param_on(
                                    port,
                                    gen,
                                    node_index,
                                    SUP_PARAM_PARTICIPATION_BASE + ch as u32,
                                    nw,
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
            self.installed = next_inserts;
            return;
        }

        if next_inserts.is_empty() {
            let next_gen = self.generation.saturating_add(1);
            if self
                .port
                .try_submit(DspCommand::Clear {
                    generation: next_gen,
                })
                .is_ok()
            {
                self.generation = next_gen;
                self.installed = next_inserts;
                self.dynamics_meters.clear();
                self.suppressor_spectra.clear();
            }
            return;
        }

        if let Ok((chain, meters, spectra)) = build_cue_insert_chain(self.spec, &next_inserts) {
            let next_gen = self.generation.saturating_add(1);
            if self
                .port
                .try_submit(DspCommand::Install {
                    generation: next_gen,
                    chain,
                })
                .is_ok()
            {
                self.generation = next_gen;
                self.installed = next_inserts;
                self.dynamics_meters = meters;
                self.suppressor_spectra = spectra;
            }
        }
    }
}

impl Drop for CueInsertControl {
    fn drop(&mut self) {
        self.drain_receipts();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::dsp::{DspFormat, DspNode, DspPrepareError, DspProcessor};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, ThreadId};

    struct Gain(f32);

    impl DspProcessor for Gain {
        fn prepare(&mut self, _spec: DspProcessSpec) -> Result<(), DspPrepareError> {
            Ok(())
        }

        fn set_parameter(&mut self, id: u32, value: f32) -> Result<(), DspParameterError> {
            if id != 0 {
                return Err(DspParameterError::Unsupported);
            }
            if !(0.0..=4.0).contains(&value) {
                return Err(DspParameterError::InvalidValue);
            }
            self.0 = value;
            Ok(())
        }

        fn process(&mut self, block: &mut DspAudioBlock<'_>) {
            for sample in block.samples_mut() {
                *sample *= self.0;
            }
        }
    }

    fn spec(channels: u16) -> DspProcessSpec {
        DspProcessSpec::new(DspFormat::new(48_000, channels).expect("format"), 8).expect("spec")
    }

    fn gain_chain(spec: DspProcessSpec, gain: f32) -> DspChain {
        DspChain::prepare(spec, vec![DspNode::new(Gain(gain))]).expect("chain")
    }

    fn ports(
        spec: DspProcessSpec,
        commands: usize,
        receipts: usize,
        budget: usize,
    ) -> (DspControlPort, DspRenderOwner) {
        prepare_control(
            spec,
            DspControlLimits::new(commands, receipts, budget).expect("limits"),
        )
    }

    fn submit(port: &mut DspControlPort, command: DspCommand) {
        assert!(port.try_submit(command).is_ok(), "command accepted");
    }

    fn install(port: &mut DspControlPort, generation: u64, chain: DspChain) {
        submit(port, DspCommand::Install { generation, chain });
    }

    fn receive(port: &mut DspControlPort) -> DspReceipt {
        port.try_receive().expect("receipt")
    }

    fn render(owner: &mut DspRenderOwner, spec: DspProcessSpec, samples: &mut [f32]) {
        let mut block = DspAudioBlock::new(samples, spec.format()).expect("block");
        owner.process_block(&mut block).expect("render");
    }

    #[test]
    fn rejects_zero_queue_capacity_and_budget() {
        assert!(DspControlLimits::new(0, 1, 1).is_none());
        assert!(DspControlLimits::new(1, 0, 1).is_none());
        assert!(DspControlLimits::new(1, 1, 0).is_none());
    }

    #[test]
    fn control_commands_are_fifo_and_bounded_per_block() {
        let spec = spec(6);
        let (mut port, mut owner) = ports(spec, 4, 4, 1);
        install(&mut port, 1, gain_chain(spec, 2.0));
        submit(
            &mut port,
            DspCommand::SetParameter {
                generation: 1,
                node_index: 0,
                parameter_id: 0,
                value: 3.0,
            },
        );
        submit(
            &mut port,
            DspCommand::SetBypass {
                generation: 1,
                node_index: 0,
                bypassed: true,
            },
        );
        for expected in [2.0, 3.0, 1.0] {
            let mut samples = [1.0; 6];
            render(&mut owner, spec, &mut samples);
            assert_eq!(samples, [expected; 6]);
            assert_eq!(receive(&mut port).result, Ok(()));
            assert!(matches!(port.try_receive(), Err(TryRecvError::Empty)));
        }
        submit(
            &mut port,
            DspCommand::SetBypass {
                generation: 1,
                node_index: 0,
                bypassed: false,
            },
        );
        let mut samples = [1.0; 6];
        render(&mut owner, spec, &mut samples);
        assert_eq!(samples, [3.0; 6]);
        assert_eq!(receive(&mut port).result, Ok(()));
    }

    #[test]
    fn full_command_queue_returns_original_prepared_chain() {
        let spec = spec(2);
        let (mut port, mut owner) = ports(spec, 1, 2, 1);
        install(&mut port, 1, gain_chain(spec, 2.0));
        let command = DspCommand::Install {
            generation: 2,
            chain: gain_chain(spec, 3.0),
        };
        let Err(TrySendError::Full(command)) = port.try_submit(command) else {
            panic!("full queue must return the unsent command");
        };
        let mut samples = [1.0; 2];
        render(&mut owner, spec, &mut samples);
        assert_eq!(samples, [2.0; 2]);
        submit(&mut port, command);
        render(&mut owner, spec, &mut samples);
        assert_eq!(samples, [6.0; 2]);
        assert_eq!(receive(&mut port).generation, 1);
        let receipt = receive(&mut port);
        assert_eq!(receipt.generation, 2);
        assert_eq!(receipt.returned.expect("old chain").generation, 1);
    }

    #[test]
    fn disconnected_command_queue_returns_original_chain() {
        let spec = spec(2);
        let (mut port, owner) = ports(spec, 1, 1, 1);
        drop(owner);
        let Err(TrySendError::Disconnected(DspCommand::Install { generation, chain })) = port
            .try_submit(DspCommand::Install {
                generation: 1,
                chain: gain_chain(spec, 2.0),
            })
        else {
            panic!("disconnected queue must return the original command");
        };
        assert_eq!(generation, 1);
        assert_eq!(chain.node_count(), 1);
    }

    #[test]
    fn stale_commands_cannot_modify_a_replacement_or_resurrect_a_cleared_chain() {
        let spec = spec(2);
        let (mut port, mut owner) = ports(spec, 8, 8, 8);
        install(&mut port, 1, gain_chain(spec, 2.0));
        install(&mut port, 2, gain_chain(spec, 3.0));
        submit(
            &mut port,
            DspCommand::SetParameter {
                generation: 1,
                node_index: 0,
                parameter_id: 0,
                value: 0.0,
            },
        );
        submit(
            &mut port,
            DspCommand::SetBypass {
                generation: 1,
                node_index: 0,
                bypassed: true,
            },
        );
        let mut samples = [1.0; 2];
        render(&mut owner, spec, &mut samples);
        assert_eq!(samples, [3.0; 2]);
        assert_eq!(receive(&mut port).result, Ok(()));
        assert_eq!(receive(&mut port).returned.expect("replaced").generation, 1);
        assert_eq!(
            receive(&mut port).result,
            Err(DspControlError::StaleGeneration)
        );
        assert_eq!(
            receive(&mut port).result,
            Err(DspControlError::StaleGeneration)
        );

        submit(&mut port, DspCommand::Clear { generation: 3 });
        install(&mut port, 2, gain_chain(spec, 4.0));
        submit(
            &mut port,
            DspCommand::SetBypass {
                generation: 3,
                node_index: 0,
                bypassed: false,
            },
        );
        let mut samples = [1.0; 2];
        render(&mut owner, spec, &mut samples);
        assert_eq!(samples, [1.0; 2]);
        assert_eq!(receive(&mut port).returned.expect("cleared").generation, 2);
        let rejected = receive(&mut port);
        assert_eq!(rejected.result, Err(DspControlError::StaleGeneration));
        assert_eq!(rejected.returned.expect("rejected").generation, 2);
        assert_eq!(
            receive(&mut port).result,
            Err(DspControlError::NoActiveChain)
        );
    }

    #[test]
    fn incompatible_replacement_returns_ownership_and_keeps_current_chain() {
        let spec = spec(6);
        let (mut port, mut owner) = ports(spec, 2, 2, 2);
        install(&mut port, 1, gain_chain(spec, 2.0));
        let stereo =
            DspProcessSpec::new(DspFormat::new(48_000, 2).expect("format"), 8).expect("spec");
        install(&mut port, 2, gain_chain(stereo, 3.0));
        let mut samples = [1.0; 6];
        render(&mut owner, spec, &mut samples);
        assert_eq!(samples, [2.0; 6]);
        assert_eq!(receive(&mut port).result, Ok(()));
        let rejected = receive(&mut port);
        assert_eq!(rejected.result, Err(DspControlError::IncompatibleSpec));
        assert_eq!(rejected.returned.expect("rejected").chain.spec(), stereo);
    }

    #[test]
    fn parameter_rejections_do_not_change_audio() {
        let spec = spec(2);
        let (mut port, mut owner) = ports(spec, 8, 8, 8);
        install(&mut port, 1, gain_chain(spec, 2.0));
        for (node_index, parameter_id, value) in [
            (0, 0, f32::NAN),
            (0, 0, f32::INFINITY),
            (0, 0, -1.0),
            (0, 99, 1.0),
            (4, 0, 1.0),
        ] {
            submit(
                &mut port,
                DspCommand::SetParameter {
                    generation: 1,
                    node_index,
                    parameter_id,
                    value,
                },
            );
        }
        submit(
            &mut port,
            DspCommand::SetBypass {
                generation: 1,
                node_index: 4,
                bypassed: true,
            },
        );
        let mut samples = [1.0; 2];
        render(&mut owner, spec, &mut samples);
        assert_eq!(samples, [2.0; 2]);
        assert_eq!(receive(&mut port).result, Ok(()));
        for error in [
            DspParameterError::NonFinite,
            DspParameterError::NonFinite,
            DspParameterError::InvalidValue,
            DspParameterError::Unsupported,
            DspParameterError::UnknownNode,
        ] {
            assert_eq!(
                receive(&mut port).result,
                Err(DspControlError::Parameter(error))
            );
        }
        assert_eq!(receive(&mut port).result, Err(DspControlError::UnknownNode));
    }

    #[test]
    fn full_receipt_queue_retains_old_chain_and_defers_next_command() {
        let spec = spec(2);
        let (mut port, mut owner) = ports(spec, 3, 1, 3);
        install(&mut port, 1, gain_chain(spec, 2.0));
        install(&mut port, 2, gain_chain(spec, 3.0));
        install(&mut port, 3, gain_chain(spec, 4.0));

        for _ in 0..2 {
            let mut samples = [1.0; 2];
            render(&mut owner, spec, &mut samples);
            assert_eq!(samples, [3.0; 2]);
        }
        assert_eq!(receive(&mut port).generation, 1);

        let mut samples = [1.0; 2];
        render(&mut owner, spec, &mut samples);
        assert_eq!(samples, [4.0; 2]);
        let receipt = receive(&mut port);
        assert_eq!(receipt.generation, 2);
        assert_eq!(receipt.returned.expect("retired").generation, 1);

        let mut samples = [1.0; 2];
        render(&mut owner, spec, &mut samples);
        assert_eq!(samples, [4.0; 2]);
        let receipt = receive(&mut port);
        assert_eq!(receipt.generation, 3);
        assert_eq!(receipt.returned.expect("retired").generation, 2);
    }

    struct DropProbe(Arc<Mutex<Vec<ThreadId>>>);

    impl DspProcessor for DropProbe {
        fn prepare(&mut self, _spec: DspProcessSpec) -> Result<(), DspPrepareError> {
            Ok(())
        }

        fn process(&mut self, _block: &mut DspAudioBlock<'_>) {}
    }

    impl Drop for DropProbe {
        fn drop(&mut self) {
            self.0
                .lock()
                .expect("drop log")
                .push(thread::current().id());
        }
    }

    fn tracked_chain(spec: DspProcessSpec, drops: &Arc<Mutex<Vec<ThreadId>>>) -> DspChain {
        DspChain::prepare(spec, vec![DspNode::new(DropProbe(drops.clone()))]).expect("chain")
    }

    #[test]
    fn rejected_replaced_and_cleared_payloads_drop_on_control_thread_only() {
        let spec = spec(2);
        let drops = Arc::new(Mutex::new(Vec::new()));
        let (mut port, owner) = ports(spec, 4, 4, 4);
        install(&mut port, 1, tracked_chain(spec, &drops));
        install(&mut port, 1, tracked_chain(spec, &drops));
        install(&mut port, 2, tracked_chain(spec, &drops));
        submit(&mut port, DspCommand::Clear { generation: 3 });

        let owner = thread::spawn(move || {
            let mut owner = owner;
            render(&mut owner, spec, &mut [1.0; 2]);
            owner
        })
        .join()
        .expect("render owner returned to control");
        assert!(drops.lock().expect("drop log").is_empty());
        for _ in 0..4 {
            drop(receive(&mut port));
        }
        drop(owner);
        assert_eq!(
            *drops.lock().expect("drop log"),
            vec![thread::current().id(); 3]
        );
    }

    #[test]
    fn disconnected_receipt_queue_retains_pending_active_and_queued_chains() {
        let spec = spec(2);
        let drops = Arc::new(Mutex::new(Vec::new()));
        let (mut port, mut owner) = ports(spec, 3, 1, 3);
        install(&mut port, 1, tracked_chain(spec, &drops));
        render(&mut owner, spec, &mut [1.0; 2]);
        drop(receive(&mut port));
        install(&mut port, 2, tracked_chain(spec, &drops));
        install(&mut port, 3, tracked_chain(spec, &drops));
        drop(port);

        let owner = thread::spawn(move || {
            for _ in 0..3 {
                render(&mut owner, spec, &mut [1.0; 2]);
            }
            owner
        })
        .join()
        .expect("render owner returned to control");
        assert!(drops.lock().expect("drop log").is_empty());
        // Owner teardown, including the pending retirement and unread command,
        // happens outside the callback.
        drop(owner);
        assert_eq!(
            *drops.lock().expect("drop log"),
            vec![thread::current().id(); 3]
        );
    }

    #[test]
    fn invalid_block_does_not_consume_commands() {
        let spec = spec(2);
        let (mut port, mut owner) = ports(spec, 1, 1, 1);
        install(&mut port, 1, gain_chain(spec, 2.0));
        let mut samples = [1.0; 2];
        let mut block = DspAudioBlock::new(
            &mut samples,
            DspFormat::new(44_100, 2).expect("other sample rate"),
        )
        .expect("block");
        assert!(matches!(
            owner.process_block(&mut block),
            Err(DspProcessError::FormatMismatch { .. })
        ));
        assert!(matches!(port.try_receive(), Err(TryRecvError::Empty)));
        render(&mut owner, spec, &mut samples);
        assert_eq!(samples, [2.0; 2]);
        assert_eq!(receive(&mut port).result, Ok(()));
    }

    #[test]
    fn zero_frame_boundary_can_apply_commands_without_processing_samples() {
        let spec = spec(6);
        let (mut port, mut owner) = ports(spec, 2, 2, 1);
        install(&mut port, 1, gain_chain(spec, 2.0));
        render(&mut owner, spec, &mut []);
        assert_eq!(receive(&mut port).result, Ok(()));
        let mut samples = [1.0; 6];
        render(&mut owner, spec, &mut samples);
        assert_eq!(samples, [2.0; 6]);
    }

    #[test]
    fn full_receipt_queue_keeps_retirement_alive_until_control_drain() {
        let spec = spec(2);
        let drops = Arc::new(Mutex::new(Vec::new()));
        let (mut port, owner) = ports(spec, 3, 1, 3);
        install(&mut port, 1, tracked_chain(spec, &drops));
        install(&mut port, 2, tracked_chain(spec, &drops));
        install(&mut port, 3, tracked_chain(spec, &drops));

        let mut owner = thread::spawn(move || {
            let mut owner = owner;
            for _ in 0..3 {
                render(&mut owner, spec, &mut [1.0; 2]);
            }
            owner
        })
        .join()
        .expect("render owner returned to control");
        assert!(drops.lock().expect("drop log").is_empty());
        assert_eq!(receive(&mut port).generation, 1);

        // These calls are on the control/test thread. The first publishes the
        // pending retirement and consumes the final install; the second
        // publishes its receipt after control has drained the previous one.
        render(&mut owner, spec, &mut [1.0; 2]);
        let receipt = receive(&mut port);
        assert_eq!(receipt.generation, 2);
        drop(receipt);
        render(&mut owner, spec, &mut [1.0; 2]);
        let receipt = receive(&mut port);
        assert_eq!(receipt.generation, 3);
        drop(receipt);
        assert_eq!(
            *drops.lock().expect("drop log"),
            vec![thread::current().id(); 2]
        );
        drop(owner);
        assert_eq!(
            *drops.lock().expect("drop log"),
            vec![thread::current().id(); 3]
        );
    }

    #[test]
    fn default_parameter_handler_rejects_unsupported_updates() {
        let spec = spec(2);
        let drops = Arc::new(Mutex::new(Vec::new()));
        let (mut port, mut owner) = ports(spec, 2, 2, 2);
        install(&mut port, 1, tracked_chain(spec, &drops));
        submit(
            &mut port,
            DspCommand::SetParameter {
                generation: 1,
                node_index: 0,
                parameter_id: 0,
                value: 1.0,
            },
        );
        render(&mut owner, spec, &mut [1.0; 2]);
        assert_eq!(receive(&mut port).result, Ok(()));
        assert_eq!(
            receive(&mut port).result,
            Err(DspControlError::Parameter(DspParameterError::Unsupported))
        );
    }
}
