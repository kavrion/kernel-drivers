//! Polling virtio-gpu 2D driver state machine.
//!
//! [`VirtioGpu2D`] sits on a small [`GpuQueue`] adapter. The adapter publishes
//! one command/response descriptor pair on the control queue, notifies the
//! device and reports used-ring completions. The driver owns the command and
//! response buffers, so a timed-out request never leaves the device pointing at
//! dead stack memory.

use crate::virtio_gpu::codec::{CapsetInfo, DisplayInfo, GpuCommand, Response};
use crate::virtio_gpu::error::GpuError;
use crate::virtio_gpu::protocol::{
    ATTACH_BACKING_SIZE, GpuFormat, MEM_ENTRY_SIZE, MemEntry, RESP_DISPLAY_INFO_SIZE, Rect, resp,
};
use crate::virtio_gpu::resource::{MAX_BACKING_ENTRIES, Resource, ResourceSpec, ResourceTable};

/// Maximum encoded command the driver can produce.
pub const MAX_COMMAND_BYTES: usize = ATTACH_BACKING_SIZE + MAX_BACKING_ENTRIES * MEM_ENTRY_SIZE;
/// Response buffer size; large enough for `GET_DISPLAY_INFO`.
pub const MAX_RESPONSE_BYTES: usize = RESP_DISPLAY_INFO_SIZE;
/// Default number of used-ring polls before a command times out.
pub const DEFAULT_POLL_LIMIT: u32 = 1_000_000;

/// Control-queue adapter.
///
/// Implementations own the split-ring DMA buffers (or a host-side
/// simulation). `submit` must publish exactly two descriptors, a readable one
/// for `command` and a writable one for `response`, notify the device and keep
/// both mappings valid until `poll_used` reports the request as used. The
/// response slice must not be accessed between the two calls.
pub trait GpuQueue {
    /// Publish and notify one command/response pair.
    fn submit(&mut self, command: &[u8], response: &mut [u8]) -> Result<(), GpuError>;

    /// Poll the used ring without blocking.
    ///
    /// Returns the used length of the in-flight response, or `None` when the
    /// device has not completed it yet.
    fn poll_used(&mut self) -> Result<Option<u32>, GpuError>;

    /// Copy a completed device response into `out`.
    ///
    /// Real DMA transports write the response into their own mapped buffer, so
    /// the slice passed to [`GpuQueue::submit`] is not the final destination.
    /// They override this hook and copy the bytes after [`GpuQueue::poll_used`]
    /// reports the request as used. Host simulations that filled `response`
    /// directly during `submit` keep the no-op default.
    fn read_response(&mut self, _out: &mut [u8]) -> Result<(), GpuError> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InFlight {
    fence: u64,
    expected: u32,
}

/// Transport-agnostic virtio-gpu 2D driver.
///
/// The state machine handles at most one command in flight. All methods are
/// synchronous: they submit, poll the used ring up to the configured budget and
/// decode the response. A timeout leaves the driver marked busy; the transport
/// must reset the queue/device before it can be reused.
pub struct VirtioGpu2D<Q: GpuQueue> {
    queue: Q,
    resources: ResourceTable,
    next_fence: u64,
    poll_limit: u32,
    command: [u8; MAX_COMMAND_BYTES],
    response: [u8; MAX_RESPONSE_BYTES],
    in_flight: Option<InFlight>,
}

impl<Q: GpuQueue> VirtioGpu2D<Q> {
    /// Build a driver for a device exposing `num_scanouts` scanouts.
    pub fn new(queue: Q, num_scanouts: u32) -> Result<Self, GpuError> {
        Self::with_poll_limit(queue, num_scanouts, DEFAULT_POLL_LIMIT)
    }

    /// Build a driver with an explicit used-ring poll budget.
    pub fn with_poll_limit(queue: Q, num_scanouts: u32, poll_limit: u32) -> Result<Self, GpuError> {
        if poll_limit == 0 {
            return Err(GpuError::InvalidPollLimit);
        }
        let resources = ResourceTable::new(num_scanouts)?;
        Ok(Self {
            queue,
            resources,
            next_fence: 1,
            poll_limit,
            command: [0; MAX_COMMAND_BYTES],
            response: [0; MAX_RESPONSE_BYTES],
            in_flight: None,
        })
    }

