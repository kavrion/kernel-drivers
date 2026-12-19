//! PCI MSI capability decoding and vector allocation.
//!
//! The legacy MSI capability (ID `0x05`) complements the MSI-X support in
//! [`super::msix`]. [`MsiCapability`] decodes the message control word, the
//! optional 64-bit address, data and mask/pending registers, and programs the
//! capability in configuration space. [`VectorAllocator`] is a small bounded
//! allocator for contiguous interrupt vectors shared by MSI/MSI-X users.
//!
//! Message address/data helpers come from [`super::msix`] (`x86_msi_address`,
//! `x86_msi_data`), so both MSI and MSI-X encode the same x86 APIC format.

use kernel_core::{KernelError, KernelResult};

use super::{
    PciAddress, PciCapability, PciConfig, x86_msi_address, x86_msi_data, x86_msi_data_with,
};

/// MSI capability ID (`0x05`).
pub const CAP_ID_MSI: u8 = 0x05;
/// Message Control relative offset.
pub const MSI_MESSAGE_CONTROL: u16 = 2;
/// Message Address low dword relative offset.
pub const MSI_MESSAGE_ADDRESS: u16 = 4;
/// Message Address high dword relative offset (64-bit capable).
pub const MSI_MESSAGE_ADDRESS_HIGH: u16 = 8;
/// Message Data relative offset without 64-bit address or per-vector mask.
pub const MSI_MESSAGE_DATA: u16 = 8;
/// Mask bits relative offset when per-vector masking is supported.
pub const MSI_MASK: u16 = 12;
/// Pending bits relative offset when per-vector masking is supported.
pub const MSI_PENDING: u16 = 16;
/// Message Control: MSI enable (bit 0).
pub const MSI_CONTROL_ENABLE: u16 = 1 << 0;
/// Message Control: multiple message capable mask (bits 3:1).
pub const MSI_CONTROL_MMC_MASK: u16 = 0x7 << 1;
/// Message Control: multiple message enable mask (bits 6:4).
pub const MSI_CONTROL_MME_MASK: u16 = 0x7 << 4;
/// Message Control: 64-bit capable (bit 7).
pub const MSI_CONTROL_64BIT: u16 = 1 << 7;
/// Message Control: per-vector masking capable (bit 8).
pub const MSI_CONTROL_PER_VECTOR_MASK: u16 = 1 << 8;
/// Maximum number of MSI vectors encoded by the three-bit MMC/MME fields.
pub const MSI_MAX_VECTORS: usize = 32;

/// Decoded MSI capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MsiCapability {
    offset: u16,
    control: u16,
}

impl MsiCapability {
    /// Parse an MSI capability located by the capability walker.
    pub fn parse<C: PciConfig>(
        config: &C,
        address: PciAddress,
        capability: PciCapability,
    ) -> KernelResult<Self> {
        if capability.id() != CAP_ID_MSI {
            return Err(KernelError::InvalidArgument);
        }
        let control = capability.read16(config, address, MSI_MESSAGE_CONTROL)?;
        Ok(Self {
            offset: capability.offset(),
            control,
        })
    }

    /// Capability configuration-space offset.
    pub const fn offset(&self) -> u16 {
        self.offset
    }

    /// Raw Message Control word.
    pub const fn control(&self) -> u16 {
        self.control
    }

    /// Number of vectors the device can request (1..=32).
    pub const fn max_vectors(&self) -> usize {
        1usize << ((self.control & MSI_CONTROL_MMC_MASK) >> 1)
    }

    /// Number of vectors currently enabled (1..=32).
    pub const fn enabled_vectors(&self) -> usize {
        1usize << ((self.control & MSI_CONTROL_MME_MASK) >> 4)
    }

    /// Whether the capability supplies a 64-bit message address.
    pub const fn is_64bit(&self) -> bool {
        self.control & MSI_CONTROL_64BIT != 0
    }

    /// Whether per-vector masking is supported.
    pub const fn has_per_vector_mask(&self) -> bool {
        self.control & MSI_CONTROL_PER_VECTOR_MASK != 0
    }

    /// Whether MSI delivery is enabled.
    pub const fn enabled(&self) -> bool {
        self.control & MSI_CONTROL_ENABLE != 0
    }

    /// Relative offset of the Message Data register.
    pub const fn data_offset(&self) -> u16 {
        if self.is_64bit() {
            MSI_MESSAGE_DATA + 4
        } else {
            MSI_MESSAGE_DATA
        }
    }

    /// Relative offset of the Mask register, when implemented.
    pub const fn mask_offset(&self) -> Option<u16> {
        if !self.has_per_vector_mask() {
            return None;
        }
        Some(if self.is_64bit() {
            MSI_MASK + 4
        } else {
            MSI_MASK
        })
    }

