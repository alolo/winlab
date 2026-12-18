//! Stage 4.3b2 production Runtime Bridge.
//!
//! The control Worker prepares complete Cue payloads and sends them through a
//! bounded queue. The endpoint render source is the sole owner of the live
//! source slots. Reaper acknowledgements are forwarded from the control Worker
//! and consumed at render-frame boundaries.

use super::sparse_runtime_contract::{CueKey, RemoveReason, RETIREMENT_QUEUE_CAPACITY};
use super::sparse_runtime_ownership::{
    CueSourcePayload, CueSourceReaperControl, CueSourceRenderOwnership,
};
use super::sparse_runtime_reaper::ReaperWorker;
use super::sparse_runtime_renderer::{
    SparseCueRenderResources, SparseEndpointOutputSetting, SparseRendererPayload, SparseSource,
};
use crate::cue::{ChannelRoute, OutputChannelSetting};
use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError, TrySendError};
use parking_lot::RwLock;
use rodio::Source;
use std::collections::VecDeque;
use std::num::{NonZeroU16, NonZeroU32};
use std::sync::Arc;

const RENDER_COMMAND_CAPACITY: usize = 1_024;
const MAX_RENDER_COMMANDS_PER_FRAME: usize = 1_024;
const MAX_PENDING_UNATTACHED_PAYLOADS: usize = RENDER_COMMAND_CAPACITY;
const OUTPUT_SETTINGS_REFRESH_FRAMES: usize = 127;
const REAPER_TEARDOWN_HANDOFF_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

/// Shared batch-install state. The Worker increments `queued_adds` only after
/// an Add command enters the bounded queue; the render thread records whether
/// each queued payload was installed successfully before processing ArmBatch.
#[derive(Default)]
pub(crate) struct SparseBatchInstallTracker {
    queued_adds: std::sync::atomic::AtomicUsize,
    installed_adds: std::sync::atomic::AtomicUsize,
    failed: std::sync::atomic::AtomicBool,
    armed: std::sync::atomic::AtomicBool,
    failure_reported: std::sync::atomic::AtomicBool,
    armed_reported: std::sync::atomic::AtomicBool,
    replacement_committed: std::sync::atomic::AtomicBool,
    target_frame: std::sync::atomic::AtomicU64,
}

impl SparseBatchInstallTracker {
    fn note_queued(&self) {
        self.queued_adds
            .fetch_add(1, std::sync::atomic::Ordering::Release);
    }

