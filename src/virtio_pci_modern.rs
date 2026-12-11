//! Modern (virtio 1.0+) virtio PCI transport over capability windows.
//!
//! The transport discovers the common, notify, ISR and device-specific
//! capabilities (`PCI_CAP_ID_VENDOR_SPECIFIC` with a virtio `cfg_type`),
//! decodes the BARs including 64-bit memory BARs, maps each window through
//! [`MmioRegion`], and programs one split queue per call to
//! [`ModernVirtioPci::setup_queue`].
//!
//! Access rules follow the PCI transport specification: 64-bit feature words
//! and queue address fields are written as two 32-bit little-endian accesses,
//! device configuration 64-bit fields are read as two 32-bit accesses, and the
//! status byte is never accessed together with another register.
//!
//! Limits: one queue per call, polling only, no MSI-X, no IOMMU and no packed
//! rings. `probe` requires a [`MmioMapper`] from the kernel; host tests build
//! the transport from mock windows with
//! [`ModernVirtioPci::from_capabilities`].

use core::hint::spin_loop;

use kernel_core::mem::PhysAddr;
use kernel_core::mmio::{MmioAccess, MmioMapper, MmioRegion};
use kernel_core::{KernelError, KernelResult};

use crate::pci::{Bar, PciAddress, PciConfig};
use crate::virtio::{QueueLayout, VirtioQueue, status};

/// Common configuration register offsets (`struct virtio_pci_common_cfg`).
pub mod common {
    pub const DEVICE_FEATURE_SELECT: u16 = 0x00;
    pub const DEVICE_FEATURE: u16 = 0x04;
    pub const DRIVER_FEATURE_SELECT: u16 = 0x08;
    pub const DRIVER_FEATURE: u16 = 0x0c;
    pub const MSIX_CONFIG: u16 = 0x10;
    pub const NUM_QUEUES: u16 = 0x12;
    pub const DEVICE_STATUS: u16 = 0x14;
    pub const CONFIG_GENERATION: u16 = 0x15;
    pub const QUEUE_SELECT: u16 = 0x16;
    pub const QUEUE_SIZE: u16 = 0x18;
    pub const QUEUE_MSIX_VECTOR: u16 = 0x1a;
    pub const QUEUE_ENABLE: u16 = 0x1c;
    pub const QUEUE_NOTIFY_OFF: u16 = 0x1e;
    pub const QUEUE_DESC: u16 = 0x20;
    pub const QUEUE_AVAIL: u16 = 0x28;
    pub const QUEUE_USED: u16 = 0x30;
    /// Size of the common configuration structure.
    pub const SIZE: u16 = 0x38;
}

mod caps;

pub use caps::{VirtioPciCapability, VirtioPciCaps, cap_type};

/// Number of reset-status polls before reporting a timeout.
pub const RESET_POLL_LIMIT: usize = 1_000;

/// One programmed split queue.
///
/// The ring geometry and validation come from [`VirtioQueue`]; this type only
/// adds the device-specific notify offset calculated from the notify
/// capability multiplier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitQueue {
    queue: VirtioQueue,
    notify_offset: u64,
}

impl SplitQueue {
    pub const fn queue(self) -> VirtioQueue {
        self.queue
    }

    pub const fn index(self) -> u16 {
        self.queue.index()
    }

    pub const fn size(self) -> u16 {
        self.queue.size()
    }

    pub const fn layout(self) -> QueueLayout {
        self.queue.layout()
    }

    pub const fn descriptor_table(self) -> PhysAddr {
        self.queue.descriptor_table()
    }

    pub const fn avail_ring(self) -> PhysAddr {
        self.queue.avail_ring()
    }

    pub const fn used_ring(self) -> PhysAddr {
        self.queue.used_ring()
    }

    /// Byte offset inside the notify window for this queue.
    pub const fn notify_offset(self) -> u64 {
        self.notify_offset
    }
}

/// Modern virtio PCI transport.
///
/// The default backend is a [`MmioRegion`]; host tests may instantiate the
/// generic type with their own [`MmioAccess`] mock.
pub struct ModernVirtioPci<M: MmioAccess = MmioRegion> {
    common: M,
    notify: M,
    isr: Option<M>,
    device: Option<M>,
    notify_off_multiplier: u32,
    device_features: u64,
    driver_features: u64,
    status: u8,
}

