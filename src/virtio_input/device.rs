//! Feature negotiation, event-buffer contract and polling state machine.

use super::*;
use crate::virtio::status;

/// Completed event-buffer source (transport adapter).
///
/// `next_buffer` copies the used bytes of one completed descriptor into `out`
/// and returns its length. The transport must keep the descriptor alive until
/// `recycle` resubmits it. A returned length above `out.len()` is reported as
/// [`VirtioInputError::EventBufferTooSmall`].
pub trait EventQueue {
    fn next_buffer(&mut self, out: &mut [u8]) -> Result<Option<usize>, VirtioInputError>;
    fn recycle(&mut self);
}

/// Destination for decoded evdev events.
///
/// The kernel adapter wraps `kernel_gfx::input::EventQueue` (a newtype is
/// required by Rust's orphan rules) and injects source id and timestamp.
/// Returning `false` means the event was dropped by the sink.
pub trait EventSink {
    fn push_event(&mut self, event: VirtioInputEvent) -> bool;
}

/// Summary of one [`VirtioInput::poll_events`] call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PollReport {
    pub buffers: u32,
    pub events: u32,
    pub batches: u32,
    pub syn_dropped: u32,
    pub skipped_repeat: u32,
    pub sink_dropped: u32,
}

/// Driver-side virtio-input state machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VirtioInput {
    status: u8,
    features: u64,
    batches: u32,
    syn_dropped: u32,
    pending_batch: bool,
}

impl VirtioInput {
    pub const fn new() -> Self {
        Self {
            status: 0,
            features: 0,
            batches: 0,
            syn_dropped: 0,
            pending_batch: false,
        }
    }

    pub const fn status(&self) -> u8 {
        self.status
    }

    pub const fn features(&self) -> u64 {
        self.features
    }

    pub const fn repeat_enabled(&self) -> bool {
        self.features & F_REPEAT != 0
    }

    pub const fn is_ready(&self) -> bool {
        self.status & (status::DRIVER_OK | status::FAILED) == status::DRIVER_OK
    }

    pub const fn batches(&self) -> u32 {
        self.batches
    }

    pub const fn syn_dropped(&self) -> u32 {
        self.syn_dropped
    }

    pub const fn pending_batch(&self) -> bool {
        self.pending_batch
    }

    /// First negotiation step; returns the status byte to write.
    pub fn acknowledge(&mut self) -> Result<u8, VirtioInputError> {
        if self.status != 0 {
            return Err(VirtioInputError::InvalidStatus {
                expected: 0,
                actual: self.status,
            });
        }
        self.status = status::ACKNOWLEDGE;
        Ok(self.status)
    }

    /// Negotiate the input-specific feature subset after `ACKNOWLEDGE`.
    ///
    /// Transport features (for example `VIRTIO_F_VERSION_1`) belong to the
    /// transport. `requested` must be zero or [`F_REPEAT`]. Returns the
    /// accepted bits and advances to `ACK|DRIVER|FEATURES_OK`.
    pub fn negotiate_features(
        &mut self,
        offered: u64,
        requested: u64,
    ) -> Result<u64, VirtioInputError> {
        if self.status != status::ACKNOWLEDGE {
            return Err(VirtioInputError::InvalidStatus {
                expected: status::ACKNOWLEDGE,
                actual: self.status,
            });
        }
        let missing = requested & !offered;
        if missing != 0 {
            return Err(VirtioInputError::FeatureNotOffered { feature: missing });
        }
        if requested & !SUPPORTED_FEATURES != 0 {
            return Err(VirtioInputError::UnsupportedFeatures {
                requested,
                supported: SUPPORTED_FEATURES,
            });
        }
        self.features = requested;
        self.status = status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK;
        Ok(self.features)
    }

    /// Validate the device status readback after offering features.
    pub fn confirm_features(&mut self, actual: u8) -> Result<(), VirtioInputError> {
        if actual & status::FEATURES_OK == 0 {
            self.status |= status::FAILED;
            return Err(VirtioInputError::FeaturesRejected);
        }
        Ok(())
    }

    /// Final negotiation step; returns the status byte to write.
    pub fn driver_ok(&mut self) -> Result<u8, VirtioInputError> {
        if self.status & status::FEATURES_OK == 0 || self.status & status::FAILED != 0 {
            return Err(VirtioInputError::InvalidStatus {
                expected: status::FEATURES_OK,
                actual: self.status,
            });
        }
        self.status |= status::DRIVER_OK;
        Ok(self.status)
    }

    pub fn fail(&mut self) {
        self.status |= status::FAILED;
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Drain every completed event buffer into `sink`.
    ///
    /// Each completed buffer must contain whole 8-byte events. All events are
    /// decoded and validated before any of them is delivered, so a malformed
    /// buffer does not partially update the sink. Repeat events are filtered
    /// unless [`F_REPEAT`] was negotiated. SYN_REPORT/SYN_DROPPED are forwarded
    /// and counted; they are what closes an evdev batch in the sink.
    pub fn poll_events<Q: EventQueue, S: EventSink>(
        &mut self,
        queue: &mut Q,
        sink: &mut S,
    ) -> Result<PollReport, VirtioInputError> {
        if !self.is_ready() {
            return Err(VirtioInputError::NotReady);
        }
        let mut report = PollReport::default();
        let mut buffer = [0u8; MAX_EVENT_BUFFER];
        let mut decoded = [VirtioInputEvent::ZERO; MAX_EVENTS_PER_BUFFER];
        while let Some(used) = queue.next_buffer(&mut buffer)? {
            if used > buffer.len() {
                queue.recycle();
                return Err(VirtioInputError::EventBufferTooSmall {
                    used,
                    capacity: buffer.len(),
                });
            }
            let count = match decode_events(&buffer[..used], &mut decoded) {
                Ok(count) => count,
                Err(error) => {
                    queue.recycle();
                    return Err(error);
                }
            };
            for event in &decoded[..count] {
                if event.type_ == ev::KEY && event.value == ev::KEY_REPEAT && !self.repeat_enabled()
                {
                    report.skipped_repeat = report.skipped_repeat.saturating_add(1);
                    continue;
                }
                match (event.type_, event.code) {
                    (ev::SYN, ev::SYN_REPORT) => {
                        self.batches = self.batches.saturating_add(1);
                        report.batches = report.batches.saturating_add(1);
                        self.pending_batch = false;
                    }
                    (ev::SYN, ev::SYN_DROPPED) => {
                        self.syn_dropped = self.syn_dropped.saturating_add(1);
                        report.syn_dropped = report.syn_dropped.saturating_add(1);
                        self.pending_batch = false;
                    }
                    (ev::SYN, _) => {}
                    _ => self.pending_batch = true,
                }
                report.events = report.events.saturating_add(1);
                if !sink.push_event(*event) {
                    report.sink_dropped = report.sink_dropped.saturating_add(1);
                }
            }
            report.buffers = report.buffers.saturating_add(1);
            queue.recycle();
        }
        Ok(report)
    }
}
