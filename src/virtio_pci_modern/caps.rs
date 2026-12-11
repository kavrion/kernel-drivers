//! Virtio PCI capability decoding and discovery.
//!
//! The generic capability walker lives in `pci::capability`; this module adds
//! the virtio vendor-specific layout (`cap_len`, `cfg_type`, BAR, offset,
//! length and notify multiplier) and cross-checks every window against the
//! decoded BARs.

use kernel_core::mem::PhysAddr;
use kernel_core::{KernelError, KernelResult};

use crate::pci::capability::{CAP_ID_VENDOR_SPECIFIC, CapabilityWalker, PciCapability};
use crate::pci::{BAR_COUNT, Bar, PciAddress, PciConfig, read_bars};

use super::common;

/// Virtio PCI capability `cfg_type` values.
pub mod cap_type {
    pub const COMMON: u8 = 1;
    pub const NOTIFY: u8 = 2;
    pub const ISR: u8 = 3;
    pub const DEVICE: u8 = 4;
    pub const PCI: u8 = 5;
    pub const SHARED_MEMORY: u8 = 8;
}

/// Offset of `notify_off_multiplier` inside a notify capability.
pub const NOTIFY_MULTIPLIER_OFFSET: u16 = 16;
/// Minimum size of a vendor-specific virtio capability.
pub const VIRTIO_CAP_MIN_LEN: u8 = 16;
/// Minimum size of a notify capability (header plus multiplier).
pub const NOTIFY_CAP_LEN: u8 = 20;

/// Decoded virtio vendor-specific capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VirtioPciCapability {
    offset: u16,
    cap_len: u8,
    cfg_type: u8,
    bar: u8,
    bar_offset: u32,
    length: u32,
    notify_off_multiplier: Option<u32>,
}

impl VirtioPciCapability {
    /// Decode a vendor-specific capability discovered by the PCI walker.
    pub fn parse<C: PciConfig>(
        config: &C,
        address: PciAddress,
        capability: PciCapability,
    ) -> KernelResult<Self> {
        if capability.id() != CAP_ID_VENDOR_SPECIFIC {
            return Err(KernelError::InvalidArgument);
        }
        let cap_len = capability.read8(config, address, 2)?;
        if cap_len < VIRTIO_CAP_MIN_LEN {
            return Err(KernelError::Corrupted);
        }
        if u32::from(capability.offset()) + u32::from(cap_len) > 0x100 {
            return Err(KernelError::Corrupted);
        }
        let cfg_type = capability.read8(config, address, 3)?;
        let bar = capability.read8(config, address, 4)?;
        let bar_offset = capability.read32(config, address, 8)?;
        let length = capability.read32(config, address, 12)?;
        if bar >= BAR_COUNT || length == 0 {
            return Err(KernelError::Corrupted);
        }
        bar_offset
            .checked_add(length)
            .ok_or(KernelError::Corrupted)?;
        let notify_off_multiplier = if cfg_type == cap_type::NOTIFY {
            if cap_len < NOTIFY_CAP_LEN {
                return Err(KernelError::Corrupted);
            }
            Some(capability.read32(config, address, NOTIFY_MULTIPLIER_OFFSET)?)
        } else {
            None
        };
        Ok(Self {
            offset: capability.offset(),
            cap_len,
            cfg_type,
            bar,
            bar_offset,
            length,
            notify_off_multiplier,
        })
    }

    /// Configuration-space offset of the capability header.
    pub const fn capability_offset(self) -> u16 {
        self.offset
    }

    /// Capability length reported by the device.
    pub const fn cap_len(self) -> u8 {
        self.cap_len
    }

    /// Virtio configuration type (`common`, `notify`, `isr`, `device`, ...).
    pub const fn cfg_type(self) -> u8 {
        self.cfg_type
    }

    /// BAR index referenced by the capability.
    pub const fn bar(self) -> u8 {
        self.bar
    }

    /// Byte offset inside the BAR.
    pub const fn offset_in_bar(self) -> u32 {
        self.bar_offset
    }

    /// Window length in bytes.
    pub const fn length(self) -> u32 {
        self.length
    }