    /// Relative offset of the Pending register, when implemented.
    pub const fn pending_offset(&self) -> Option<u16> {
        match self.mask_offset() {
            Some(offset) => Some(offset + 4),
            None => None,
        }
    }

    /// Read the current message address/data pair.
    pub fn message<C: PciConfig>(
        &self,
        config: &C,
        address: PciAddress,
    ) -> KernelResult<(u64, u16)> {
        let low = config.read32(address, self.offset + MSI_MESSAGE_ADDRESS)?;
        let high = if self.is_64bit() {
            config.read32(address, self.offset + MSI_MESSAGE_ADDRESS_HIGH)?
        } else {
            0
        };
        let data = config.read16(address, self.offset + self.data_offset())?;
        Ok((u64::from(low) | (u64::from(high) << 32), data))
    }

    /// Program the message and enable the capability with `vectors` vectors.
    ///
    /// `vectors` must be a power of two not exceeding [`Self::max_vectors`].
    /// The low 32 bits of `message_address` must target the local APIC window;
    /// callers use [`x86_msi_address`] and [`x86_msi_data`].
    pub fn enable<C: PciConfig>(
        &mut self,
        config: &mut C,
        address: PciAddress,
        message_address: u32,
        message_data: u16,
        vectors: usize,
    ) -> KernelResult<()> {
        if vectors == 0 || !vectors.is_power_of_two() || vectors > self.max_vectors() {
            return Err(KernelError::InvalidArgument);
        }
        let log2 = vectors.trailing_zeros() as u16;
        let mme = (log2 << 4) & MSI_CONTROL_MME_MASK;
        let preserved =
            self.control & (MSI_CONTROL_64BIT | MSI_CONTROL_PER_VECTOR_MASK | MSI_CONTROL_MMC_MASK);
        let control = (preserved & !MSI_CONTROL_ENABLE) | mme | MSI_CONTROL_ENABLE;
        if self.has_per_vector_mask()
            && let Some(mask_offset) = self.mask_offset()
        {
            config.write32(address, self.offset + mask_offset, 0)?;
        }
        config.write32(address, self.offset + MSI_MESSAGE_ADDRESS, message_address)?;
        if self.is_64bit() {
            config.write32(address, self.offset + MSI_MESSAGE_ADDRESS_HIGH, 0)?;
        }
        config.write16(address, self.offset + self.data_offset(), message_data)?;
        config.write16(address, self.offset + MSI_MESSAGE_CONTROL, control)?;
        self.control = control;
        Ok(())
    }

    /// Disable MSI delivery while preserving the capability fields.
    pub fn disable<C: PciConfig>(
        &mut self,
        config: &mut C,
        address: PciAddress,
    ) -> KernelResult<()> {
        let control = self.control & !MSI_CONTROL_ENABLE;
        config.write16(address, self.offset + MSI_MESSAGE_CONTROL, control)?;
        self.control = control;
        Ok(())
    }

    /// Mask or unmask one vector when per-vector masking is supported.
    pub fn set_vector_masked<C: PciConfig>(
        &self,
        config: &mut C,
        address: PciAddress,
        vector: usize,
        masked: bool,
    ) -> KernelResult<()> {
        if vector >= self.enabled_vectors() {
            return Err(KernelError::InvalidArgument);
        }
        let mask_offset = self.mask_offset().ok_or(KernelError::NotSupported)?;
        let mut value = config.read32(address, self.offset + mask_offset)?;
        if masked {
            value |= 1 << vector;
        } else {
            value &= !(1 << vector);
        }
        config.write32(address, self.offset + mask_offset, value)
    }
}

/// Bounded bitmap allocator for interrupt vectors.
///
/// Vectors are numbered `base..base + capacity` and allocated in aligned
/// power-of-two blocks, matching the MSI/MSI-X vector-count requirement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VectorAllocator {
    base: u8,
    capacity: u8,
    used: [u64; 4],
}

impl VectorAllocator {
    /// Create an allocator covering `base..base + capacity` (capacity <= 256).
    pub const fn new(base: u8, capacity: u8) -> KernelResult<Self> {
        if capacity == 0 || capacity as usize + base as usize > 256 {
            return Err(KernelError::InvalidArgument);
        }
        Ok(Self {
            base,
            capacity,
            used: [0; 4],
        })
    }

    /// First vector in the pool.
    pub const fn base(&self) -> u8 {
        self.base
    }

    /// Number of vectors in the pool.
    pub const fn capacity(&self) -> u8 {
        self.capacity
    }

