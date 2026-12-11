//! Deterministic in-memory virtio-gpu device for host tests.
//!
//! [`MockGpu`] implements [`GpuQueue`] without DMA or MMIO. It parses the
//! command bytes, updates a small resource/scanout model, writes a valid
//! response into the caller buffer and hands the used length back on the next
//! `poll_used` call. Fault injection covers device errors and malformed used
//! lengths.

use crate::virtio_gpu::codec::{Reader, Writer};
use crate::virtio_gpu::device::GpuQueue;
use crate::virtio_gpu::error::GpuError;
use crate::virtio_gpu::protocol::{
    self, ATTACH_BACKING_SIZE, CTRL_HDR_SIZE, DisplayOne, FLAG_FENCE, MAX_SCANOUTS, MEM_ENTRY_SIZE,
    Rect, cmd, resp,
};
use crate::virtio_gpu::resource::MAX_RESOURCES;

/// One-shot (until cleared) fault injected into the mock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MockFault {
    /// Override the response type with `t`.
    ResponseType(u32),
    /// Add `delta` to the used length reported to the driver.
    UsedLenDelta(i64),
    /// Echo a fence identifier one greater than the command's.
    WrongFence,
    /// Never report the request as used.
    NoCompletion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MockResource {
    id: u32,
    attached: bool,
}

/// Simulated virtio-gpu 2D device.
pub struct MockGpu {
    scanouts: [DisplayOne; MAX_SCANOUTS],
    scanout_resources: [Option<u32>; MAX_SCANOUTS],
    resources: [Option<MockResource>; MAX_RESOURCES],
    pending: Option<u32>,
    fault: Option<MockFault>,
    command_count: u32,
    completed_count: u32,
    last_type: u32,
    last_fence: u64,
}

impl Default for MockGpu {
    fn default() -> Self {
        let mut scanouts = [DisplayOne::default(); MAX_SCANOUTS];
        let modes = [(1024, 768), (800, 600), (640, 480), (1280, 720)];
        for (scanout, (width, height)) in scanouts.iter_mut().zip(modes) {
            *scanout = DisplayOne::new(Rect::new(0, 0, width, height), true);
        }
        Self {
            scanouts,
            scanout_resources: [None; MAX_SCANOUTS],
            resources: [None; MAX_RESOURCES],
            pending: None,
            fault: None,
            command_count: 0,
            completed_count: 0,
            last_type: 0,
            last_fence: 0,
        }
    }
}

impl MockGpu {
    /// Build a device with four enabled scanouts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inject a fault until [`Self::clear_fault`] is called.
    pub fn set_fault(&mut self, fault: MockFault) {
        self.fault = Some(fault);
    }

    /// Remove any injected fault.
    pub fn clear_fault(&mut self) {
        self.fault = None;
    }

    pub const fn command_count(&self) -> u32 {
        self.command_count
    }

    pub const fn completed_count(&self) -> u32 {
        self.completed_count
    }

    pub const fn last_fence(&self) -> u64 {
        self.last_fence
    }

    pub const fn last_type(&self) -> u32 {
        self.last_type
    }

    pub fn resource_count(&self) -> usize {
        self.resources.iter().flatten().count()
    }

    /// Resource currently bound to a scanout, if any.
    pub fn scanout_resource(&self, scanout_id: u32) -> Option<u32> {
        self.scanout_resources
            .get(scanout_id as usize)
            .copied()
            .flatten()
    }

    fn resource(&self, resource_id: u32) -> Option<&MockResource> {
        self.resources
            .iter()
            .flatten()
            .find(|resource| resource.id == resource_id)
    }

    fn clear_scanouts(&mut self, resource_id: u32) {
        for slot in &mut self.scanout_resources {
            if *slot == Some(resource_id) {
                *slot = None;
            }
        }
    }

    fn resource_mut(&mut self, resource_id: u32) -> Option<&mut MockResource> {
        self.resources
            .iter_mut()
            .flatten()
            .find(|resource| resource.id == resource_id)
    }