    /// Borrow the queue adapter.
    pub const fn queue(&self) -> &Q {
        &self.queue
    }

    /// Mutably borrow the queue adapter.
    pub const fn queue_mut(&mut self) -> &mut Q {
        &mut self.queue
    }

    /// Fence of the in-flight command, if any.
    pub const fn in_flight(&self) -> Option<u64> {
        match self.in_flight {
            Some(in_flight) => Some(in_flight.fence),
            None => None,
        }
    }

    pub const fn num_scanouts(&self) -> u32 {
        self.resources.num_scanouts()
    }

    /// Snapshot of a tracked resource.
    pub fn resource(&self, resource_id: u32) -> Option<Resource> {
        self.resources.get(resource_id).copied()
    }

    /// Resource currently bound to a scanout.
    pub fn scanout(&self, scanout_id: u32) -> Option<u32> {
        self.resources.scanout(scanout_id)
    }

    pub fn resource_count(&self) -> usize {
        self.resources.resource_count()
    }

    /// Query the device display modes.
    pub fn get_display_info(&mut self) -> Result<DisplayInfo, GpuError> {
        let used = self.transact(&GpuCommand::GetDisplayInfo, resp::OK_DISPLAY_INFO)?;
        let response = Response::parse(&self.response, used)?;
        response.display_info()
    }

    /// Query one capset descriptor.
    pub fn get_capset_info(&mut self, capset_index: u32) -> Result<CapsetInfo, GpuError> {
        let command = GpuCommand::GetCapsetInfo { capset_index };
        let used = self.transact(&command, resp::OK_CAPSET_INFO)?;
        let response = Response::parse(&self.response, used)?;
        response.capset_info()
    }

    /// Create a 2D resource and return its driver-assigned identifier.
    pub fn create_resource(&mut self, spec: ResourceSpec) -> Result<u32, GpuError> {
        let resource_id = self.resources.allocate(spec)?;
        let command = GpuCommand::ResourceCreate2d {
            resource_id,
            format: spec.format(),
            width: spec.width(),
            height: spec.height(),
        };
        match self.transact(&command, resp::OK_NODATA) {
            Ok(_) => Ok(resource_id),
            Err(error) => {
                let _ = self.resources.remove(resource_id);
                Err(error)
            }
        }
    }

    /// Attach DMA backing to a resource.
    ///
    /// The pitch must be the 32bpp row size (`width * 4`) and the segments must
    /// cover the full resource.
    pub fn attach_backing(
        &mut self,
        resource_id: u32,
        entries: &[MemEntry],
        pitch: u32,
    ) -> Result<(), GpuError> {
        self.resources.attach(resource_id, entries, pitch)?;
        let command = GpuCommand::ResourceAttachBacking {
            resource_id,
            entries,
        };
        match self.transact(&command, resp::OK_NODATA) {
            Ok(_) => Ok(()),
            Err(error) => {
                let _ = self.resources.detach(resource_id);
                Err(error)
            }
        }
    }

    /// Detach the backing memory of a resource.
    pub fn detach_backing(&mut self, resource_id: u32) -> Result<(), GpuError> {
        let resource = self.resource_or_error(resource_id)?;
        if resource.backing().is_none() {
            return Err(GpuError::NotAttached(resource_id));
        }
        let command = GpuCommand::ResourceDetachBacking { resource_id };
        self.transact(&command, resp::OK_NODATA)?;
        self.resources.detach(resource_id)
    }

