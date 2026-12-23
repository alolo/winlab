//! Foundational, format-aware DSP processing contracts for TaSQ.
//!
//! This module establishes the processor/block/serial-chain contract,
//! isolated control transport, and native built-in processors.
//!
//! # Threading contract
//!
//! - Build a chain and call [`DspProcessor::prepare`] on a control/preparation
//!   thread, never from an audio callback.
//! - Call [`DspChain::process`] from the render owner only. The chain processes
//!   an existing interleaved buffer in place and performs no allocation,
//!   locking, waiting, logging, I/O, or resource destruction itself.
//! - A processor's `process` implementation has the same real-time restrictions.
//! - Do not mutate a render-owned chain from the GUI/control thread. Deliver
//!   edits through the bounded control port.
//! - Build replacement chains off the render path and return replaced chains
//!   to the control owner for destruction off the render path.

pub mod control;
pub mod delay;
pub mod dynamics;
pub mod parametric_eq;
pub mod reverb;
pub mod rta;
pub mod suppressor;

use std::num::{NonZeroU16, NonZeroU32, NonZeroUsize};

/// Upper bound for reported processor latency in frames.
///
/// Parallel buses use this to size their delay-compensation rings without
/// allocating on the render path. The Resonance Suppressor's largest lookahead
/// is 4095 frames (`Ultra` quality, 4096-point STFT).
pub const MAX_DSP_LATENCY_FRAMES: usize = 4096;

/// Audio format used by one prepared DSP chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DspFormat {
    sample_rate: NonZeroU32,
    channels: NonZeroU16,
}

impl DspFormat {
    /// Creates a format when both sample rate and channel count are non-zero.
    pub fn new(sample_rate_hz: u32, channels: u16) -> Option<Self> {
        Some(Self {
            sample_rate: NonZeroU32::new(sample_rate_hz)?,
            channels: NonZeroU16::new(channels)?,
        })
    }

    pub fn sample_rate_hz(self) -> u32 {
        self.sample_rate.get()
    }

    pub fn channels(self) -> u16 {
        self.channels.get()
    }
}

/// Immutable preparation limits shared by every processor in a chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DspProcessSpec {
    format: DspFormat,
    max_block_frames: NonZeroUsize,
}

impl DspProcessSpec {
    pub fn new(format: DspFormat, max_block_frames: usize) -> Option<Self> {
        Some(Self {
            format,
            max_block_frames: NonZeroUsize::new(max_block_frames)?,
        })
    }

    pub fn format(self) -> DspFormat {
        self.format
    }

    pub fn max_block_frames(self) -> usize {
        self.max_block_frames.get()
    }
}

/// A borrowed, interleaved, in-place audio block.
///
/// The block owns no memory. Its sample count must contain complete frames for
/// the supplied channel count. A zero-frame block is valid and is a no-op for
/// a prepared chain.
pub struct DspAudioBlock<'a> {
    samples: &'a mut [f32],
    format: DspFormat,
}

impl<'a> DspAudioBlock<'a> {
    pub fn new(samples: &'a mut [f32], format: DspFormat) -> Result<Self, DspBlockError> {
        let channels = format.channels() as usize;
        if !samples.len().is_multiple_of(channels) {
            return Err(DspBlockError::IncompleteInterleavedFrame {
                sample_count: samples.len(),
                channel_count: channels,
            });
        }

        Ok(Self { samples, format })
    }

    pub fn format(&self) -> DspFormat {
        self.format
    }

    pub fn channels(&self) -> usize {
        self.format.channels() as usize
    }

    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels()
    }

    #[allow(dead_code)]
    pub fn samples(&self) -> &[f32] {
        self.samples
    }

    pub fn samples_mut(&mut self) -> &mut [f32] {
        self.samples
    }

    /// Returns one complete interleaved frame, or `None` when out of range.
    #[allow(dead_code)]
    pub fn frame(&self, frame_index: usize) -> Option<&[f32]> {
        let channels = self.channels();
        let start = frame_index.checked_mul(channels)?;
        let end = start.checked_add(channels)?;
        self.samples.get(start..end)
    }

    /// Returns one mutable complete interleaved frame, or `None` when out of range.
    #[allow(dead_code)]
    pub fn frame_mut(&mut self, frame_index: usize) -> Option<&mut [f32]> {
        let channels = self.channels();
        let start = frame_index.checked_mul(channels)?;
        let end = start.checked_add(channels)?;
        self.samples.get_mut(start..end)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DspBlockError {
    IncompleteInterleavedFrame {
        sample_count: usize,
        channel_count: usize,
    },
}

/// Preparation errors returned by an effect before it is installed in a chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DspPrepareError {
    UnsupportedFormat,
    #[allow(dead_code)]
    InvalidConfiguration,
}

