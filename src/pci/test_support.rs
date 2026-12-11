//! Host-test configuration-space fake shared by the PCI submodules.
//!
//! The fake stores one 4 KiB configuration space, validates offsets and
//! natural alignment, and can emulate the write-all-ones BAR sizing probe
//! through [`FakePciConfig::set_bar_mask`].

use std::collections::BTreeMap;

use kernel_core::{KernelError, KernelResult};

use super::{CONFIG_SPACE_SIZE, PciAddress, PciConfig};

/// Byte-addressed fake PCI function.
pub(crate) struct FakePciConfig {
    space: [u8; CONFIG_SPACE_SIZE as usize],
    bar_masks: BTreeMap<u16, u32>,
}

impl FakePciConfig {
    pub(crate) fn new() -> Self {
        Self {
            space: [0; CONFIG_SPACE_SIZE as usize],
            bar_masks: BTreeMap::new(),
        }
    }

    /// Store a byte without access validation.
    pub(crate) fn poke8(&mut self, offset: u16, value: u8) {
        self.space[offset as usize] = value;
    }

    /// Store a little-endian word without access validation.
    pub(crate) fn poke16(&mut self, offset: u16, value: u16) {
        for (index, byte) in value.to_le_bytes().iter().enumerate() {
            self.space[offset as usize + index] = *byte;
        }
    }

    /// Store a little-endian dword without access validation.
    pub(crate) fn poke32(&mut self, offset: u16, value: u32) {
        for (index, byte) in value.to_le_bytes().iter().enumerate() {
            self.space[offset as usize + index] = *byte;
        }
    }

    /// Read a dword without access validation.
    pub(crate) fn peek32(&self, offset: u16) -> u32 {
        let base = offset as usize;
        u32::from_le_bytes([
            self.space[base],
            self.space[base + 1],
            self.space[base + 2],
            self.space[base + 3],
        ])
    }

    /// Emulate the value returned when `0xFFFF_FFFF` is written at `offset`.
    pub(crate) fn set_bar_mask(&mut self, offset: u16, mask: u32) {
        self.bar_masks.insert(offset, mask);
    }

    /// Write a capability header (`id` and `next`).
    pub(crate) fn set_capability(&mut self, offset: u16, id: u8, next: u8) {
        self.poke8(offset, id);
        self.poke8(offset + 1, next);
    }
}

fn check(offset: u16, width: u16) -> KernelResult<()> {
    let end = offset
        .checked_add(width)
        .ok_or(KernelError::InvalidArgument)?;
    if end > CONFIG_SPACE_SIZE || !offset.is_multiple_of(width) {
        return Err(KernelError::InvalidArgument);
    }
    Ok(())
}

impl PciConfig for FakePciConfig {
    fn read8(&self, _address: PciAddress, offset: u16) -> KernelResult<u8> {
        check(offset, 1)?;
        Ok(self.space[offset as usize])
    }

    fn read16(&self, _address: PciAddress, offset: u16) -> KernelResult<u16> {
        check(offset, 2)?;
        let base = offset as usize;
        Ok(u16::from_le_bytes([self.space[base], self.space[base + 1]]))
    }

    fn read32(&self, _address: PciAddress, offset: u16) -> KernelResult<u32> {
        check(offset, 4)?;
        Ok(self.peek32(offset))
    }

    fn write8(&mut self, _address: PciAddress, offset: u16, value: u8) -> KernelResult<()> {
        check(offset, 1)?;
        self.space[offset as usize] = value;
        Ok(())
    }

    fn write16(&mut self, _address: PciAddress, offset: u16, value: u16) -> KernelResult<()> {
        check(offset, 2)?;
        for (index, byte) in value.to_le_bytes().iter().enumerate() {
            self.space[offset as usize + index] = *byte;
        }
        Ok(())
    }

    fn write32(&mut self, _address: PciAddress, offset: u16, value: u32) -> KernelResult<()> {
        check(offset, 4)?;
        let value = if value == u32::MAX {
            self.bar_masks.get(&offset).copied().unwrap_or(value)
        } else {
            value
        };
        for (index, byte) in value.to_le_bytes().iter().enumerate() {
            self.space[offset as usize + index] = *byte;
        }
        Ok(())
    }
}
