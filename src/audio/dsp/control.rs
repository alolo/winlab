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

use super::parametric_eq::{
    eq_band_param_id, ParametricEqProcessor, EQ_BAND_FIELD_ENABLED, EQ_BAND_FIELD_FREQ_HZ,
    EQ_BAND_FIELD_GAIN_DB, EQ_BAND_FIELD_Q, EQ_PARAM_GLOBAL_BYPASS, EQ_PARAM_POLARITY,
};
use super::{DspAudioBlock, DspChain, DspNode, DspParameterError, DspProcessError, DspProcessSpec};
use crate::cue::{CueInsertEffect, CueInsertSlot, ParametricEqSettings};
use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError, TrySendError};
use std::num::NonZeroUsize;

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
        },
    )
}

impl DspRenderOwner {
    pub fn has_active_chain(&self) -> bool {
        self.active.is_some()
    }

    pub fn service_commands_now(&mut self) {
        self.service_commands();
    }

    pub fn take_active_for_reaper(&mut self) -> Option<DspChain> {
        self.active.take()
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

pub fn normalize_cue_inserts(inserts: &mut [CueInsertSlot]) {
    for slot in inserts {
        match &mut slot.effect {
            CueInsertEffect::ParametricEq(eq) => eq.normalize(),
        }
    }
}

fn build_cue_insert_chain(
    spec: DspProcessSpec,
    inserts: &[CueInsertSlot],
) -> Result<DspChain, super::DspChainBuildError> {
    let mut nodes = Vec::with_capacity(inserts.len());
    for slot in inserts {
        match &slot.effect {
            CueInsertEffect::ParametricEq(eq) => {
                nodes.push(DspNode::new(ParametricEqProcessor::new(
                    eq.clone(),
                    slot.bypass,
                )));
            }
        }
    }
    DspChain::prepare(spec, nodes)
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
                }
        })
}

/// Control-thread owner for one live Cue Insert chain.
///
/// Continuous parameter edits (dragging EQ bands, toggling bypass or polarity)
/// translate to bounded `SetParameter` commands without rebuilding the chain.
/// Structural edits rebuild and prepare a replacement chain off the audio
/// thread and swap ownership cleanly, destroying retired chains via receipts.
pub struct CueInsertControl {
    spec: DspProcessSpec,
    port: DspControlPort,
    generation: u64,
    installed: Vec<CueInsertSlot>,
}

impl CueInsertControl {
    pub fn new(
        spec: DspProcessSpec,
        mut initial_inserts: Vec<CueInsertSlot>,
    ) -> (Self, DspRenderOwner) {
        normalize_cue_inserts(&mut initial_inserts);
        let limits = DspControlLimits::new(128, 128, 32).expect("non-zero DSP control limits");
        let (port, mut owner) = prepare_control(spec, limits);
        let mut control = Self {
            spec,
            port,
            generation: 0,
            installed: Vec::new(),
        };
        if !initial_inserts.is_empty() {
            control.apply_inserts(initial_inserts);
            owner.service_commands_now();
        }
        (control, owner)
    }

    pub fn drain_receipts(&mut self) {
        while let Ok(receipt) = self.port.try_receive() {
            drop(receipt);
        }
    }

    pub fn apply_inserts(&mut self, mut next_inserts: Vec<CueInsertSlot>) {
        self.drain_receipts();
        normalize_cue_inserts(&mut next_inserts);

        if self.installed == next_inserts {
            return;
        }

        if !self.installed.is_empty() && inserts_topology_matches(&self.installed, &next_inserts) {
            for (node_index, (old_slot, new_slot)) in
                self.installed.iter().zip(&next_inserts).enumerate()
            {
                if old_slot.bypass != new_slot.bypass {
                    let _ = self.port.try_submit(DspCommand::SetParameter {
                        generation: self.generation,
                        node_index,
                        parameter_id: EQ_PARAM_GLOBAL_BYPASS,
                        value: if new_slot.bypass { 1.0 } else { 0.0 },
                    });
                }
                match (&old_slot.effect, &new_slot.effect) {
                    (
                        CueInsertEffect::ParametricEq(old_eq),
                        CueInsertEffect::ParametricEq(new_eq),
                    ) => {
                        if old_eq.invert_polarity != new_eq.invert_polarity {
                            let _ = self.port.try_submit(DspCommand::SetParameter {
                                generation: self.generation,
                                node_index,
                                parameter_id: EQ_PARAM_POLARITY,
                                value: if new_eq.invert_polarity { 1.0 } else { 0.0 },
                            });
                        }
                        for (band_index, (ob, nb)) in
                            old_eq.bands.iter().zip(&new_eq.bands).enumerate()
                        {
                            if ob.enabled != nb.enabled {
                                if let Some(param_id) =
                                    eq_band_param_id(band_index, EQ_BAND_FIELD_ENABLED)
                                {
                                    let _ = self.port.try_submit(DspCommand::SetParameter {
                                        generation: self.generation,
                                        node_index,
                                        parameter_id: param_id,
                                        value: if nb.enabled { 1.0 } else { 0.0 },
                                    });
                                }
                            }
                            if (ob.freq_hz - nb.freq_hz).abs() > 1e-4 {
                                if let Some(param_id) =
                                    eq_band_param_id(band_index, EQ_BAND_FIELD_FREQ_HZ)
                                {
                                    let _ = self.port.try_submit(DspCommand::SetParameter {
                                        generation: self.generation,
                                        node_index,
                                        parameter_id: param_id,
                                        value: nb.freq_hz,
                                    });
                                }
                            }
                            if (ob.gain_db - nb.gain_db).abs() > 1e-4 {
                                if let Some(param_id) =
                                    eq_band_param_id(band_index, EQ_BAND_FIELD_GAIN_DB)
                                {
                                    let _ = self.port.try_submit(DspCommand::SetParameter {
                                        generation: self.generation,
                                        node_index,
                                        parameter_id: param_id,
                                        value: nb.gain_db,
                                    });
                                }
                            }
                            if (ob.q - nb.q).abs() > 1e-4 {
                                if let Some(param_id) =
                                    eq_band_param_id(band_index, EQ_BAND_FIELD_Q)
                                {
                                    let _ = self.port.try_submit(DspCommand::SetParameter {
                                        generation: self.generation,
                                        node_index,
                                        parameter_id: param_id,
                                        value: nb.q,
                                    });
                                }
                            }
                        }
                    }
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
            }
            return;
        }

        if let Ok(chain) = build_cue_insert_chain(self.spec, &next_inserts) {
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