    fn simulate(&mut self, type_: u32, command: &[u8]) -> MockReply {
        let payload = match command.get(CTRL_HDR_SIZE..) {
            Some(payload) => payload,
            None => return MockReply::Error(resp::ERR_INVALID_PARAMETER),
        };
        let mut reader = Reader::new(payload);
        match type_ {
            cmd::GET_DISPLAY_INFO => MockReply::DisplayInfo,
            cmd::RESOURCE_CREATE_2D => {
                let Ok(resource_id) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                let Ok(format) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                let Ok(width) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                let Ok(height) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                if resource_id == 0
                    || width == 0
                    || height == 0
                    || protocol::GpuFormat::from_raw(format).is_none()
                    || self.resource(resource_id).is_some()
                {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                }
                let slot = match self.resources.iter_mut().find(|slot| slot.is_none()) {
                    Some(slot) => slot,
                    None => return MockReply::Error(resp::ERR_OUT_OF_MEMORY),
                };
                *slot = Some(MockResource {
                    id: resource_id,
                    attached: false,
                });
                MockReply::NoData
            }
            cmd::RESOURCE_UNREF => {
                let Ok(resource_id) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                let index =
                    match self.resources.iter().position(
                        |slot| matches!(slot, Some(resource) if resource.id == resource_id),
                    ) {
                        Some(index) => index,
                        None => return MockReply::Error(resp::ERR_INVALID_RESOURCE_ID),
                    };
                if let Some(slot) = self.resources.get_mut(index) {
                    let _ = slot.take();
                }
                self.clear_scanouts(resource_id);
                MockReply::NoData
            }
            cmd::SET_SCANOUT => {
                let Ok(_rect) = reader.bytes(16) else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                let Ok(scanout_id) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                let Ok(resource_id) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                if scanout_id >= MAX_SCANOUTS as u32 {
                    return MockReply::Error(resp::ERR_INVALID_SCANOUT_ID);
                }
                if resource_id != 0 && self.resource(resource_id).is_none() {
                    return MockReply::Error(resp::ERR_INVALID_RESOURCE_ID);
                }
                let slot = match self.scanout_resources.get_mut(scanout_id as usize) {
                    Some(slot) => slot,
                    None => return MockReply::Error(resp::ERR_INVALID_SCANOUT_ID),
                };
                *slot = if resource_id == 0 {
                    None
                } else {
                    Some(resource_id)
                };
                MockReply::NoData
            }
            cmd::RESOURCE_FLUSH => {
                let Ok(_rect) = reader.bytes(16) else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                let Ok(resource_id) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                if self.resource(resource_id).is_none() {
                    return MockReply::Error(resp::ERR_INVALID_RESOURCE_ID);
                }
                MockReply::NoData
            }
            cmd::TRANSFER_TO_HOST_2D => {
                let Ok(_rect) = reader.bytes(16) else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                let Ok(_offset) = reader.u64() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                let Ok(resource_id) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                if self.resource(resource_id).is_none() {
                    return MockReply::Error(resp::ERR_INVALID_RESOURCE_ID);
                }
                MockReply::NoData
            }
            cmd::RESOURCE_ATTACH_BACKING => {
                let Ok(resource_id) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                let Ok(nr_entries) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                let needed = (nr_entries as usize)
                    .checked_mul(MEM_ENTRY_SIZE)
                    .and_then(|bytes| ATTACH_BACKING_SIZE.checked_add(bytes));
                let enough = matches!(needed, Some(needed) if command.len() >= needed);
                if !enough || nr_entries == 0 {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                }
                if self.resource(resource_id).is_none() {
                    return MockReply::Error(resp::ERR_INVALID_RESOURCE_ID);
                }
                let mut _total = 0u64;
                for _ in 0..nr_entries {
                    let Ok(addr) = reader.u64() else {
                        return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                    };
                    let Ok(length) = reader.u32() else {
                        return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                    };
                    let Ok(_padding) = reader.u32() else {
                        return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                    };
                    if addr == 0 || length == 0 {
                        return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                    }
                    _total = match _total.checked_add(u64::from(length)) {
                        Some(total) => total,
                        None => return MockReply::Error(resp::ERR_INVALID_PARAMETER),
                    };
                }
                let resource = match self.resource_mut(resource_id) {
                    Some(resource) => resource,
                    None => return MockReply::Error(resp::ERR_INVALID_RESOURCE_ID),
                };
                if resource.attached {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                }
                resource.attached = true;
                MockReply::NoData
            }
            cmd::RESOURCE_DETACH_BACKING => {
                let Ok(resource_id) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                let resource = match self.resource_mut(resource_id) {
                    Some(resource) => resource,
                    None => return MockReply::Error(resp::ERR_INVALID_RESOURCE_ID),
                };
                if !resource.attached {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                }
                resource.attached = false;
                MockReply::NoData
            }
            cmd::GET_CAPSET_INFO => {
                let Ok(index) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                MockReply::CapsetInfo {
                    id: index + 1,
                    max_version: 1,
                    max_size: 64,
                }
            }
            cmd::GET_CAPSET => {
                let Ok(id) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                let Ok(_version) = reader.u32() else {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                };
                if id == 0 {
                    return MockReply::Error(resp::ERR_INVALID_PARAMETER);
                }
                MockReply::Capset
            }
            _ => MockReply::Error(resp::ERR_UNSPEC),
        }
    }
}

