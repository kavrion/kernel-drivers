//! Host tests for the virtio PCI capability decoder.

use kernel_core::KernelError;
use kernel_core::mem::PhysAddr;

use super::*;
use crate::pci::capability::{CAPABILITY_POINTER, STATUS_CAPABILITY_LIST, STATUS_REGISTER};
use crate::pci::test_support::FakePciConfig;
use crate::pci::{Bar, CAP_ID_VENDOR_SPECIFIC};

fn address() -> PciAddress {
    PciAddress::new(0, 3, 0).unwrap()
}

struct VendorCap {
    cfg_type: u8,
    bar: u8,
    bar_offset: u32,
    length: u32,
    multiplier: Option<u32>,
}

fn set_vendor_cap(config: &mut FakePciConfig, offset: u16, capability: VendorCap, next: u8) {
    config.set_capability(offset, CAP_ID_VENDOR_SPECIFIC, next);
    config.poke8(
        offset + 2,
        if capability.multiplier.is_some() {
            20
        } else {
            16
        },
    );
    config.poke8(offset + 3, capability.cfg_type);
    config.poke8(offset + 4, capability.bar);
    config.poke32(offset + 8, capability.bar_offset);
    config.poke32(offset + 12, capability.length);
    if let Some(value) = capability.multiplier {
        config.poke32(offset + 16, value);
    }
}

fn modern_config() -> FakePciConfig {
    let mut config = FakePciConfig::new();
    config.poke16(STATUS_REGISTER, STATUS_CAPABILITY_LIST);
    config.poke8(CAPABILITY_POINTER, 0x40);

    // BAR1: 64-bit memory window at 0x8000_0000, 4 KiB.
    config.poke32(0x14, 0x8000_0004);
    config.poke32(0x18, 0);
    config.set_bar_mask(
        0x14,
        !(0x1000 - 1) & crate::pci::bar::BAR_MEMORY_ADDRESS_MASK,
    );
    config.set_bar_mask(0x18, 0xffff_ffff);
    // BAR3: 32-bit memory window at 0x9000_0000, 8 KiB.
    config.poke32(0x1c, 0x9000_0000);
    config.set_bar_mask(
        0x1c,
        !(0x2000 - 1) & crate::pci::bar::BAR_MEMORY_ADDRESS_MASK,
    );
    // BAR4: 32-bit memory window at 0xa000_0000, 4 KiB.
    config.poke32(0x20, 0xa000_0000);
    config.set_bar_mask(
        0x20,
        !(0x1000 - 1) & crate::pci::bar::BAR_MEMORY_ADDRESS_MASK,
    );

    set_vendor_cap(
        &mut config,
        0x40,
        VendorCap {
            cfg_type: cap_type::COMMON,
            bar: 1,
            bar_offset: 0,
            length: 0x38,
            multiplier: None,
        },
        0x58,
    );
    set_vendor_cap(
        &mut config,
        0x58,
        VendorCap {
            cfg_type: cap_type::NOTIFY,
            bar: 3,
            bar_offset: 0x1000,
            length: 0x400,
            multiplier: Some(4),
        },
        0x70,
    );
    set_vendor_cap(
        &mut config,
        0x70,
        VendorCap {
            cfg_type: cap_type::ISR,
            bar: 4,
            bar_offset: 0,
            length: 1,
            multiplier: None,
        },
        0x80,
    );
    set_vendor_cap(
        &mut config,
        0x80,
        VendorCap {
            cfg_type: cap_type::DEVICE,
            bar: 1,
            bar_offset: 0x100,
            length: 0x20,
            multiplier: None,
        },
        0,
    );
    config
}

#[test]
fn discovers_and_validates_modern_capabilities() {
    let mut config = modern_config();
    let caps = VirtioPciCaps::discover(&mut config, address()).unwrap();

    assert_eq!(caps.common().cfg_type(), cap_type::COMMON);
    assert_eq!(caps.common().capability_offset(), 0x40);
    assert_eq!(caps.common().bar(), 1);
    assert_eq!(caps.common().offset_in_bar(), 0);
    assert_eq!(caps.common().length(), 0x38);
    assert_eq!(caps.notify().notify_off_multiplier(), Some(4));
    assert_eq!(caps.notify().offset_in_bar(), 0x1000);
    assert_eq!(caps.isr().map(VirtioPciCapability::length), Some(1));
    assert_eq!(caps.device().map(VirtioPciCapability::length), Some(0x20));

    let bars = caps.bars();
    assert_eq!(
        bars[1],
        Bar::memory(PhysAddr::new(0x8000_0000), 0x1000, false).unwrap()
    );
    assert_eq!(bars[2], Bar::None);
    assert_eq!(
        bars[3],
        Bar::memory(PhysAddr::new(0x9000_0000), 0x2000, false).unwrap()
    );
    assert_eq!(
        caps.common().phys_addr(&bars).unwrap(),
        PhysAddr::new(0x8000_0000)
    );
    assert_eq!(
        caps.device().unwrap().phys_addr(&bars).unwrap(),
        PhysAddr::new(0x8000_0100)
    );
}