/// A processor is prepared off the render path and processes blocks in place.
pub trait DspProcessor: Send {
    /// Allocate and initialize all format-dependent state here.
    ///
    /// This method is called by [`DspChain::prepare`] on a control/preparation
    /// thread. Implementations may allocate here, but must not retain borrowed
    /// data from the supplied spec.
    fn prepare(&mut self, spec: DspProcessSpec) -> Result<(), DspPrepareError>;

    /// Apply a scalar parameter update at a render block boundary.
    ///
    /// The same real-time restrictions as `process` apply. The processor
    /// validates its parameter IDs and ranges. On rejection it leaves its
    /// state unchanged. Parameter smoothing is the processor's responsibility;
    /// changes requiring preparation must use a replacement chain instead.
    fn set_parameter(&mut self, _id: u32, _value: f32) -> Result<(), DspParameterError> {
        Err(DspParameterError::Unsupported)
    }

    /// Process one complete interleaved block in place.
    ///
    /// This method runs on the render path. Implementations must not allocate,
    /// acquire locks, wait, log, perform I/O, or destroy resources. The block
    /// format matches the spec passed to `prepare`, and its frame count never
    /// exceeds `max_block_frames`.
    fn process(&mut self, block: &mut DspAudioBlock<'_>);

    /// Reset internal delay lines and filter states to silence without reallocating.
    fn reset_state(&mut self) {}

    /// Return `true` when internal filter/delay state has decayed below silence threshold.
    fn is_quiescent(&self) -> bool {
        true
    }

    /// Return `true` if this processor can emit a spatial tail (e.g. Delay/Reverb)
    /// that should finish ringing out after Cue EOF / Stop.
    fn has_tail(&self) -> bool {
        false
    }

    /// Processing latency in frames introduced by this processor.
    ///
    /// Zero means sample-aligned passthrough. Serial cue insert chains may
    /// report non-zero latency; parallel buses (FX Returns) must compensate it
    /// so the dry signal and the processed copy stay phase-aligned.
    fn latency_frames(&self) -> usize {
        0
    }
}

/// Rejection of a scalar parameter update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DspParameterError {
    UnknownNode,
    Unsupported,
    NonFinite,
    #[allow(dead_code)]
    InvalidValue,
}

/// One prepared processor and its render-owned bypass state.
pub struct DspNode {
    processor: Box<dyn DspProcessor>,
    bypassed: bool,
}

impl DspNode {
    pub fn new<P>(processor: P) -> Self
    where
        P: DspProcessor + 'static,
    {
        Self {
            processor: Box::new(processor),
            bypassed: false,
        }
    }

    #[allow(dead_code)]
    pub fn with_bypass<P>(processor: P, bypassed: bool) -> Self
    where
        P: DspProcessor + 'static,
    {
        Self {
            processor: Box::new(processor),
            bypassed,
        }
    }

    pub fn is_bypassed(&self) -> bool {
        self.bypassed
    }

    /// Changes bypass on the thread that owns the render chain.
    ///
    /// GUI/control code must not call this on a shared render-owned chain;
    /// use the DSP control port to deliver live changes.
    pub fn set_bypassed(&mut self, bypassed: bool) {
        self.bypassed = bypassed;
    }
}

/// A prepared serial chain. Nodes run in insertion order, in place.
pub struct DspChain {
    spec: DspProcessSpec,
    nodes: Vec<DspNode>,
}

impl DspChain {
    /// Prepares every node before the chain can be used by a render owner.
    ///
    /// Call this outside the audio callback. If preparation fails, the partial
    /// chain is dropped on the calling thread.
    pub fn prepare(
        spec: DspProcessSpec,
        mut nodes: Vec<DspNode>,
    ) -> Result<Self, DspChainBuildError> {
        for (node_index, node) in nodes.iter_mut().enumerate() {
            node.processor
                .prepare(spec)
                .map_err(|source| DspChainBuildError { node_index, source })?;
        }

        Ok(Self { spec, nodes })
    }

    pub fn spec(&self) -> DspProcessSpec {
        self.spec
    }