    /// Number of currently allocated vectors.
    pub fn allocated(&self) -> usize {
        self.used
            .iter()
            .map(|word| word.count_ones() as usize)
            .sum()
    }

    fn is_used(&self, index: usize) -> bool {
        self.used[index / 64] & (1u64 << (index % 64)) != 0
    }

    fn set_used(&mut self, index: usize, used: bool) {
        let bit = 1u64 << (index % 64);
        if used {
            self.used[index / 64] |= bit;
        } else {
            self.used[index / 64] &= !bit;
        }
    }

    /// Allocate `count` contiguous vectors aligned to `count`.
    ///
    /// Returns the first vector number, or `None` when no aligned block fits.
    pub fn allocate(&mut self, count: usize) -> Option<u8> {
        if count == 0 || !count.is_power_of_two() || count > usize::from(self.capacity) {
            return None;
        }
        let capacity = usize::from(self.capacity);
        let mut start = 0usize;
        while start + count <= capacity {
            // Power-of-two allocation must be aligned in the vector space so
            // message data encodes a contiguous base vector.
            if !start.is_multiple_of(count) {
                start = (start / count + 1) * count;
                continue;
            }
            if (start + count).is_multiple_of(count)
                && (start..start + count).all(|index| !self.is_used(index))
            {
                for index in start..start + count {
                    self.set_used(index, true);
                }
                return u8::try_from(usize::from(self.base) + start).ok();
            }
            start += count;
        }
        None
    }

    /// Release a block previously returned by [`Self::allocate`].
    pub fn free(&mut self, base: u8, count: usize) -> KernelResult<()> {
        if count == 0 || !count.is_power_of_two() {
            return Err(KernelError::InvalidArgument);
        }
        let start = usize::from(
            base.checked_sub(self.base)
                .ok_or(KernelError::InvalidArgument)?,
        );
        let end = start
            .checked_add(count)
            .ok_or(KernelError::InvalidArgument)?;
        if end > usize::from(self.capacity) || !start.is_multiple_of(count) {
            return Err(KernelError::InvalidArgument);
        }
        if (start..end).any(|index| !self.is_used(index)) {
            return Err(KernelError::InvalidArgument);
        }
        for index in start..end {
            self.set_used(index, false);
        }
        Ok(())
    }

    /// Whether a vector is currently allocated.
    pub fn is_allocated(&self, vector: u8) -> bool {
        let Some(index) = vector.checked_sub(self.base) else {
            return false;
        };
        if usize::from(index) >= usize::from(self.capacity) {
            return false;
        }
        self.is_used(usize::from(index))
    }
}

/// Encode an x86 MSI message for an APIC destination and vector.
pub const fn x86_message(apic_id: u8, vector: u8) -> (u32, u16) {
    (x86_msi_address(apic_id), x86_msi_data(vector) as u16)
}

