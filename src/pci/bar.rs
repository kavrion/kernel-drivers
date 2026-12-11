//! PCI BAR decoding and sizing (F4.1).
//!
//! [`read_bar`] decodes one base address register, including 64-bit memory
//! BARs (type `0x4`) and their upper dword. Sizing follows the standard
//! write-all-ones probe: the original register value is always restored before
//! returning, even when the readback fails.
//!
//! The caller is expected to run this during enumeration with memory/IO decode
//! disabled; this module does not touch the command register.

use kernel_core::mem::PhysAddr;
use kernel_core::{KernelError, KernelResult};

use super::{Bar, PciAddress, PciConfig};

/// Number of 32-bit BAR registers in the standard header.
pub const BAR_COUNT: u8 = 6;
/// Offset of BAR0 in configuration space.
pub const BAR0_OFFSET: u16 = 0x10;
/// I/O-space indicator (bit 0).
pub const BAR_IO_SPACE: u32 = 1 << 0;
/// Memory type field mask (bits 1-2).
pub const BAR_MEMORY_TYPE_MASK: u32 = 0x6;
/// 32-bit memory BAR.
pub const BAR_MEMORY_TYPE_32: u32 = 0x0;
/// 64-bit memory BAR (consumes the next BAR slot as the upper dword).
pub const BAR_MEMORY_TYPE_64: u32 = 0x4;
/// Prefetchable memory BAR.
pub const BAR_PREFETCHABLE: u32 = 1 << 3;
/// Address mask for I/O BARs.
pub const BAR_IO_ADDRESS_MASK: u32 = !0x3;
/// Address mask for memory BARs.
pub const BAR_MEMORY_ADDRESS_MASK: u32 = !0xf;

/// Decode one BAR.
///
/// Returns [`Bar::None`] for an unasigned BAR. A 64-bit BAR consumes the next
/// register; callers that walk all six slots should use [`read_bars`].
pub fn read_bar<C: PciConfig>(config: &mut C, address: PciAddress, index: u8) -> KernelResult<Bar> {
    probe_bar(config, address, index).map(|(bar, _)| bar)
}

/// Decode all six BAR slots.
///
/// The upper dword of a 64-bit BAR is represented by [`Bar::None`] in its slot
/// so callers can index the array by BAR number without aliasing.
pub fn read_bars<C: PciConfig>(
    config: &mut C,
    address: PciAddress,
) -> KernelResult<[Bar; BAR_COUNT as usize]> {
    let mut bars = [Bar::None; BAR_COUNT as usize];
    let mut index = 0u8;
    while index < BAR_COUNT {
        let (bar, consumed) = probe_bar(config, address, index)?;
        bars[index as usize] = bar;
        if consumed == 2 {
            bars[(index + 1) as usize] = Bar::None;
        }
        index += consumed;
    }
    Ok(bars)
}

fn probe_bar<C: PciConfig>(
    config: &mut C,
    address: PciAddress,
    index: u8,
) -> KernelResult<(Bar, u8)> {
    let offset = bar_offset(index)?;
    let low = config.read32(address, offset)?;
    if low == 0 {
        return Ok((Bar::None, 1));
    }

    if low & BAR_IO_SPACE != 0 {
        let size = probe_io_size(config, address, offset, low)?;
        let base = low & BAR_IO_ADDRESS_MASK;
        if base > u16::MAX as u32 {
            return Err(KernelError::Corrupted);
        }
        return Ok((Bar::io(base as u16, size)?, 1));
    }

    match low & BAR_MEMORY_TYPE_MASK {
        BAR_MEMORY_TYPE_32 => {
            let size = probe_memory32_size(config, address, offset, low)?;
            let base = u64::from(low & BAR_MEMORY_ADDRESS_MASK);
            let bar = Bar::memory(
                PhysAddr::new(base),
                u64::from(size),
                low & BAR_PREFETCHABLE != 0,
            )?;
            Ok((bar, 1))
        }
        BAR_MEMORY_TYPE_64 => {
            if index + 1 >= BAR_COUNT {
                return Err(KernelError::Corrupted);
            }
            let high_offset = offset + 4;
            let high = config.read32(address, high_offset)?;
            let size = probe_memory64_size(config, address, offset, low, high)?;
            let base = u64::from(low & BAR_MEMORY_ADDRESS_MASK) | (u64::from(high) << 32);
            let bar = Bar::memory(PhysAddr::new(base), size, low & BAR_PREFETCHABLE != 0)?;
            Ok((bar, 2))
        }
        // Type 0x2 and 0x6 are reserved.
        _ => Err(KernelError::Corrupted),
    }
}