#[test]
fn rejects_invalid_capability_layouts() {
    // Common capability too short for virtio_pci_common_cfg.
    let mut config = modern_config();
    config.poke32(0x40 + 12, 0x20);
    assert_eq!(
        VirtioPciCaps::discover(&mut config, address()).err(),
        Some(KernelError::Corrupted)
    );

    // Notify capability without the multiplier field.
    let mut config = modern_config();
    config.poke8(0x58 + 2, 16);
    assert_eq!(
        VirtioPciCaps::discover(&mut config, address()).err(),
        Some(KernelError::Corrupted)
    );

    // Capability outside the referenced BAR.
    let mut config = modern_config();
    config.poke32(0x40 + 12, 0x2000);
    assert_eq!(
        VirtioPciCaps::discover(&mut config, address()).err(),
        Some(KernelError::Corrupted)
    );

    // BAR index out of range.
    let mut config = modern_config();
    config.poke8(0x40 + 4, 6);
    assert_eq!(
        VirtioPciCaps::discover(&mut config, address()).err(),
        Some(KernelError::Corrupted)
    );

    // Duplicate common capability.
    let mut config = modern_config();
    set_vendor_cap(
        &mut config,
        0x90,
        VendorCap {
            cfg_type: cap_type::COMMON,
            bar: 1,
            bar_offset: 0,
            length: 0x38,
            multiplier: None,
        },
        0,
    );
    config.poke8(0x80 + 1, 0x90);
    assert_eq!(
        VirtioPciCaps::discover(&mut config, address()).err(),
        Some(KernelError::Corrupted)
    );

    // No common capability at all; ignore the other vendor entries.
    let mut config = modern_config();
    config.poke8(0x40 + 3, cap_type::PCI);
    config.poke8(0x80 + 3, cap_type::PCI);
    assert_eq!(
        VirtioPciCaps::discover(&mut config, address()).err(),
        Some(KernelError::NotFound)
    );
}

#[test]
fn ignores_the_zero_length_config_access_capability() {
    let mut config = modern_config();
    // QEMU emits VIRTIO_PCI_CAP_PCI_CFG with bar/offset/length all zero.
    set_vendor_cap(
        &mut config,
        0x9c,
        VendorCap {
            cfg_type: cap_type::PCI,
            bar: 0,
            bar_offset: 0,
            length: 0,
            multiplier: None,
        },
        0,
    );
    config.poke8(0x80 + 1, 0x9c);
    let caps = VirtioPciCaps::discover(&mut config, address()).unwrap();
    assert_eq!(caps.common().cfg_type(), cap_type::COMMON);
    assert_eq!(caps.notify().cfg_type(), cap_type::NOTIFY);
}

#[test]
fn parses_capability_fields_directly() {
    let mut config = modern_config();
    let capability = PciCapability::new(CAP_ID_VENDOR_SPECIFIC, 0x58, None);
    let decoded = VirtioPciCapability::parse(&config, address(), capability).unwrap();
    assert_eq!(decoded.capability_offset(), 0x58);
    assert_eq!(decoded.cap_len(), 20);
    assert_eq!(decoded.cfg_type(), cap_type::NOTIFY);
    assert_eq!(decoded.bar(), 3);
    assert_eq!(decoded.offset_in_bar(), 0x1000);
    assert_eq!(decoded.length(), 0x400);
    assert_eq!(decoded.notify_off_multiplier(), Some(4));

    let wrong = PciCapability::new(0x10, 0x58, None);
    assert_eq!(
        VirtioPciCapability::parse(&config, address(), wrong).err(),
        Some(KernelError::InvalidArgument)
    );
    config.poke32(0x58 + 12, u32::MAX);
    assert_eq!(
        VirtioPciCapability::parse(&config, address(), capability).err(),
        Some(KernelError::Corrupted)
    );
}