    /// Bind a resource to a scanout; `resource_id == 0` disables it.
    pub fn set_scanout(&mut self, scanout_id: u32, resource_id: u32) -> Result<(), GpuError> {
        if scanout_id >= self.num_scanouts() {
            return Err(GpuError::InvalidScanout(scanout_id));
        }
        let rect = if resource_id == 0 {
            Rect::default()
        } else {
            self.resource_or_error(resource_id)?.spec().rect()
        };
        let command = GpuCommand::SetScanout {
            scanout_id,
            resource_id,
            rect,
        };
        self.transact(&command, resp::OK_NODATA)?;
        self.resources.set_scanout(scanout_id, resource_id)
    }

    /// Flush a resource rectangle to the host.
    pub fn flush(&mut self, resource_id: u32, rect: Rect) -> Result<(), GpuError> {
        let resource = self.resource_or_error(resource_id)?;
        if resource.backing().is_none() {
            return Err(GpuError::NotAttached(resource_id));
        }
        let spec = resource.spec();
        if !rect.fits_within(spec.width(), spec.height()) {
            return Err(GpuError::InvalidRect);
        }
        let command = GpuCommand::ResourceFlush { resource_id, rect };
        self.transact(&command, resp::OK_NODATA).map(|_used| ())
    }

    /// Copy guest backing memory into the host resource.
    pub fn transfer_to_host(
        &mut self,
        resource_id: u32,
        rect: Rect,
        offset: u64,
    ) -> Result<(), GpuError> {
        let resource = self.resource_or_error(resource_id)?;
        let spec = resource.spec();
        let backing = resource
            .backing()
            .ok_or(GpuError::NotAttached(resource_id))?;
        if !rect.fits_within(spec.width(), spec.height()) {
            return Err(GpuError::InvalidRect);
        }
        if !offset.is_multiple_of(u64::from(GpuFormat::BYTES_PER_PIXEL)) {
            return Err(GpuError::InvalidOffset(offset));
        }
        let span = u64::from(spec.pitch())
            .checked_mul(u64::from(rect.height))
            .ok_or(GpuError::TransferOutOfBounds)?;
        let end = offset
            .checked_add(span)
            .ok_or(GpuError::TransferOutOfBounds)?;
        if end > backing.total_len() {
            return Err(GpuError::TransferOutOfBounds);
        }
        let command = GpuCommand::TransferToHost2d {
            resource_id,
            rect,
            offset,
        };
        self.transact(&command, resp::OK_NODATA).map(|_used| ())
    }

    /// Destroy a resource and clear its scanout assignments.
    pub fn destroy_resource(&mut self, resource_id: u32) -> Result<(), GpuError> {
        let _ = self.resource_or_error(resource_id)?;
        let command = GpuCommand::ResourceUnref { resource_id };
        self.transact(&command, resp::OK_NODATA)?;
        self.resources.remove(resource_id).map(|_resource| ())
    }

    fn resource_or_error(&self, resource_id: u32) -> Result<Resource, GpuError> {
        self.resources
            .get(resource_id)
            .copied()
            .ok_or(GpuError::ResourceNotFound(resource_id))
    }

    fn transact(&mut self, command: &GpuCommand<'_>, expected: u32) -> Result<usize, GpuError> {
        if self.in_flight.is_some() {
            return Err(GpuError::Busy);
        }
        let fence = self.next_fence;
        let length = command.encode(fence, &mut self.command)?;
        self.next_fence = if fence == u64::MAX { 1 } else { fence + 1 };
        self.queue
            .submit(&self.command[..length], &mut self.response)?;
        self.in_flight = Some(InFlight { fence, expected });

        let mut polls = 0;
        while polls < self.poll_limit {
            match self.queue.poll_used()? {
                Some(used) => {
                    let used = used as usize;
                    let result = self.queue.read_response(&mut self.response).and_then(|()| {
                        let response = Response::parse(&self.response, used)?;
                        response.expect_type(expected)?;
                        response.expect_fence(fence)?;
                        Ok(())
                    });
                    self.in_flight = None;
                    result?;
                    return Ok(used);
                }
                None => {
                    polls = polls.saturating_add(1);
                    core::hint::spin_loop();
                }
            }
        }
        Err(GpuError::Timeout)
    }
}

#[cfg(test)]
mod tests;