impl ModernVirtioPci<MmioRegion> {
    /// Discover, map and open one modern virtio PCI function.
    pub fn probe<C: PciConfig, D: MmioMapper>(
        config: &mut C,
        address: PciAddress,
        mapper: &mut D,
    ) -> KernelResult<Self> {
        let caps = VirtioPciCaps::discover(config, address)?;
        let common = map_capability(mapper, &caps.bars(), &caps.common())?;
        let notify = map_capability(mapper, &caps.bars(), &caps.notify())?;
        let isr = caps
            .isr()
            .map(|capability| map_capability(mapper, &caps.bars(), &capability))
            .transpose()?;
        let device = caps
            .device()
            .map(|capability| map_capability(mapper, &caps.bars(), &capability))
            .transpose()?;
        Self::from_capabilities(
            common,
            notify,
            isr,
            device,
            caps.notify().notify_off_multiplier().unwrap_or(0),
        )
    }
}

impl<M: MmioAccess> ModernVirtioPci<M> {
    /// Build the transport from already mapped windows.
    ///
    /// `common` must cover the full common configuration structure and
    /// `notify` at least one 16-bit notification. A device-specific window is
    /// optional for device types without configuration.
    pub fn from_capabilities(
        common: M,
        notify: M,
        isr: Option<M>,
        device: Option<M>,
        notify_off_multiplier: u32,
    ) -> KernelResult<Self> {
        if common.len() < u64::from(common::SIZE) {
            return Err(KernelError::Corrupted);
        }
        if notify.len() < 2 {
            return Err(KernelError::Corrupted);
        }
        if let Some(isr) = &isr
            && isr.len() < 1
        {
            return Err(KernelError::Corrupted);
        }
        if let Some(device) = &device
            && device.is_empty()
        {
            return Err(KernelError::Corrupted);
        }
        Ok(Self {
            common,
            notify,
            isr,
            device,
            notify_off_multiplier,
            device_features: 0,
            driver_features: 0,
            status: 0,
        })
    }

    pub const fn common(&self) -> &M {
        &self.common
    }

    pub fn common_mut(&mut self) -> &mut M {
        &mut self.common
    }

    pub const fn notify_region(&self) -> &M {
        &self.notify
    }

    pub fn notify_region_mut(&mut self) -> &mut M {
        &mut self.notify
    }

    pub const fn isr_region(&self) -> Option<&M> {
        self.isr.as_ref()
    }

    pub const fn device_region(&self) -> Option<&M> {
        self.device.as_ref()
    }

    pub const fn notify_off_multiplier(&self) -> u32 {
        self.notify_off_multiplier
    }

    /// Cached device-feature value from the last read/negotiation.
    pub const fn device_features(&self) -> u64 {
        self.device_features
    }

    /// Cached driver-feature value from the last negotiation.
    pub const fn driver_features(&self) -> u64 {
        self.driver_features
    }

    /// Cached status byte; use [`ModernVirtioPci::read_status`] to refresh.
    pub const fn status(&self) -> u8 {
        self.status
    }

    /// Read the status byte and refresh the cache.
    pub fn read_status(&mut self) -> KernelResult<u8> {
        let value = self.common.read_u8(usize::from(common::DEVICE_STATUS))?;
        self.status = value;
        Ok(value)
    }

    /// Write the whole status byte.
    pub fn set_status(&mut self, value: u8) -> KernelResult<()> {
        self.common
            .write_u8(usize::from(common::DEVICE_STATUS), value)?;
        self.status = value;
        Ok(())
    }

    /// Reset the device and poll until the status byte reads zero.
    pub fn reset(&mut self) -> KernelResult<()> {
        self.set_status(0)?;
        self.device_features = 0;
        self.driver_features = 0;
        for _ in 0..RESET_POLL_LIMIT {
            let value = self.read_status()?;
            if value == 0 {
                return Ok(());
            }
            spin_loop();
        }
        Err(KernelError::Timeout)
    }

    /// Read the negotiated 64-bit device feature set.
    pub fn read_device_features(&mut self) -> KernelResult<u64> {
        let low = read_feature_word(
            &mut self.common,
            common::DEVICE_FEATURE_SELECT,
            common::DEVICE_FEATURE,
            0,
        )?;
        let high = read_feature_word(
            &mut self.common,
            common::DEVICE_FEATURE_SELECT,
            common::DEVICE_FEATURE,
            1,
        )?;
        let features = u64::from(low) | (u64::from(high) << 32);
        self.device_features = features;
        Ok(features)
    }