impl GpuQueue for MockGpu {
    fn submit(&mut self, command: &[u8], response: &mut [u8]) -> Result<(), GpuError> {
        if self.pending.is_some() {
            return Err(GpuError::Busy);
        }
        if command.len() < CTRL_HDR_SIZE {
            return Err(GpuError::TruncatedCommand {
                length: command.len(),
                minimum: CTRL_HDR_SIZE,
            });
        }
        let mut reader = Reader::new(command);
        // `command.len()` was checked above; reader errors would be a codec bug.
        let type_ = reader.u32()?;
        let flags = reader.u32()?;
        let fence = reader.u64()?;
        let _ctx_id = reader.u32()?;
        let _ring = reader.bytes(4)?;
        self.command_count = self.command_count.saturating_add(1);
        self.last_type = type_;
        self.last_fence = fence;

        let reply = self.simulate(type_, command);
        let natural_type = match reply {
            MockReply::NoData => resp::OK_NODATA,
            MockReply::DisplayInfo => resp::OK_DISPLAY_INFO,
            MockReply::CapsetInfo { .. } => resp::OK_CAPSET_INFO,
            MockReply::Capset => resp::OK_CAPSET,
            MockReply::Error(type_) => type_,
        };
        let forced = match self.fault {
            Some(MockFault::ResponseType(type_)) => Some(type_),
            _ => None,
        };
        let response_type = forced.unwrap_or(natural_type);
        let response_fence = match self.fault {
            Some(MockFault::WrongFence) => fence.wrapping_add(1),
            _ => fence,
        };

        let mut writer = Writer::new(response);
        writer.u32(response_type)?;
        writer.u32(flags & FLAG_FENCE)?;
        writer.u64(response_fence)?;
        writer.u32(0)?;
        writer.bytes(&[0, 0, 0, 0])?;
        if forced.is_none() {
            match reply {
                MockReply::DisplayInfo => {
                    for scanout in &self.scanouts {
                        writer.u32(scanout.rect.x)?;
                        writer.u32(scanout.rect.y)?;
                        writer.u32(scanout.rect.width)?;
                        writer.u32(scanout.rect.height)?;
                        writer.u32(scanout.enabled)?;
                        writer.u32(scanout.flags)?;
                    }
                }
                MockReply::CapsetInfo {
                    id,
                    max_version,
                    max_size,
                } => {
                    writer.u32(id)?;
                    writer.u32(max_version)?;
                    writer.u32(max_size)?;
                    writer.u32(0)?;
                }
                MockReply::Capset => {
                    for _ in 0..4 {
                        writer.u32(0xabab_abab)?;
                    }
                }
                MockReply::NoData | MockReply::Error(_) => {}
            }
        }
        let used = u32::try_from(writer.position()).unwrap_or(u32::MAX);
        self.pending = Some(match self.fault {
            Some(MockFault::UsedLenDelta(delta)) => adjust_used(used, delta),
            _ => used,
        });
        Ok(())
    }

    fn poll_used(&mut self) -> Result<Option<u32>, GpuError> {
        if matches!(self.fault, Some(MockFault::NoCompletion)) {
            return Ok(None);
        }
        let used = self.pending.take();
        if used.is_some() {
            self.completed_count = self.completed_count.saturating_add(1);
        }
        Ok(used)
    }
}

fn adjust_used(used: u32, delta: i64) -> u32 {
    let adjusted = i64::from(used).saturating_add(delta);
    if adjusted <= 0 {
        0
    } else if adjusted > i64::from(u32::MAX) {
        u32::MAX
    } else {
        adjusted as u32
    }
}

enum MockReply {
    NoData,
    DisplayInfo,
    CapsetInfo {
        id: u32,
        max_version: u32,
        max_size: u32,
    },
    Capset,
    Error(u32),
}

#[cfg(test)]
mod tests;