    #[allow(dead_code)]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn set_node_bypassed(&mut self, node_index: usize, bypassed: bool) -> bool {
        let Some(node) = self.nodes.get_mut(node_index) else {
            return false;
        };
        node.set_bypassed(bypassed);
        true
    }

    pub fn set_node_parameter(
        &mut self,
        node_index: usize,
        id: u32,
        value: f32,
    ) -> Result<(), DspParameterError> {
        let node = self
            .nodes
            .get_mut(node_index)
            .ok_or(DspParameterError::UnknownNode)?;
        if !value.is_finite() {
            return Err(DspParameterError::NonFinite);
        }
        node.processor.set_parameter(id, value)
    }

    /// Processes a block without allocating or taking locks.
    ///
    /// The caller must handle a format/size error without logging or otherwise
    /// performing non-real-time work from the audio callback.
    #[inline]
    pub fn process(&mut self, block: &mut DspAudioBlock<'_>) -> Result<(), DspProcessError> {
        self.process_from(block, 0)
    }

    /// Processes nodes in `start_inclusive..nodes.len()`.
    #[inline]
    pub fn process_from(
        &mut self,
        block: &mut DspAudioBlock<'_>,
        start_inclusive: usize,
    ) -> Result<(), DspProcessError> {
        self.spec.validate_block(block)?;
        if block.frames() == 0 || start_inclusive >= self.nodes.len() {
            return Ok(());
        }

        for node in &mut self.nodes[start_inclusive..] {
            if !node.is_bypassed() {
                node.processor.process(block);
            }
        }

        Ok(())
    }

    /// Processes nodes in `0..end_exclusive`.
    #[inline]
    pub fn process_until(
        &mut self,
        block: &mut DspAudioBlock<'_>,
        end_exclusive: usize,
    ) -> Result<(), DspProcessError> {
        self.spec.validate_block(block)?;
        let limit = end_exclusive.min(self.nodes.len());
        if block.frames() == 0 || limit == 0 {
            return Ok(());
        }

        for node in &mut self.nodes[..limit] {
            if !node.is_bypassed() {
                node.processor.process(block);
            }
        }

        Ok(())
    }

    /// Total latency of all non-bypassed processors in this serial chain.
    #[inline]
    pub fn latency_frames(&self) -> usize {
        self.nodes
            .iter()
            .filter(|node| !node.is_bypassed())
            .map(|node| node.processor.latency_frames())
            .sum()
    }

    /// Index of the first non-bypassed spatial tail node (Delay / Reverb), if any.
    #[inline]
    pub fn first_tail_node_index(&self) -> Option<usize> {
        self.nodes
            .iter()
            .position(|node| !node.is_bypassed() && node.processor.has_tail())
    }

    pub fn reset_all(&mut self) {
        for node in &mut self.nodes {
            node.processor.reset_state();
        }
    }

    pub fn is_quiescent(&self) -> bool {
        self.nodes
            .iter()
            .all(|node| node.is_bypassed() || node.processor.is_quiescent())
    }
}