    /// Notify multiplier, only present for notify capabilities.
    pub const fn notify_off_multiplier(self) -> Option<u32> {
        self.notify_off_multiplier
    }

    /// Resolve the physical start address against decoded BARs.
    pub fn phys_addr(self, bars: &[Bar; 6]) -> KernelResult<PhysAddr> {
        let bar = bars
            .get(self.bar as usize)
            .copied()
            .ok_or(KernelError::Corrupted)?;
        let Bar::Memory { base, size, .. } = bar else {
            return Err(KernelError::Corrupted);
        };
        let offset = u64::from(self.bar_offset);
        let end = offset
            .checked_add(u64::from(self.length))
            .ok_or(KernelError::Corrupted)?;
        if end > size {
            return Err(KernelError::Corrupted);
        }
        base.get()
            .checked_add(offset)
            .map(PhysAddr::new)
            .ok_or(KernelError::Corrupted)
    }
}

/// Capabilities and BARs discovered for one modern virtio PCI function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VirtioPciCaps {
    common: VirtioPciCapability,
    notify: VirtioPciCapability,
    isr: Option<VirtioPciCapability>,
    device: Option<VirtioPciCapability>,
    bars: [Bar; 6],
}

impl VirtioPciCaps {
    /// Walk the capability list and validate every virtio capability against
    /// the decoded BARs.
    pub fn discover<C: PciConfig>(config: &mut C, address: PciAddress) -> KernelResult<Self> {
        let mut common = None;
        let mut notify = None;
        let mut isr = None;
        let mut device = None;
        for capability in CapabilityWalker::new(config, address)? {
            let capability = capability?;
            if capability.id() != CAP_ID_VENDOR_SPECIFIC {
                continue;
            }
            // Vendor-specific capabilities outside the four transport windows
            // are not needed. This includes the config-access capability
            // (`cfg_type = 5`), whose `length` field is zero by definition and
            // must not make the whole discovery fail.
            let cfg_type = capability.read8(config, address, 3)?;
            if !matches!(
                cfg_type,
                cap_type::COMMON | cap_type::NOTIFY | cap_type::ISR | cap_type::DEVICE
            ) {
                continue;
            }
            let decoded = VirtioPciCapability::parse(config, address, capability)?;
            match decoded.cfg_type() {
                cap_type::COMMON => set_once(&mut common, decoded)?,
                cap_type::NOTIFY => set_once(&mut notify, decoded)?,
                cap_type::ISR => set_once(&mut isr, decoded)?,
                cap_type::DEVICE => set_once(&mut device, decoded)?,
                _ => {}
            }
        }
        let common = common.ok_or(KernelError::NotFound)?;
        let notify = notify.ok_or(KernelError::NotFound)?;
        if u64::from(common.length()) < u64::from(common::SIZE) {
            return Err(KernelError::Corrupted);
        }
        if notify.length() < 2 {
            return Err(KernelError::Corrupted);
        }
        if let Some(isr) = isr
            && isr.length() < 1
        {
            return Err(KernelError::Corrupted);
        }
        let bars = read_bars(config, address)?;
        common.phys_addr(&bars)?;
        notify.phys_addr(&bars)?;
        if let Some(isr) = isr {
            isr.phys_addr(&bars)?;
        }
        if let Some(device) = device {
            device.phys_addr(&bars)?;
        }
        Ok(Self {
            common,
            notify,
            isr,
            device,
            bars,
        })
    }

    pub const fn common(self) -> VirtioPciCapability {
        self.common
    }

    pub const fn notify(self) -> VirtioPciCapability {
        self.notify
    }

    pub const fn isr(self) -> Option<VirtioPciCapability> {
        self.isr
    }

    pub const fn device(self) -> Option<VirtioPciCapability> {
        self.device
    }

    pub const fn bars(self) -> [Bar; 6] {
        self.bars
    }
}

fn set_once(
    slot: &mut Option<VirtioPciCapability>,
    capability: VirtioPciCapability,
) -> KernelResult<()> {
    if slot.is_some() {
        return Err(KernelError::Corrupted);
    }
    *slot = Some(capability);
    Ok(())
}

#[cfg(test)]
#[path = "caps_tests.rs"]
mod tests;