fn bar_offset(index: u8) -> KernelResult<u16> {
    if index >= BAR_COUNT {
        return Err(KernelError::InvalidArgument);
    }
    Ok(BAR0_OFFSET + u16::from(index) * 4)
}

fn probe_io_size<C: PciConfig>(
    config: &mut C,
    address: PciAddress,
    offset: u16,
    original: u32,
) -> KernelResult<u32> {
    config.write32(address, offset, u32::MAX)?;
    let mask = config.read32(address, offset);
    config.write32(address, offset, original)?;
    let mask = mask? & BAR_IO_ADDRESS_MASK;
    let size = (!mask).wrapping_add(1);
    if size < 4 || !size.is_power_of_two() || size > 0x1_0000 {
        return Err(KernelError::Corrupted);
    }
    Ok(size)
}

fn probe_memory32_size<C: PciConfig>(
    config: &mut C,
    address: PciAddress,
    offset: u16,
    original: u32,
) -> KernelResult<u32> {
    config.write32(address, offset, u32::MAX)?;
    let mask = config.read32(address, offset);
    config.write32(address, offset, original)?;
    let mask = mask? & BAR_MEMORY_ADDRESS_MASK;
    let size = (!mask).wrapping_add(1);
    if size < 16 || !size.is_power_of_two() {
        return Err(KernelError::Corrupted);
    }
    Ok(size)
}