    /// Write the 64-bit driver feature set as two selected dwords.
    pub fn set_driver_features(&mut self, features: u64) -> KernelResult<()> {
        self.common
            .write_u32(usize::from(common::DRIVER_FEATURE_SELECT), 0)?;
        self.common
            .write_u32(usize::from(common::DRIVER_FEATURE), features as u32)?;
        self.common
            .write_u32(usize::from(common::DRIVER_FEATURE_SELECT), 1)?;
        self.common
            .write_u32(usize::from(common::DRIVER_FEATURE), (features >> 32) as u32)?;
        self.driver_features = features;
        Ok(())
    }

    /// Intersect `requested` with the device features, publish them and verify
    /// `FEATURES_OK`.
    ///
    /// The caller must already have written `ACKNOWLEDGE | DRIVER`. When
    /// `require_version_1` is set the negotiated set must include
    /// `VIRTIO_F_VERSION_1` or the method fails with `NotSupported`.
    pub fn negotiate_features(
        &mut self,
        requested: u64,
        require_version_1: bool,
    ) -> KernelResult<u64> {
        let handshake = status::ACKNOWLEDGE | status::DRIVER;
        if self.status & handshake != handshake {
            return Err(KernelError::InvalidArgument);
        }
        if self.status & status::FEATURES_OK != 0 {
            return Err(KernelError::AlreadyExists);
        }
        let device = self.read_device_features()?;
        let negotiated = device & requested;
        if require_version_1 && negotiated & crate::virtio::feature::VERSION_1 == 0 {
            return Err(KernelError::NotSupported);
        }
        self.set_driver_features(negotiated)?;
        let value = self.status | status::FEATURES_OK;
        self.common
            .write_u8(usize::from(common::DEVICE_STATUS), value)?;
        let read = self.common.read_u8(usize::from(common::DEVICE_STATUS))?;
        self.status = read;
        if read & status::FEATURES_OK == 0 {
            return Err(KernelError::NotSupported);
        }
        Ok(negotiated)
    }

    /// Number of queues advertised by the device.
    pub fn num_queues(&mut self) -> KernelResult<u16> {
        self.common.read_u16(usize::from(common::NUM_QUEUES))
    }

    /// Select `index` and return the device maximum queue size.
    pub fn queue_max_size(&mut self, index: u16) -> KernelResult<u16> {
        self.select_queue(index)?;
        self.common.read_u16(usize::from(common::QUEUE_SIZE))
    }

    /// Program one validated split queue and return its notify offset.
    ///
    /// Requires `FEATURES_OK` and no `DRIVER_OK` yet. The queue size is the
    /// one in [`VirtioQueue`]; it must not exceed the device maximum.
    pub fn setup_queue(&mut self, queue: &VirtioQueue) -> KernelResult<SplitQueue> {
        if self.status & status::FEATURES_OK == 0 || self.status & status::DRIVER_OK != 0 {
            return Err(KernelError::InvalidArgument);
        }
        self.select_queue(queue.index())?;
        let max = self.common.read_u16(usize::from(common::QUEUE_SIZE))?;
        if max == 0 {
            return Err(KernelError::NotFound);
        }
        if queue.size() > max {
            return Err(KernelError::InvalidArgument);
        }
        self.common
            .write_u16(usize::from(common::QUEUE_SIZE), queue.size())?;
        write_queue_address(
            &mut self.common,
            common::QUEUE_DESC,
            queue.descriptor_table(),
        )?;
        write_queue_address(&mut self.common, common::QUEUE_AVAIL, queue.avail_ring())?;
        write_queue_address(&mut self.common, common::QUEUE_USED, queue.used_ring())?;
        let notify_off = self
            .common
            .read_u16(usize::from(common::QUEUE_NOTIFY_OFF))?;
        let notify_offset = u64::from(notify_off)
            .checked_mul(u64::from(self.notify_off_multiplier))
            .ok_or(KernelError::InvalidArgument)?;
        let end = notify_offset
            .checked_add(2)
            .ok_or(KernelError::InvalidArgument)?;
        if end > self.notify.len() {
            return Err(KernelError::InvalidArgument);
        }
        self.common
            .write_u16(usize::from(common::QUEUE_ENABLE), 1)?;
        Ok(SplitQueue {
            queue: *queue,
            notify_offset,
        })
    }

    /// Notify the device that `queue` has new available buffers.
    pub fn notify(&mut self, queue: &SplitQueue) -> KernelResult<()> {
        let offset =
            usize::try_from(queue.notify_offset()).map_err(|_| KernelError::InvalidArgument)?;
        self.notify.write_u16(offset, queue.index())
    }

    /// Read and acknowledge the ISR byte; returns zero without an ISR cap.
    pub fn read_isr(&mut self) -> KernelResult<u8> {
        match self.isr.as_mut() {
            Some(isr) => isr.read_u8(0),
            None => Ok(0),
        }
    }