    fn note_install_result(&self, installed: bool) {
        if installed {
            self.installed_adds
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        } else {
            self.failed
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }

    fn can_arm(&self) -> bool {
        !self.failed.load(std::sync::atomic::Ordering::Acquire)
            && self
                .installed_adds
                .load(std::sync::atomic::Ordering::Acquire)
                == self.queued_adds.load(std::sync::atomic::Ordering::Acquire)
    }

    fn mark_armed(&self, target_frame: u64) {
        self.target_frame
            .store(target_frame, std::sync::atomic::Ordering::Release);
        self.armed.store(true, std::sync::atomic::Ordering::Release);
    }

    fn mark_failed(&self) {
        self.failed
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn is_armed(&self) -> bool {
        self.armed.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn is_failed(&self) -> bool {
        self.failed.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn mark_armed_reported(&self) -> bool {
        !self
            .armed_reported
            .swap(true, std::sync::atomic::Ordering::AcqRel)
    }

    pub(crate) fn mark_failure_reported(&self) -> bool {
        !self
            .failure_reported
            .swap(true, std::sync::atomic::Ordering::AcqRel)
    }

    pub(crate) fn mark_replacement_committed(&self) -> bool {
        !self
            .replacement_committed
            .swap(true, std::sync::atomic::Ordering::AcqRel)
    }

    pub(crate) fn queued_add_count(&self) -> usize {
        self.queued_adds.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn target_frame(&self) -> u64 {
        self.target_frame.load(std::sync::atomic::Ordering::Acquire)
    }
}

#[allow(clippy::large_enum_variant)]
enum SparseRenderCommand {
    Add {
        key: CueKey,
        payload: SparseRendererPayload,
        batch_tracker: Option<Arc<SparseBatchInstallTracker>>,
    },
    ArmBatch {
        tracker: Arc<SparseBatchInstallTracker>,
        start_frame_gate: Arc<std::sync::atomic::AtomicU64>,
        preroll_frames: u64,
    },
    Remove {
        key: CueKey,
        reason: RemoveReason,
    },
    StopAll,
}

/// Control-side endpoint handle. It is owned by the Audio Worker and never
/// enters the native audio callback.
pub(crate) struct SparseRuntimeEndpointControl {
    command_tx: Sender<SparseRenderCommand>,
    reaper_control: CueSourceReaperControl,
    _reaper_worker: ReaperWorker,
    active_batch_tracker: Option<Arc<SparseBatchInstallTracker>>,
}

impl SparseRuntimeEndpointControl {
    pub(super) fn new(
        output_channels: usize,
        sample_rate: u32,
        output_settings: Arc<RwLock<Vec<OutputChannelSetting>>>,
        health: Arc<super::AudioStreamHealth>,
        frame_clock: Arc<std::sync::atomic::AtomicU64>,
    ) -> Result<(SparseRuntimeEndpointSource, Self), String> {
        if output_channels == 0 || output_channels > u16::MAX as usize {
            return Err(format!(
                "invalid Sparse endpoint channel count: {output_channels}"
            ));
        }
        if sample_rate == 0 {
            return Err("Sparse endpoint sample rate must be greater than zero".to_string());
        }

        let (render_ownership, reaper_control, reaper_worker) =
            CueSourceRenderOwnership::<SparseSource, SparseCueRenderResources>::spawn_split(
                RETIREMENT_QUEUE_CAPACITY,
            )
            .map_err(|error| error.to_string())?;
        let (command_tx, command_rx) = bounded(RENDER_COMMAND_CAPACITY);
        let source = SparseRuntimeEndpointSource::new(
            output_channels,
            sample_rate,
            output_settings,
            health,
            frame_clock,
            render_ownership,
            command_rx,
        );

        Ok((
            source,
            Self {
                command_tx,
                reaper_control,
                _reaper_worker: reaper_worker,
                active_batch_tracker: None,
            },
        ))
    }

    /// Begin collecting renderer-side installation acknowledgements for one
    /// endpoint-local PlayBatch. The Worker is the only control-side sender.
    pub(crate) fn begin_batch(&mut self) -> Arc<SparseBatchInstallTracker> {
        debug_assert!(self.active_batch_tracker.is_none());
        let tracker = Arc::new(SparseBatchInstallTracker::default());
        self.active_batch_tracker = Some(tracker.clone());
        tracker
    }

    /// End the current Add collection after all Cue preparation attempts finish.
    pub(crate) fn finish_batch(&mut self) -> Option<Arc<SparseBatchInstallTracker>> {
        self.active_batch_tracker.take()
    }

    /// Queue a fully prepared source without waiting. On saturation the
    /// original payload is returned to the control thread for safe fallback.
    #[allow(clippy::result_large_err)]
    pub(crate) fn try_add_payload(
        &mut self,
        key: CueKey,
        payload: SparseRendererPayload,
    ) -> Result<(), SparseRendererPayload> {
        let batch_tracker = self.active_batch_tracker.clone();
        match self.command_tx.try_send(SparseRenderCommand::Add {
            key,
            payload,
            batch_tracker: batch_tracker.clone(),
        }) {
            Ok(()) => {
                if let Some(tracker) = batch_tracker {
                    tracker.note_queued();
                }
                Ok(())
            }
            Err(TrySendError::Full(SparseRenderCommand::Add { payload, .. }))
            | Err(TrySendError::Disconnected(SparseRenderCommand::Add { payload, .. })) => {
                Err(payload)
            }
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                unreachable!("try_add_payload only sends Add commands")
            }
        }
    }

    /// Enqueue the commit marker after every Add belonging to this batch.
    /// FIFO command ordering makes the render thread validate all installations
    /// before it publishes the shared start frame.
    pub(crate) fn try_arm_batch(
        &mut self,
        tracker: Arc<SparseBatchInstallTracker>,
        start_frame_gate: Arc<std::sync::atomic::AtomicU64>,
        preroll_frames: u64,
    ) -> bool {
        self.command_tx
            .try_send(SparseRenderCommand::ArmBatch {
                tracker,
                start_frame_gate,
                preroll_frames,
            })
            .is_ok()
    }

    /// A removal is retried by the Worker if the bounded command queue is full.
    pub(crate) fn try_remove(&mut self, key: CueKey, reason: RemoveReason) -> bool {
        self.command_tx
            .try_send(SparseRenderCommand::Remove { key, reason })
            .is_ok()
    }

    pub(crate) fn try_stop_all(&mut self) -> bool {
        self.command_tx
            .try_send(SparseRenderCommand::StopAll)
            .is_ok()
    }

    /// Reaper ACKs are pumped from the Worker thread, never from render.
    pub(crate) fn pump_reaper_acknowledgements(&mut self) {
        let _ = self.reaper_control.pump_reaper_acknowledgements();
    }

    pub(crate) fn prepare_payload(
        source: SparseSource,
        source_channels: usize,
        output_channels: usize,
        routes: Arc<RwLock<Vec<ChannelRoute>>>,
        cue_output_gains_db: Arc<RwLock<Vec<f32>>>,
        control: super::sparse_runtime_control::SparseCueRenderControl,
    ) -> SparseRendererPayload {
        Self::prepare_payload_with_dsp(
            source,
            source_channels,
            output_channels,
            routes,
            cue_output_gains_db,
            control,
            48_000,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_payload_with_dsp(
        source: SparseSource,
        source_channels: usize,
        output_channels: usize,
        routes: Arc<RwLock<Vec<ChannelRoute>>>,
        cue_output_gains_db: Arc<RwLock<Vec<f32>>>,
        control: super::sparse_runtime_control::SparseCueRenderControl,
        sample_rate_hz: u32,
        dsp_owner: Option<crate::audio::dsp::control::DspRenderOwner>,
    ) -> SparseRendererPayload {
        Self::prepare_payload_with_dsp_and_rta(
            source,
            source_channels,
            output_channels,
            routes,
            cue_output_gains_db,
            control,
            sample_rate_hz,
            dsp_owner,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_payload_with_dsp_and_rta(
        source: SparseSource,
        source_channels: usize,
        output_channels: usize,
        routes: Arc<RwLock<Vec<ChannelRoute>>>,
        cue_output_gains_db: Arc<RwLock<Vec<f32>>>,
        control: super::sparse_runtime_control::SparseCueRenderControl,
        sample_rate_hz: u32,
        dsp_owner: Option<crate::audio::dsp::control::DspRenderOwner>,
        rta_tap: Option<Arc<crate::audio::dsp::rta::RtaTap>>,
    ) -> SparseRendererPayload {
        Self::prepare_payload_with_dsp_rta_and_fx(
            source,
            source_channels,
            output_channels,
            routes,
            cue_output_gains_db,
            control,
            sample_rate_hz,
            dsp_owner,
            rta_tap,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_payload_with_dsp_rta_and_fx(
        source: SparseSource,
        source_channels: usize,
        output_channels: usize,
        routes: Arc<RwLock<Vec<ChannelRoute>>>,
        cue_output_gains_db: Arc<RwLock<Vec<f32>>>,
        control: super::sparse_runtime_control::SparseCueRenderControl,
        sample_rate_hz: u32,
        dsp_owner: Option<crate::audio::dsp::control::DspRenderOwner>,
        rta_tap: Option<Arc<crate::audio::dsp::rta::RtaTap>>,
        fx_sends: Option<(
            Arc<crate::audio::fx_bus::EndpointReturnSendAccum>,
            crate::audio::fx_bus::CueSendsReader,
        )>,
    ) -> SparseRendererPayload {
        let resources = SparseCueRenderResources::new_live_with_dsp_rta_and_fx(
            source_channels,
            output_channels,
            routes,
            cue_output_gains_db,
            1.0,
            control,
            sample_rate_hz,
            dsp_owner,
            rta_tap,
            fx_sends,
        );
        CueSourcePayload::new(source, resources)
    }
}

/// Render-side source installed once in the endpoint's existing Rodio mixer.
/// All Cue sources are mixed into one preallocated endpoint frame.
pub(crate) struct SparseRuntimeEndpointSource {
    ownership: CueSourceRenderOwnership<SparseSource, SparseCueRenderResources>,
    command_rx: Receiver<SparseRenderCommand>,
    output_channels: usize,
    sample_rate: u32,
    output_frame: Vec<f32>,
    output_index: usize,
    output_settings_state: Arc<RwLock<Vec<OutputChannelSetting>>>,
    health: Arc<super::AudioStreamHealth>,
    frame_clock: Arc<std::sync::atomic::AtomicU64>,
    output_settings: Vec<SparseEndpointOutputSetting>,
    frames_until_settings_refresh: usize,
    pending_unattached: VecDeque<SparseRendererPayload>,
}

impl SparseRuntimeEndpointSource {
    fn new(
        output_channels: usize,
        sample_rate: u32,
        output_settings_state: Arc<RwLock<Vec<OutputChannelSetting>>>,
        health: Arc<super::AudioStreamHealth>,
        frame_clock: Arc<std::sync::atomic::AtomicU64>,
        ownership: CueSourceRenderOwnership<SparseSource, SparseCueRenderResources>,
        command_rx: Receiver<SparseRenderCommand>,
    ) -> Self {
        let output_settings =
            Self::snapshot_output_settings(output_channels, &output_settings_state);
        Self {
            ownership,
            command_rx,
            output_channels,
            sample_rate,
            output_frame: vec![0.0; output_channels],
            output_index: output_channels,
            output_settings_state,
            health,
            frame_clock,
            output_settings,
            frames_until_settings_refresh: 0,
            pending_unattached: VecDeque::with_capacity(MAX_PENDING_UNATTACHED_PAYLOADS),
        }
    }

    fn snapshot_output_settings(
        output_channels: usize,
        settings: &Arc<RwLock<Vec<OutputChannelSetting>>>,
    ) -> Vec<SparseEndpointOutputSetting> {
        let settings = settings.read();
        (0..output_channels)
            .map(|index| {
                let setting = settings.get(index);
                SparseEndpointOutputSetting {
                    active: setting.map(|setting| setting.active).unwrap_or(true),
                    gain_linear: super::db_to_linear(
                        setting.map(|setting| setting.gain_db).unwrap_or(0.0),
                    ),
                }
            })
            .collect()
    }

    fn refresh_output_settings(&mut self) {
        if self.frames_until_settings_refresh > 0 {
            self.frames_until_settings_refresh -= 1;
            return;
        }
        self.frames_until_settings_refresh = OUTPUT_SETTINGS_REFRESH_FRAMES;
        let Some(settings) = self.output_settings_state.try_read() else {
            return;
        };
        for (index, cached) in self.output_settings.iter_mut().enumerate() {
            if let Some(setting) = settings.get(index) {
                cached.active = setting.active;
                cached.gain_linear = super::db_to_linear(setting.gain_db);
            } else {
                cached.active = true;
                cached.gain_linear = 1.0;
            }
        }
    }

    fn retry_unattached_payloads(&mut self) -> bool {
        let pending = self.pending_unattached.len();
        let mut disconnected = false;
        for _ in 0..pending {
            let Some(payload) = self.pending_unattached.pop_front() else {
                break;
            };
            match self.ownership.try_retire_unattached_payload(payload) {
                Ok(()) => {}
                Err(error) => {
                    let payload = match error {
                        super::sparse_runtime_ownership::RejectedAddRetireError::QueueFull(
                            payload,
                        ) => payload,
                        super::sparse_runtime_ownership::RejectedAddRetireError::Disconnected(
                            payload,
                        ) => {
                            disconnected = true;
                            payload
                        }
                    };
                    self.pending_unattached.push_front(payload);
                    break;
                }
            }
        }
        disconnected
    }

    fn process_commands(&mut self) {
        let _ = self.retry_unattached_payloads();
        let mut processed = 0;
        while processed < MAX_RENDER_COMMANDS_PER_FRAME
            && self.pending_unattached.len() < MAX_PENDING_UNATTACHED_PAYLOADS
        {
            let command = match self.command_rx.try_recv() {
                Ok(command) => command,
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            };
            processed += 1;
            match command {
                SparseRenderCommand::Add {
                    key,
                    payload,
                    batch_tracker,
                } => {
                    let installed = match self.ownership.add(key, payload) {
                        Ok(_) => true,
                        Err(rejected) => {
                            let mut payload = rejected.into_payload();
                            payload.route_resources_mut().mark_finished();
                            match self.ownership.try_retire_unattached_payload(payload) {
                                Ok(()) => {}
                                Err(error) => {
                                    let payload = match error {
                                        super::sparse_runtime_ownership::RejectedAddRetireError::QueueFull(payload)
                                        | super::sparse_runtime_ownership::RejectedAddRetireError::Disconnected(payload) => payload,
                                    };
                                    self.pending_unattached.push_back(payload);
                                }
                            }
                            false
                        }
                    };
                    if let Some(tracker) = batch_tracker {
                        tracker.note_install_result(installed);
                    }
                }
                SparseRenderCommand::ArmBatch {
                    tracker,
                    start_frame_gate,
                    preroll_frames,
                } => {
                    if tracker.can_arm() {
                        let target_frame = self
                            .frame_clock
                            .load(std::sync::atomic::Ordering::Acquire)
                            .saturating_add(preroll_frames);
                        start_frame_gate.store(target_frame, std::sync::atomic::Ordering::Release);
                        tracker.mark_armed(target_frame);
                    } else {
                        start_frame_gate.store(
                            super::SAMPLE_SCHEDULED_GATE_CANCELLED,
                            std::sync::atomic::Ordering::Release,
                        );
                        tracker.mark_failed();
                    }
                }
                SparseRenderCommand::Remove { key, reason: _ } => {
                    let _ = self.ownership.begin_retire(key);
                }
                SparseRenderCommand::StopAll => {
                    let _ = self.ownership.begin_retire_all();
                }
            }
        }

        let _ = self.ownership.retry_pending_retirements();
        let _ = self.ownership.poll_retirement_acknowledgements();
    }

    #[inline]
    fn render_frame(&mut self) {
        self.process_commands();
        self.refresh_output_settings();
        self.output_frame.fill(0.0);
        let output_frame = &mut self.output_frame;
        let output_settings = &self.output_settings;
        let mut active_cues = 0_u64;
        self.ownership
            .for_each_active_payload_mut(|_key, _token, payload| {
                active_cues = active_cues.saturating_add(1);
                let (source, resources) = payload.parts_mut();
                resources.mix_next_frame_into(source, output_frame, output_settings, 1.0);
            });
        self.health
            .sparse_active_cues
            .store(active_cues, std::sync::atomic::Ordering::Relaxed);
        self.output_index = 0;
    }
}

impl Drop for SparseRuntimeEndpointSource {
    fn drop(&mut self) {
        self.health
            .sparse_active_cues
            .store(0, std::sync::atomic::Ordering::Relaxed);

        // Commands may still be queued when the native stream is torn down.
        // Transfer every queued Add payload to the same off-render-thread
        // retirement path before the receiver itself is destroyed.
        loop {
            match self.command_rx.try_recv() {
                Ok(SparseRenderCommand::Add {
                    payload,
                    batch_tracker,
                    ..
                }) => {
                    if let Some(tracker) = batch_tracker {
                        tracker.mark_failed();
                    }
                    let mut payload = payload;
                    payload.route_resources_mut().mark_finished();
                    self.pending_unattached.push_back(payload);
                }
                Ok(SparseRenderCommand::ArmBatch { tracker, .. }) => tracker.mark_failed(),
                Ok(SparseRenderCommand::Remove { .. } | SparseRenderCommand::StopAll) => {}
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }

        // DeviceOutput keeps the control handle (and therefore the Reaper
        // worker) alive while the endpoint source is dropped. Use this
        // teardown window to hand active and unattached Cue payloads to the
        // Reaper instead of destroying them on the stream teardown thread.
        let initial = self.ownership.begin_retire_all();
        let deadline = std::time::Instant::now() + REAPER_TEARDOWN_HANDOFF_TIMEOUT;

        loop {
            let unattached_disconnected = self.retry_unattached_payloads();
            let retry = self.ownership.retry_pending_retirements();
            let pending_slots = self.ownership.pending_handoff_count();
            let pending_unattached = self.pending_unattached.len();

            if pending_slots == 0 && pending_unattached == 0 {
                break;
            }

            if initial.disconnected > 0 || retry.disconnected > 0 || unattached_disconnected {
                tracing::warn!(
                    "Sparse endpoint teardown could not hand all Cue payloads to Reaper: \
                     initial_disconnected={}, retry_disconnected={}, pending_slots={}, \
                     pending_unattached={}",
                    initial.disconnected,
                    retry.disconnected,
                    pending_slots,
                    pending_unattached
                );
                break;
            }

            if std::time::Instant::now() >= deadline {
                tracing::warn!(
                    "Sparse endpoint teardown reached the Reaper handoff deadline: \
                     pending_slots={}, pending_unattached={}",
                    pending_slots,
                    pending_unattached
                );
                break;
            }

            // This is an endpoint-teardown path, outside normal sample
            // rendering. Yield briefly while the Reaper drains its bounded
            // queue so shutdown can transfer the complete payload set.
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

impl Iterator for SparseRuntimeEndpointSource {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.output_index >= self.output_channels {
            self.render_frame();
        }
        let sample = self.output_frame[self.output_index];
        self.output_index += 1;
        Some(sample)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (0, None)
    }
}

impl Source for SparseRuntimeEndpointSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> NonZeroU16 {
        NonZeroU16::new(self.output_channels as u16)
            .expect("SparseRuntimeEndpointSource validates a non-zero channel count")
    }

    fn sample_rate(&self) -> NonZeroU32 {
        NonZeroU32::new(self.sample_rate)
            .expect("SparseRuntimeEndpointSource validates a non-zero sample rate")
    }

    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{SparseRuntimeEndpointControl, SparseSource, REAPER_TEARDOWN_HANDOFF_TIMEOUT};
    use crate::audio::engine::sparse_runtime_contract::{
        CueId, CueKey, RemoveReason, RETIREMENT_QUEUE_CAPACITY,
    };
    use crate::audio::engine::sparse_runtime_control::SparseCueControlHandle;
    use crate::cue::{ChannelRoute, OutputChannelSetting};
    use parking_lot::RwLock;
    use rodio::buffer::SamplesBuffer;
    use std::num::{NonZeroU16, NonZeroU32};
    use std::sync::Arc;

    struct DropProbeSource {
        samples: std::vec::IntoIter<f32>,
        dropped_on: std::sync::mpsc::Sender<(std::thread::ThreadId, String)>,
        block: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
    }

    impl Iterator for DropProbeSource {
        type Item = f32;

        fn next(&mut self) -> Option<Self::Item> {
            self.samples.next()
        }

        fn size_hint(&self) -> (usize, Option<usize>) {
            self.samples.size_hint()
        }
    }

    impl rodio::Source for DropProbeSource {
        fn current_span_len(&self) -> Option<usize> {
            Some(self.samples.len())
        }

        fn channels(&self) -> NonZeroU16 {
            NonZeroU16::new(2).unwrap()
        }

        fn sample_rate(&self) -> NonZeroU32 {
            NonZeroU32::new(48_000).unwrap()
        }

        fn total_duration(&self) -> Option<std::time::Duration> {
            None
        }
    }

    impl Drop for DropProbeSource {
        fn drop(&mut self) {
            if let Some((started, release)) = self.block.take() {
                let _ = started.send(());
                let _ = release.recv();
            }
            let current = std::thread::current();
            let _ = self.dropped_on.send((
                current.id(),
                current.name().unwrap_or("unnamed").to_string(),
            ));
        }
    }

    fn test_payload(
        control: &SparseCueControlHandle,
        gate: Arc<std::sync::atomic::AtomicU64>,
        frame_clock: Arc<std::sync::atomic::AtomicU64>,
    ) -> super::SparseRendererPayload {
        let routes = Arc::new(RwLock::new(vec![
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
        ]));
        let gains = Arc::new(RwLock::new(vec![0.0_f32, 0.0_f32]));
        let samples = SamplesBuffer::new(
            NonZeroU16::new(2).unwrap(),
            NonZeroU32::new(48_000).unwrap(),
            vec![0.2_f32, 0.4, 0.3, 0.5],
        );
        let scheduled = super::super::SampleScheduledSource::new(samples, frame_clock, gate, None);
        let prepared_source: SparseSource = Box::new(scheduled);
        SparseRuntimeEndpointControl::prepare_payload(
            prepared_source,
            2,
            2,
            routes,
            gains,
            control.render_control(),
        )
    }

    fn drop_probe_payload(
        control: &SparseCueControlHandle,
        dropped_on: &std::sync::mpsc::Sender<(std::thread::ThreadId, String)>,
        block: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
    ) -> super::SparseRendererPayload {
        let routes = Arc::new(RwLock::new(vec![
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
        ]));
        let gains = Arc::new(RwLock::new(vec![0.0_f32, 0.0_f32]));
        let probe_source = DropProbeSource {
            samples: vec![0.1_f32, 0.2].into_iter(),
            dropped_on: dropped_on.clone(),
            block,
        };
        SparseRuntimeEndpointControl::prepare_payload(
            Box::new(probe_source),
            2,
            2,
            routes,
            gains,
            control.render_control(),
        )
    }

    #[test]
    fn endpoint_source_drop_hands_active_payload_to_reaper() {
        let settings = Arc::new(RwLock::new(vec![
            OutputChannelSetting::default(),
            OutputChannelSetting::default(),
        ]));
        let health = Arc::new(super::super::AudioStreamHealth::default());
        let frame_clock = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (mut source, mut endpoint) =
            SparseRuntimeEndpointControl::new(2, 48_000, settings, health, frame_clock).unwrap();
        let (dropped_tx, dropped_rx) = std::sync::mpsc::channel();
        let cue_control = SparseCueControlHandle::new();
        let routes = Arc::new(RwLock::new(vec![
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
        ]));
        let gains = Arc::new(RwLock::new(vec![0.0_f32, 0.0_f32]));
        let probe_source = DropProbeSource {
            samples: vec![0.1_f32, 0.2].into_iter(),
            dropped_on: dropped_tx,
            block: None,
        };
        let payload = SparseRuntimeEndpointControl::prepare_payload(
            Box::new(probe_source),
            2,
            2,
            routes,
            gains,
            cue_control.render_control(),
        );
        assert!(endpoint
            .try_add_payload(
                CueKey {
                    id: CueId(911),
                    generation: 1,
                },
                payload,
            )
            .is_ok());

        // Pull the Add into render-side ownership before endpoint teardown.
        assert_eq!(source.next(), Some(0.1));
        assert_eq!(source.next(), Some(0.2));
        drop(source);

        let super::SparseRuntimeEndpointControl {
            command_tx,
            reaper_control,
            _reaper_worker,
            active_batch_tracker,
        } = endpoint;
        drop(command_tx);
        drop(reaper_control);
        drop(active_batch_tracker);
        let stats = _reaper_worker.join().unwrap();
        assert_eq!(stats.retired_payloads, 1);

        let (_, thread_name) = dropped_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("active Cue source destructor must run before Reaper exits");
        assert_eq!(
            thread_name,
            super::super::sparse_runtime_reaper::REAPER_THREAD_NAME
        );
    }

    #[test]
    fn endpoint_source_drop_hands_queued_payload_to_reaper() {
        let settings = Arc::new(RwLock::new(vec![
            OutputChannelSetting::default(),
            OutputChannelSetting::default(),
        ]));
        let health = Arc::new(super::super::AudioStreamHealth::default());
        let frame_clock = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (source, mut endpoint) =
            SparseRuntimeEndpointControl::new(2, 48_000, settings, health, frame_clock).unwrap();
        let (dropped_tx, dropped_rx) = std::sync::mpsc::channel();
        let cue_control = SparseCueControlHandle::new();
        let routes = Arc::new(RwLock::new(vec![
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
        ]));
        let gains = Arc::new(RwLock::new(vec![0.0_f32, 0.0_f32]));
        let probe_source = DropProbeSource {
            samples: vec![0.1_f32, 0.2].into_iter(),
            dropped_on: dropped_tx,
            block: None,
        };
        let payload = SparseRuntimeEndpointControl::prepare_payload(
            Box::new(probe_source),
            2,
            2,
            routes,
            gains,
            cue_control.render_control(),
        );
        assert!(endpoint
            .try_add_payload(
                CueKey {
                    id: CueId(910),
                    generation: 1,
                },
                payload,
            )
            .is_ok());

        // Do not render a frame: the Add payload is still in the bounded
        // command queue when endpoint teardown begins.
        drop(source);

        let super::SparseRuntimeEndpointControl {
            command_tx,
            reaper_control,
            _reaper_worker,
            active_batch_tracker,
        } = endpoint;
        drop(command_tx);
        drop(reaper_control);
        drop(active_batch_tracker);
        let stats = _reaper_worker.join().unwrap();
        assert_eq!(stats.retired_payloads, 1);

        let (_, thread_name) = dropped_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("queued Cue source destructor must run before Reaper exits");
        assert_eq!(
            thread_name,
            super::super::sparse_runtime_reaper::REAPER_THREAD_NAME
        );
    }

    #[test]
    fn endpoint_source_drop_retries_unattached_payloads_when_reaper_queue_is_saturated() {
        let settings = Arc::new(RwLock::new(vec![
            OutputChannelSetting::default(),
            OutputChannelSetting::default(),
        ]));
        let health = Arc::new(super::super::AudioStreamHealth::default());
        let frame_clock = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (mut source, mut endpoint) =
            SparseRuntimeEndpointControl::new(2, 48_000, settings, health, frame_clock).unwrap();
        let (dropped_tx, dropped_rx) = std::sync::mpsc::channel();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let cue_control = SparseCueControlHandle::new();
        let key = CueKey {
            id: CueId(912),
            generation: 1,
        };

        let blocking_payload =
            drop_probe_payload(&cue_control, &dropped_tx, Some((started_tx, release_rx)));
        assert!(endpoint.try_add_payload(key, blocking_payload).is_ok());
        let _ = source.next();
        assert!(endpoint.try_remove(key, RemoveReason::Stop));
        let _ = source.next();
        let _ = source.next();
        started_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("Reaper must begin dropping the blocking payload");

        // Keep the Reaper occupied while rejected duplicate Adds fill its
        // bounded queue and then the endpoint's unattached retry buffer.
        for _ in 0..(RETIREMENT_QUEUE_CAPACITY + 44) {
            let payload = drop_probe_payload(&cue_control, &dropped_tx, None);
            assert!(endpoint.try_add_payload(key, payload).is_ok());
        }
        let _ = source.next();
        let _ = source.next();
        assert_eq!(source.pending_unattached.len(), 44);

        let teardown_thread = std::thread::current().id();
        let teardown_started = std::time::Instant::now();
        drop(source);
        let teardown_elapsed = teardown_started.elapsed();
        assert!(teardown_elapsed >= REAPER_TEARDOWN_HANDOFF_TIMEOUT);
        assert!(teardown_elapsed < std::time::Duration::from_secs(3));

        let super::SparseRuntimeEndpointControl {
            command_tx,
            reaper_control,
            _reaper_worker,
            active_batch_tracker,
        } = endpoint;
        drop(command_tx);
        drop(reaper_control);
        drop(active_batch_tracker);
        release_tx
            .send(())
            .expect("release the Reaper's blocking destructor");
        let stats = _reaper_worker.join().unwrap();
        assert_eq!(stats.retired_payloads, RETIREMENT_QUEUE_CAPACITY + 1);

        let mut reaper_drops = 0;
        let mut teardown_drops = 0;
        for _ in 0..(RETIREMENT_QUEUE_CAPACITY + 45) {
            let (thread_id, thread_name) = dropped_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .expect("every accepted or retained payload must be destroyed");
            if thread_name == super::super::sparse_runtime_reaper::REAPER_THREAD_NAME {
                reaper_drops += 1;
            } else {
                assert_eq!(thread_id, teardown_thread);
                teardown_drops += 1;
            }
        }
        assert_eq!(reaper_drops, RETIREMENT_QUEUE_CAPACITY + 1);
        assert_eq!(teardown_drops, 44);
    }

    #[test]
    fn endpoint_source_drop_reports_reaper_disconnect_without_false_handoff() {
        let settings = Arc::new(RwLock::new(vec![
            OutputChannelSetting::default(),
            OutputChannelSetting::default(),
        ]));
        let health = Arc::new(super::super::AudioStreamHealth::default());
        let frame_clock = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (mut source, mut endpoint) =
            SparseRuntimeEndpointControl::new(2, 48_000, settings, health, frame_clock).unwrap();
        let (dropped_tx, dropped_rx) = std::sync::mpsc::channel();
        let cue_control = SparseCueControlHandle::new();
        let key = CueKey {
            id: CueId(913),
            generation: 1,
        };
        let payload = drop_probe_payload(&cue_control, &dropped_tx, None);
        assert!(endpoint.try_add_payload(key, payload).is_ok());
        let _ = source.next();

        let super::SparseRuntimeEndpointControl {
            command_tx,
            reaper_control,
            _reaper_worker,
            active_batch_tracker,
        } = endpoint;
        let stats = _reaper_worker.stop_and_join().unwrap();
        assert_eq!(stats.retired_payloads, 0);

        let teardown_thread = std::thread::current().id();
        drop(source);
        let (dropped_thread, thread_name) = dropped_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("retained payload must be released after Reaper disconnect");
        assert_eq!(dropped_thread, teardown_thread);
        assert_ne!(
            thread_name,
            super::super::sparse_runtime_reaper::REAPER_THREAD_NAME
        );

        drop(command_tx);
        drop(reaper_control);
        drop(active_batch_tracker);
    }

    #[test]
    fn sparse_batch_arm_is_published_after_all_adds_are_installed() {
        let settings = Arc::new(RwLock::new(vec![
            OutputChannelSetting::default(),
            OutputChannelSetting::default(),
        ]));
        let health = Arc::new(super::super::AudioStreamHealth::default());
        let frame_clock = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (mut source, mut endpoint) =
            SparseRuntimeEndpointControl::new(2, 48_000, settings, health, frame_clock.clone())
                .unwrap();

        let _batch = endpoint.begin_batch();
        let gate = Arc::new(std::sync::atomic::AtomicU64::new(
            super::super::SAMPLE_SCHEDULED_GATE_UNARMED,
        ));
        let cue_control = SparseCueControlHandle::new();
        assert!(
            endpoint
                .try_add_payload(
                    CueKey {
                        id: CueId(101),
                        generation: 1,
                    },
                    test_payload(&cue_control, gate.clone(), frame_clock.clone()),
                )
                .is_ok(),
            "bounded Add queue accepts the test payload"
        );
        let tracker = endpoint.finish_batch().expect("batch tracker is returned");
        assert_eq!(tracker.queued_add_count(), 1);
        assert!(endpoint.try_arm_batch(tracker.clone(), gate.clone(), 256));
        assert_eq!(
            gate.load(std::sync::atomic::Ordering::Acquire),
            super::super::SAMPLE_SCHEDULED_GATE_UNARMED,
            "the gate is not published from the control thread"
        );

        assert_eq!(source.next(), Some(0.0));
        assert_eq!(source.next(), Some(0.0));
        assert_eq!(
            gate.load(std::sync::atomic::Ordering::Acquire),
            256,
            "render thread publishes the target only after processing the Add"
        );
        assert!(tracker.is_armed());
        assert!(!tracker.is_failed());

        frame_clock.store(256, std::sync::atomic::Ordering::Release);
        assert_eq!(source.next(), Some(0.2));
        assert_eq!(source.next(), Some(0.4));
    }

    #[test]
    fn sparse_batch_install_rejection_cancels_the_shared_start_gate() {
        let settings = Arc::new(RwLock::new(vec![
            OutputChannelSetting::default(),
            OutputChannelSetting::default(),
        ]));
        let health = Arc::new(super::super::AudioStreamHealth::default());
        let frame_clock = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (mut source, mut endpoint) =
            SparseRuntimeEndpointControl::new(2, 48_000, settings, health, frame_clock.clone())
                .unwrap();

        let _batch = endpoint.begin_batch();
        let gate = Arc::new(std::sync::atomic::AtomicU64::new(
            super::super::SAMPLE_SCHEDULED_GATE_UNARMED,
        ));
        let key = CueKey {
            id: CueId(202),
            generation: 1,
        };
        let first_control = SparseCueControlHandle::new();
        let second_control = SparseCueControlHandle::new();
        assert!(
            endpoint
                .try_add_payload(
                    key,
                    test_payload(&first_control, gate.clone(), frame_clock.clone()),
                )
                .is_ok(),
            "first Add is queued"
        );
        assert!(
            endpoint
                .try_add_payload(
                    key,
                    test_payload(&second_control, gate.clone(), frame_clock.clone()),
                )
                .is_ok(),
            "duplicate Add reaches render-side validation"
        );
        let tracker = endpoint.finish_batch().expect("batch tracker is returned");
        assert_eq!(tracker.queued_add_count(), 2);
        assert!(endpoint.try_arm_batch(tracker.clone(), gate.clone(), 512));

        assert_eq!(source.next(), Some(0.0));
        assert_eq!(source.next(), Some(0.0));
        assert!(tracker.is_failed());
        assert!(!tracker.is_armed());
        assert_eq!(
            gate.load(std::sync::atomic::Ordering::Acquire),
            super::super::SAMPLE_SCHEDULED_GATE_CANCELLED,
            "a rejected Cue cancels the entire batch instead of starting a partial set"
        );
    }

    #[test]
    fn production_bridge_transfers_and_renders_a_real_prepared_cue_payload() {
        let settings = Arc::new(RwLock::new(vec![
            OutputChannelSetting::default(),
            OutputChannelSetting::default(),
        ]));
        let health = Arc::new(super::super::AudioStreamHealth::default());
        let frame_clock = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (mut source, mut control) =
            SparseRuntimeEndpointControl::new(2, 48_000, settings, health, frame_clock).unwrap();
        let cue_control = SparseCueControlHandle::new();
        cue_control.set_volume(0.5);

        let routes = Arc::new(RwLock::new(vec![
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
        ]));
        let gains = Arc::new(RwLock::new(vec![0.0_f32, 0.0_f32]));
        let samples = SamplesBuffer::new(
            NonZeroU16::new(2).unwrap(),
            NonZeroU32::new(48_000).unwrap(),
            vec![1.0, 0.5, 0.25, -0.25],
        );
        let prepared_source: SparseSource = Box::new(samples);
        let payload = SparseRuntimeEndpointControl::prepare_payload(
            prepared_source,
            2,
            2,
            routes,
            gains,
            cue_control.render_control(),
        );
        let key = CueKey {
            id: CueId(42),
            generation: 1,
        };
        if let Err(payload) = control.try_add_payload(key, payload) {
            drop(payload);
            panic!("the bounded Sparse Runtime command queue unexpectedly rejected Add");
        }

        let rendered = [
            source.next().unwrap(),
            source.next().unwrap(),
            source.next().unwrap(),
            source.next().unwrap(),
        ];
        assert_eq!(rendered, [0.5, 0.25, 0.125, -0.125]);
    }
}