fn probe_memory64_size<C: PciConfig>(
    config: &mut C,
    address: PciAddress,
    offset: u16,
    low: u32,
    high: u32,
) -> KernelResult<u64> {
    let high_offset = offset + 4;
    config.write32(address, offset, u32::MAX)?;
    config.write32(address, high_offset, u32::MAX)?;
    let low_mask = config.read32(address, offset);
    let high_mask = config.read32(address, high_offset);
    config.write32(address, offset, low)?;
    config.write32(address, high_offset, high)?;

    let mask = (u64::from(low_mask? & BAR_MEMORY_ADDRESS_MASK)) | (u64::from(high_mask?) << 32);
    let size = (!mask).wrapping_add(1);
    if size < 16 || !size.is_power_of_two() {
        return Err(KernelError::Corrupted);
    }
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pci::test_support::FakePciConfig;

    fn address() -> PciAddress {
        PciAddress::new(0, 2, 0).unwrap()
    }

    #[test]
    fn decodes_a_32_bit_memory_bar() {
        let mut config = FakePciConfig::new();
        config.poke32(BAR0_OFFSET, 0x8000_0008);
        config.set_bar_mask(BAR0_OFFSET, !(0x1000 - 1) & BAR_MEMORY_ADDRESS_MASK);
        let bar = read_bar(&mut config, address(), 0).unwrap();
        assert_eq!(
            bar,
            Bar::memory(PhysAddr::new(0x8000_0000), 0x1000, true).unwrap()
        );
        // The probe restored the original value.
        assert_eq!(config.peek32(BAR0_OFFSET), 0x8000_0008);
    }

    #[test]
    fn decodes_a_64_bit_memory_bar_and_skips_its_high_dword() {
        let mut config = FakePciConfig::new();
        config.poke32(BAR0_OFFSET, 0x0000_0004);
        config.poke32(BAR0_OFFSET + 4, 0x0000_0001);
        config.set_bar_mask(BAR0_OFFSET, !(0x4000 - 1) & BAR_MEMORY_ADDRESS_MASK);
        config.set_bar_mask(BAR0_OFFSET + 4, 0xffff_ffff);

        let bar = read_bar(&mut config, address(), 0).unwrap();
        assert_eq!(
            bar,
            Bar::memory(PhysAddr::new(0x1_0000_0000), 0x4000, false).unwrap()
        );

        let bars = read_bars(&mut config, address()).unwrap();
        assert_eq!(bars[0], bar);
        assert_eq!(bars[1], Bar::None);
        assert_eq!(config.peek32(BAR0_OFFSET), 0x0000_0004);
        assert_eq!(config.peek32(BAR0_OFFSET + 4), 0x0000_0001);
    }

    #[test]
    fn decodes_an_io_bar() {
        let mut config = FakePciConfig::new();
        config.poke32(BAR0_OFFSET, 0xc001);
        config.set_bar_mask(BAR0_OFFSET, !(0x100 - 1) & BAR_IO_ADDRESS_MASK);
        let bar = read_bar(&mut config, address(), 0).unwrap();
        assert_eq!(bar, Bar::io(0xc000, 0x100).unwrap());
        assert_eq!(config.peek32(BAR0_OFFSET), 0xc001);
    }

    #[test]
    fn zero_bar_is_none_and_indices_are_checked() {
        let mut config = FakePciConfig::new();
        assert_eq!(read_bar(&mut config, address(), 0), Ok(Bar::None));
        assert_eq!(
            read_bar(&mut config, address(), BAR_COUNT).err(),
            Some(KernelError::InvalidArgument)
        );
    }

    #[test]
    fn rejects_malformed_sizes_and_addresses() {
        // Reserved memory type (0x2) is not a valid BAR.
        let mut config = FakePciConfig::new();
        config.poke32(BAR0_OFFSET, 0x8000_0002);
        assert_eq!(
            read_bar(&mut config, address(), 0).err(),
            Some(KernelError::Corrupted)
        );

        // A 4 GiB 32-bit mask wraps to zero.
        let mut config = FakePciConfig::new();
        config.poke32(BAR0_OFFSET, 0x8000_0000);
        config.set_bar_mask(BAR0_OFFSET, 0);
        assert_eq!(
            read_bar(&mut config, address(), 0).err(),
            Some(KernelError::Corrupted)
        );

        // I/O base above the 16-bit port space.
        let mut config = FakePciConfig::new();
        config.poke32(BAR0_OFFSET, 0x1_0001);
        config.set_bar_mask(BAR0_OFFSET, !(0x100 - 1) & BAR_IO_ADDRESS_MASK);
        assert_eq!(
            read_bar(&mut config, address(), 0).err(),
            Some(KernelError::Corrupted)
        );

        // 64-bit type in the last BAR slot has no room for its upper dword.
        let mut config = FakePciConfig::new();
        config.poke32(BAR0_OFFSET + 5 * 4, 0x0000_0004);
        assert_eq!(
            read_bar(&mut config, address(), BAR_COUNT - 1).err(),
            Some(KernelError::Corrupted)
        );
    }

    #[test]
    fn read_bars_decodes_all_six_slots() {
        let mut config = FakePciConfig::new();
        config.poke32(BAR0_OFFSET, 0x9000_0000);
        config.set_bar_mask(BAR0_OFFSET, !(0x1000 - 1) & BAR_MEMORY_ADDRESS_MASK);
        config.poke32(BAR0_OFFSET + 4, 0xa000_0000);
        config.set_bar_mask(BAR0_OFFSET + 4, !(0x2000 - 1) & BAR_MEMORY_ADDRESS_MASK);
        config.poke32(BAR0_OFFSET + 8, 0xb001);
        config.set_bar_mask(BAR0_OFFSET + 8, !(0x100 - 1) & BAR_IO_ADDRESS_MASK);

        let bars = read_bars(&mut config, address()).unwrap();
        assert_eq!(
            bars[0],
            Bar::memory(PhysAddr::new(0x9000_0000), 0x1000, false).unwrap()
        );
        assert_eq!(
            bars[1],
            Bar::memory(PhysAddr::new(0xa000_0000), 0x2000, false).unwrap()
        );
        assert_eq!(bars[2], Bar::io(0xb000, 0x100).unwrap());
        assert_eq!(bars[3], Bar::None);
        assert_eq!(bars[4], Bar::None);
        assert_eq!(bars[5], Bar::None);
    }
}