/// Encode an x86 MSI message with explicit delivery mode, level and trigger.
pub const fn x86_message_with(
    apic_id: u8,
    vector: u8,
    delivery: u8,
    level: bool,
    trigger: bool,
) -> (u32, u16) {
    (
        x86_msi_address(apic_id),
        x86_msi_data_with(vector, delivery, level, trigger) as u16,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pci::test_support::FakePciConfig;
    use crate::pci::{
        CAPABILITY_POINTER, STATUS_CAPABILITY_LIST, STATUS_REGISTER, find_capability,
    };

    const CAP: u16 = 0x50;

    fn fake(control: u16) -> FakePciConfig {
        let mut config = FakePciConfig::new();
        config.poke16(STATUS_REGISTER, STATUS_CAPABILITY_LIST);
        config.poke8(CAPABILITY_POINTER, CAP as u8);
        config.set_capability(CAP, CAP_ID_MSI, 0);
        config.poke16(CAP + MSI_MESSAGE_CONTROL, control);
        config
    }

    fn address() -> PciAddress {
        PciAddress::new(0, 2, 0).unwrap()
    }

    fn parse(config: &FakePciConfig) -> MsiCapability {
        let cap = find_capability(config, address(), CAP_ID_MSI)
            .unwrap()
            .unwrap();
        MsiCapability::parse(config, address(), cap).unwrap()
    }

    #[test]
    fn decodes_fields_and_offsets() {
        let config = fake((2 << 1) | MSI_CONTROL_64BIT | MSI_CONTROL_PER_VECTOR_MASK);
        let cap = parse(&config);
        assert_eq!(cap.max_vectors(), 4);
        assert_eq!(cap.enabled_vectors(), 1);
        assert!(cap.is_64bit());
        assert!(cap.has_per_vector_mask());
        assert!(!cap.enabled());
        assert_eq!(cap.data_offset(), 12);
        assert_eq!(cap.mask_offset(), Some(16));
        assert_eq!(cap.pending_offset(), Some(20));

        let config32 = fake(1 << 1);
        let cap = parse(&config32);
        assert!(!cap.is_64bit());
        assert_eq!(cap.data_offset(), 8);
        assert_eq!(cap.mask_offset(), None);
        assert_eq!(cap.pending_offset(), None);
    }

    #[test]
    fn enables_and_disables_with_64_bit_address() {
        let mut config = fake(2 << 1 | MSI_CONTROL_64BIT | MSI_CONTROL_PER_VECTOR_MASK);
        let mut cap = parse(&config);
        let (addr, data) = x86_message(0x20, 0x51);
        config.poke32(CAP + 16, 0xffff_ffff); // pre-existing mask
        cap.enable(&mut config, address(), addr, data, 4).unwrap();
        assert!(cap.enabled());
        assert_eq!(cap.enabled_vectors(), 4);
        assert_eq!(
            cap.message(&config, address()).unwrap(),
            (u64::from(addr), data)
        );
        assert_eq!(config.read32(address(), CAP + 16).unwrap(), 0);
        assert_eq!(
            config.read16(address(), CAP + MSI_MESSAGE_CONTROL).unwrap() & MSI_CONTROL_ENABLE,
            MSI_CONTROL_ENABLE
        );
        assert_eq!(
            config.read16(address(), CAP + MSI_MESSAGE_CONTROL).unwrap() & MSI_CONTROL_MMC_MASK,
            2 << 1
        );

        cap.set_vector_masked(&mut config, address(), 3, true)
            .unwrap();
        assert_eq!(config.read32(address(), CAP + 16).unwrap(), 1 << 3);
        cap.set_vector_masked(&mut config, address(), 3, false)
            .unwrap();
        assert_eq!(config.read32(address(), CAP + 16).unwrap(), 0);
        assert_eq!(
            cap.set_vector_masked(&mut config, address(), 4, true),
            Err(KernelError::InvalidArgument)
        );

        cap.disable(&mut config, address()).unwrap();
        assert!(!cap.enabled());
        assert_eq!(
            config.read16(address(), CAP + MSI_MESSAGE_CONTROL).unwrap() & MSI_CONTROL_ENABLE,
            0
        );
    }

    #[test]
    fn rejects_bad_vector_counts() {
        let mut config = fake(1 << 1);
        let mut cap = parse(&config);
        let (addr, data) = x86_message(0, 0x40);
        assert_eq!(
            cap.enable(&mut config, address(), addr, data, 0),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            cap.enable(&mut config, address(), addr, data, 3),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            cap.enable(&mut config, address(), addr, data, 8),
            Err(KernelError::InvalidArgument)
        );
        cap.enable(&mut config, address(), addr, data, 2).unwrap();
    }

    #[test]
    fn vector_allocator_handles_alignment_and_free() {
        let mut pool = VectorAllocator::new(0x40, 64).unwrap();
        assert_eq!(pool.allocate(1), Some(0x40));
        assert_eq!(pool.allocate(2), Some(0x42));
        assert_eq!(pool.allocate(4), Some(0x44));
        assert_eq!(pool.allocated(), 7);
        assert!(pool.is_allocated(0x40));
        assert!(!pool.is_allocated(0x41));
        pool.free(0x42, 2).unwrap();
        assert_eq!(pool.allocate(2), Some(0x42));
        assert_eq!(pool.free(0x42, 2), Ok(()));
        assert_eq!(pool.free(0x42, 2), Err(KernelError::InvalidArgument));
        assert_eq!(pool.allocate(128), None);
    }

    #[test]
    fn vector_allocator_rejects_bad_ranges() {
        assert!(VectorAllocator::new(0, 0).is_err());
        assert!(VectorAllocator::new(0xf0, 0x20).is_err());
        let mut pool = VectorAllocator::new(0xf0, 16).unwrap();
        let mut allocated = 0usize;
        while pool.allocate(1).is_some() {
            allocated += 1;
        }
        assert_eq!(allocated, 16);
        assert_eq!(pool.free(0, 1), Err(KernelError::InvalidArgument));
    }

    #[test]
    fn x86_message_helpers() {
        assert_eq!(x86_message(0x10, 0x52), (0xfee1_0000, 0x52));
        let (_, data) = x86_message_with(0, 0x41, 4, true, true);
        assert_eq!(data, 0x41 | (4 << 8) | (1 << 14) | (1 << 15));
    }
}