    /// Alias for [`ModernVirtioPci::read_isr`] emphasizing the clear-on-read
    /// acknowledge behavior.
    pub fn ack_interrupt(&mut self) -> KernelResult<u8> {
        self.read_isr()
    }

    pub const fn isr_present(&self) -> bool {
        self.isr.is_some()
    }

    /// Length of the device-specific configuration, when present.
    pub fn device_config_len(&self) -> Option<u64> {
        self.device.as_ref().map(MmioAccess::len)
    }

    pub fn read_device_config_u8(&self, offset: usize) -> KernelResult<u8> {
        self.device
            .as_ref()
            .ok_or(KernelError::NotFound)?
            .read_u8(offset)
    }

    pub fn read_device_config_u16(&self, offset: usize) -> KernelResult<u16> {
        self.device
            .as_ref()
            .ok_or(KernelError::NotFound)?
            .read_u16(offset)
    }

    pub fn read_device_config_u32(&self, offset: usize) -> KernelResult<u32> {
        self.device
            .as_ref()
            .ok_or(KernelError::NotFound)?
            .read_u32(offset)
    }

    /// Read a 64-bit device field as two 32-bit accesses.
    pub fn read_device_config_u64(&self, offset: usize) -> KernelResult<u64> {
        let device = self.device.as_ref().ok_or(KernelError::NotFound)?;
        let high_offset = offset.checked_add(4).ok_or(KernelError::InvalidArgument)?;
        let low = device.read_u32(offset)?;
        let high = device.read_u32(high_offset)?;
        Ok(u64::from(low) | (u64::from(high) << 32))
    }

    pub fn read_device_config_slice(&self, offset: usize, out: &mut [u8]) -> KernelResult<()> {
        self.device
            .as_ref()
            .ok_or(KernelError::NotFound)?
            .read_slice(offset, out)
    }

    pub fn write_device_config_u8(&mut self, offset: usize, value: u8) -> KernelResult<()> {
        self.device
            .as_mut()
            .ok_or(KernelError::NotFound)?
            .write_u8(offset, value)
    }

    pub fn write_device_config_u16(&mut self, offset: usize, value: u16) -> KernelResult<()> {
        self.device
            .as_mut()
            .ok_or(KernelError::NotFound)?
            .write_u16(offset, value)
    }

    pub fn write_device_config_u32(&mut self, offset: usize, value: u32) -> KernelResult<()> {
        self.device
            .as_mut()
            .ok_or(KernelError::NotFound)?
            .write_u32(offset, value)
    }

    /// Write a 64-bit device field as two 32-bit accesses.
    pub fn write_device_config_u64(&mut self, offset: usize, value: u64) -> KernelResult<()> {
        let high_offset = offset.checked_add(4).ok_or(KernelError::InvalidArgument)?;
        let device = self.device.as_mut().ok_or(KernelError::NotFound)?;
        device.write_u32(offset, value as u32)?;
        device.write_u32(high_offset, (value >> 32) as u32)
    }

    pub fn write_device_config_slice(&mut self, offset: usize, data: &[u8]) -> KernelResult<()> {
        self.device
            .as_mut()
            .ok_or(KernelError::NotFound)?
            .write_slice(offset, data)
    }

    fn select_queue(&mut self, index: u16) -> KernelResult<()> {
        let count = self.num_queues()?;
        if index >= count {
            return Err(KernelError::NotFound);
        }
        self.common
            .write_u16(usize::from(common::QUEUE_SELECT), index)
    }
}

fn read_feature_word<M: MmioAccess>(
    region: &mut M,
    select: u16,
    data: u16,
    bank: u32,
) -> KernelResult<u32> {
    region.write_u32(usize::from(select), bank)?;
    region.read_u32(usize::from(data))
}

fn write_queue_address<M: MmioAccess>(
    common: &mut M,
    low_offset: u16,
    address: PhysAddr,
) -> KernelResult<()> {
    common.write_u32(usize::from(low_offset), address.get() as u32)?;
    common.write_u32(usize::from(low_offset) + 4, (address.get() >> 32) as u32)
}

fn map_capability<D: MmioMapper>(
    mapper: &mut D,
    bars: &[Bar; 6],
    capability: &VirtioPciCapability,
) -> KernelResult<MmioRegion> {
    let phys = capability.phys_addr(bars)?;
    MmioRegion::map(mapper, phys, u64::from(capability.length()))
}

#[cfg(test)]
#[path = "virtio_pci_modern_tests.rs"]
mod tests;