impl DspProcessSpec {
    fn validate_block(self, block: &DspAudioBlock<'_>) -> Result<(), DspProcessError> {
        if block.format() != self.format() {
            return Err(DspProcessError::FormatMismatch {
                expected: self.format(),
                actual: block.format(),
            });
        }

        let actual_frames = block.frames();
        let max_frames = self.max_block_frames();
        if actual_frames > max_frames {
            return Err(DspProcessError::BlockTooLarge {
                max_frames,
                actual_frames,
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DspChainBuildError {
    pub node_index: usize,
    pub source: DspPrepareError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DspProcessError {
    FormatMismatch {
        expected: DspFormat,
        actual: DspFormat,
    },
    BlockTooLarge {
        max_frames: usize,
        actual_frames: usize,
    },
}

#[cfg(test)]
mod tests {
    use super::{
        DspAudioBlock, DspChain, DspFormat, DspNode, DspPrepareError, DspProcessError,
        DspProcessSpec, DspProcessor,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct MultiplyProcessor {
        factor: f32,
        prepare_count: Arc<AtomicUsize>,
    }

    impl DspProcessor for MultiplyProcessor {
        fn prepare(&mut self, _spec: DspProcessSpec) -> Result<(), DspPrepareError> {
            self.prepare_count.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }

        fn process(&mut self, block: &mut DspAudioBlock<'_>) {
            for sample in block.samples_mut() {
                *sample *= self.factor;
            }
        }
    }

    struct LatencyProcessor(usize);

    impl DspProcessor for LatencyProcessor {
        fn prepare(&mut self, _spec: DspProcessSpec) -> Result<(), DspPrepareError> {
            Ok(())
        }

        fn process(&mut self, _block: &mut DspAudioBlock<'_>) {}

        fn latency_frames(&self) -> usize {
            self.0
        }
    }

    struct AddProcessor(f32);

    impl DspProcessor for AddProcessor {
        fn prepare(&mut self, _spec: DspProcessSpec) -> Result<(), DspPrepareError> {
            Ok(())
        }

        fn process(&mut self, block: &mut DspAudioBlock<'_>) {
            for sample in block.samples_mut() {
                *sample += self.0;
            }
        }
    }

    fn spec(channels: u16, max_frames: usize) -> DspProcessSpec {
        DspProcessSpec::new(
            DspFormat::new(48_000, channels).expect("test format must be valid"),
            max_frames,
        )
        .expect("test process spec must be valid")
    }

    #[test]
    fn format_rejects_zero_sample_rate_or_channels() {
        assert_eq!(
            DspFormat::new(48_000, 6).expect("format").sample_rate_hz(),
            48_000
        );
        assert!(DspFormat::new(0, 2).is_none());
        assert!(DspFormat::new(48_000, 0).is_none());
        assert!(DspProcessSpec::new(DspFormat::new(48_000, 2).expect("valid format"), 0).is_none());
    }

    #[test]
    fn block_rejects_incomplete_interleaved_frame() {
        let mut samples = [0.0_f32; 3];
        let format = DspFormat::new(48_000, 2).expect("valid format");
        assert!(DspAudioBlock::new(&mut samples, format).is_err());
    }

    #[test]
    fn block_reports_complete_frames_and_exposes_frame_slices() {
        let mut samples = [0.0_f32, 0.1, 0.2, 0.3, 0.4, 0.5];
        let format = DspFormat::new(48_000, 2).expect("valid format");
        let mut block = DspAudioBlock::new(&mut samples, format).expect("aligned block");

        assert_eq!(block.frames(), 3);
        assert_eq!(block.frame(1), Some(&[0.2_f32, 0.3_f32][..]));
        block.frame_mut(2).expect("frame exists")[1] = 0.9;
        assert_eq!(block.samples(), &[0.0, 0.1, 0.2, 0.3, 0.4, 0.9]);
        assert!(block.frame(3).is_none());
    }

    #[test]
    fn chain_prepares_nodes_and_processes_them_in_order() {
        let prepare_count = Arc::new(AtomicUsize::new(0));
        let chain = DspChain::prepare(
            spec(2, 16),
            vec![
                DspNode::new(MultiplyProcessor {
                    factor: 2.0,
                    prepare_count: prepare_count.clone(),
                }),
                DspNode::new(AddProcessor(1.0)),
            ],
        )
        .expect("chain should prepare");
        assert_eq!(prepare_count.load(Ordering::Relaxed), 1);
        assert_eq!(chain.node_count(), 2);

        let mut samples = [1.0_f32, -1.0, 0.5, -0.5];
        let mut block = DspAudioBlock::new(
            &mut samples,
            DspFormat::new(48_000, 2).expect("valid format"),
        )
        .expect("aligned block");
        let mut chain = chain;
        chain.process(&mut block).expect("matching block");

        assert_eq!(block.samples(), &[3.0, -1.0, 2.0, 0.0]);
    }

    #[test]
    fn bypassed_node_is_skipped_without_changing_chain_order() {
        let mut chain = DspChain::prepare(
            spec(1, 8),
            vec![
                DspNode::with_bypass(AddProcessor(10.0), true),
                DspNode::new(MultiplyProcessor {
                    factor: 2.0,
                    prepare_count: Arc::new(AtomicUsize::new(0)),
                }),
            ],
        )
        .expect("chain should prepare");

        assert!(chain.set_node_bypassed(0, true));
        assert!(!chain.set_node_bypassed(10, false));

        let mut samples = [2.0_f32, 3.0];
        let mut block = DspAudioBlock::new(
            &mut samples,
            DspFormat::new(48_000, 1).expect("valid format"),
        )
        .expect("aligned block");
        chain.process(&mut block).expect("matching block");

        assert_eq!(block.samples(), &[4.0, 6.0]);
    }

    #[test]
    fn chain_reports_summed_latency_and_ignores_bypassed_nodes() {
        let mut chain = DspChain::prepare(
            spec(1, 8),
            vec![
                DspNode::new(LatencyProcessor(7)),
                DspNode::with_bypass(LatencyProcessor(11), true),
                DspNode::new(LatencyProcessor(5)),
            ],
        )
        .expect("chain should prepare");

        assert_eq!(chain.latency_frames(), 12);
        assert!(chain.set_node_bypassed(0, true));
        assert_eq!(chain.latency_frames(), 5);
    }

    #[test]
    fn chain_rejects_a_different_audio_format() {
        let mut chain = DspChain::prepare(spec(2, 8), Vec::new()).expect("empty chain");
        let mut samples = [0.0_f32; 4];
        let mut block = DspAudioBlock::new(
            &mut samples,
            DspFormat::new(44_100, 2).expect("valid format"),
        )
        .expect("aligned block");

        assert!(matches!(
            chain.process(&mut block),
            Err(DspProcessError::FormatMismatch { .. })
        ));
    }

    #[test]
    fn chain_rejects_a_block_larger_than_its_prepared_limit() {
        let mut chain = DspChain::prepare(spec(2, 1), Vec::new()).expect("empty chain");
        let mut samples = [0.0_f32; 4];
        let mut block = DspAudioBlock::new(
            &mut samples,
            DspFormat::new(48_000, 2).expect("valid format"),
        )
        .expect("aligned block");

        assert_eq!(
            chain.process(&mut block),
            Err(DspProcessError::BlockTooLarge {
                max_frames: 1,
                actual_frames: 2,
            })
        );
    }

    #[test]
    fn empty_chain_is_a_passthrough() {
        let mut chain = DspChain::prepare(spec(2, 8), Vec::new()).expect("empty chain");
        let mut samples = [0.25_f32, -0.25, 0.5, -0.5];
        let mut block = DspAudioBlock::new(
            &mut samples,
            DspFormat::new(48_000, 2).expect("valid format"),
        )
        .expect("aligned block");

        chain.process(&mut block).expect("matching block");
        assert_eq!(block.samples(), &[0.25, -0.25, 0.5, -0.5]);
    }

    #[test]
    fn zero_frame_block_does_not_invoke_processors() {
        struct CountProcess(Arc<AtomicUsize>);
        impl DspProcessor for CountProcess {
            fn prepare(&mut self, _spec: DspProcessSpec) -> Result<(), DspPrepareError> {
                Ok(())
            }

            fn process(&mut self, _block: &mut DspAudioBlock<'_>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let calls = Arc::new(AtomicUsize::new(0));
        let format = spec(6, 8).format();
        let mut chain =
            DspChain::prepare(spec(6, 8), vec![DspNode::new(CountProcess(calls.clone()))])
                .expect("chain");
        let mut samples = [];
        let mut block = DspAudioBlock::new(&mut samples, format).expect("empty block");
        chain.process(&mut block).expect("zero frames");
        assert_eq!(calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn preparation_errors_preserve_the_failing_node_and_reason() {
        struct Reject(DspPrepareError);
        impl DspProcessor for Reject {
            fn prepare(&mut self, _spec: DspProcessSpec) -> Result<(), DspPrepareError> {
                Err(self.0)
            }

            fn process(&mut self, _block: &mut DspAudioBlock<'_>) {}
        }

        for reason in [
            DspPrepareError::UnsupportedFormat,
            DspPrepareError::InvalidConfiguration,
        ] {
            let result = DspChain::prepare(
                spec(2, 8),
                vec![
                    DspNode::new(AddProcessor(0.0)),
                    DspNode::new(Reject(reason)),
                ],
            );
            assert_eq!(
                result.err(),
                Some(super::DspChainBuildError {
                    node_index: 1,
                    source: reason,
                })
            );
        }
    }

    #[test]
    fn processing_keeps_native_channel_count_and_interleaved_order() {
        for channels in [1, 2, 6, 16, 32, 64, 128] {
            let spec = spec(channels, 2);
            let mut chain = DspChain::prepare(spec, vec![DspNode::new(AddProcessor(0.5))])
                .expect("native format");
            let input: Vec<f32> = (0..channels as usize * 2)
                .map(|index| index as f32)
                .collect();
            let mut output = input.clone();
            let mut block = DspAudioBlock::new(&mut output, spec.format()).expect("aligned block");
            chain.process(&mut block).expect("native block");
            assert_eq!(block.channels(), channels as usize);
            assert_eq!(block.frames(), 2);
            for (original, processed) in input.iter().zip(block.samples()) {
                assert_eq!(*processed, *original + 0.5);
            }
        }
    }
}
