//! MSI-X capability, table and PBA programming.
//!
//! The capability is located by the generic [`CapabilityWalker`]; this module
//! decodes the MSI-X Message Control, Table Offset/BIR and PBA Offset/BIR
//! registers, validates the table/PBA layout against the device BARs, and
//! programs the vector table through an already mapped [`MmioAccess`] window.
//! Message address/data helpers encode the x86 fixed-delivery format used by
//! the local APIC.

use kernel_core::mmio::MmioAccess;
use kernel_core::{KernelError, KernelResult};

use super::{Bar, PciAddress, PciCapability, PciConfig};

/// MSI capability ID.
pub const CAP_ID_MSI: u8 = 0x05;
/// MSI-X capability ID.
pub const CAP_ID_MSIX: u8 = 0x11;
/// Size of one MSI-X table entry.
pub const MSIX_ENTRY_SIZE: u64 = 16;
/// Maximum number of MSI-X vectors (11-bit Table Size plus one).
pub const MSIX_MAX_VECTORS: usize = 2048;
/// Message Control register offset inside the capability.
pub const MSIX_MESSAGE_CONTROL: u16 = 2;
/// Table Offset/BIR register offset inside the capability.
pub const MSIX_TABLE: u16 = 4;
/// PBA Offset/BIR register offset inside the capability.
pub const MSIX_PBA: u16 = 8;
/// Message Control bit 14: function mask.
pub const MSIX_CONTROL_FUNCTION_MASK: u16 = 1 << 14;
/// Message Control bit 15: MSI-X enable.
pub const MSIX_CONTROL_ENABLE: u16 = 1 << 15;
/// Table/PBA offset fields keep the low three bits for the BAR index.
pub const MSIX_BIR_MASK: u32 = 0x7;
/// Table/PBA offsets are eight-byte aligned.
pub const MSIX_OFFSET_ALIGNMENT: u32 = 8;
/// Highest BAR index addressable by the BIR field.
pub const MSIX_MAX_BIR: u8 = 5;
/// Vector Control bit 0: mask.
pub const MSIX_VECTOR_MASK: u32 = 1 << 0;
/// x86 local APIC MSI address base.
pub const X86_MSI_ADDRESS_BASE: u32 = 0xfee0_0000;
/// x86 fixed delivery mode.
pub const X86_MSI_DELIVERY_FIXED: u8 = 0;
/// x86 lowest-priority delivery mode.
pub const X86_MSI_DELIVERY_LOWEST: u8 = 1;
/// x86 SMI delivery mode.
pub const X86_MSI_DELIVERY_SMI: u8 = 2;
/// x86 NMI delivery mode.
pub const X86_MSI_DELIVERY_NMI: u8 = 4;
/// x86 INIT delivery mode.
pub const X86_MSI_DELIVERY_INIT: u8 = 5;

/// Decoded MSI-X capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MsixCapability {
    offset: u16,
    control: u16,
    table: u32,
    pba: u32,
}

impl MsixCapability {
    /// Decode an MSI-X capability found by the capability walker.
    pub fn parse<C: PciConfig>(
        config: &C,
        address: PciAddress,
        capability: PciCapability,
    ) -> KernelResult<Self> {
        if capability.id() != CAP_ID_MSIX {
            return Err(KernelError::InvalidArgument);
        }
        let control = capability.read16(config, address, MSIX_MESSAGE_CONTROL)?;
        let table = capability.read32(config, address, MSIX_TABLE)?;
        let pba = capability.read32(config, address, MSIX_PBA)?;
        let this = Self {
            offset: capability.offset(),
            control,
            table,
            pba,
        };
        this.validate_fields()?;
        Ok(this)
    }

    fn validate_fields(&self) -> KernelResult<()> {
        let table_offset = self.table & !MSIX_BIR_MASK;
        let pba_offset = self.pba & !MSIX_BIR_MASK;
        if !table_offset.is_multiple_of(MSIX_OFFSET_ALIGNMENT)
            || !pba_offset.is_multiple_of(MSIX_OFFSET_ALIGNMENT)
        {
            return Err(KernelError::Corrupted);
        }
        let table_bar = self.table_bar();
        let pba_bar = self.pba_bar();
        if table_bar > MSIX_MAX_BIR || pba_bar > MSIX_MAX_BIR {
            return Err(KernelError::Corrupted);
        }
        Ok(())
    }

    /// Configuration-space offset of the capability header.
    pub const fn offset(&self) -> u16 {
        self.offset
    }

    /// Raw Message Control value.
    pub const fn control(&self) -> u16 {
        self.control
    }

    /// Number of vectors declared by the device (1..=2048).
    pub const fn vector_count(&self) -> usize {
        ((self.control & 0x07ff) as usize) + 1
    }

    /// Whether the function mask is asserted.
    pub const fn function_masked(&self) -> bool {
        self.control & MSIX_CONTROL_FUNCTION_MASK != 0
    }

    /// Whether MSI-X is enabled.
    pub const fn enabled(&self) -> bool {
        self.control & MSIX_CONTROL_ENABLE != 0
    }

    /// BAR index holding the vector table.
    pub const fn table_bar(&self) -> u8 {
        (self.table & MSIX_BIR_MASK) as u8
    }

    /// Byte offset of the vector table inside the table BAR.
    pub const fn table_offset(&self) -> u32 {
        self.table & !MSIX_BIR_MASK
    }

    /// BAR index holding the pending-bit array.
    pub const fn pba_bar(&self) -> u8 {
        (self.pba & MSIX_BIR_MASK) as u8
    }

    /// Byte offset of the pending-bit array inside the PBA BAR.
    pub const fn pba_offset(&self) -> u32 {
        self.pba & !MSIX_BIR_MASK
    }

    /// Total table bytes.
    pub const fn table_bytes(&self) -> u64 {
        self.vector_count() as u64 * MSIX_ENTRY_SIZE
    }

    /// Total PBA bytes (one bit per vector, rounded up to 8 bytes).
    pub fn pba_bytes(&self) -> u64 {
        ((self.vector_count() as u64).div_ceil(64)) * 8
    }

    /// Validate the table and PBA against the device BARs.
    pub fn validate_bars(&self, bars: &[Bar; super::BAR_COUNT as usize]) -> KernelResult<()> {
        let table_bar = bars
            .get(self.table_bar() as usize)
            .ok_or(KernelError::Corrupted)?;
        let pba_bar = bars
            .get(self.pba_bar() as usize)
            .ok_or(KernelError::Corrupted)?;
        let table_size = match *table_bar {
            Bar::Memory { size, .. } => size,
            _ => return Err(KernelError::NotSupported),
        };
        let pba_size = match *pba_bar {
            Bar::Memory { size, .. } => size,
            _ => return Err(KernelError::NotSupported),
        };
        let table_end = (self.table_offset() as u64)
            .checked_add(self.table_bytes())
            .ok_or(KernelError::Corrupted)?;
        let pba_end = (self.pba_offset() as u64)
            .checked_add(self.pba_bytes())
            .ok_or(KernelError::Corrupted)?;
        if table_end > table_size || pba_end > pba_size {
            return Err(KernelError::Corrupted);
        }
        Ok(())
    }

    /// Enable or disable MSI-X, preserving the table size and function mask.
    pub fn set_enabled<C: PciConfig>(
        &mut self,
        config: &mut C,
        address: PciAddress,
        enable: bool,
    ) -> KernelResult<()> {
        let control = if enable {
            self.control | MSIX_CONTROL_ENABLE
        } else {
            self.control & !MSIX_CONTROL_ENABLE
        };
        config.write16(address, self.offset + MSIX_MESSAGE_CONTROL, control)?;
        self.control = control;
        Ok(())
    }

    /// Assert or clear the function mask, preserving enable and table size.
    pub fn set_function_mask<C: PciConfig>(
        &mut self,
        config: &mut C,
        address: PciAddress,
        masked: bool,
    ) -> KernelResult<()> {
        let control = if masked {
            self.control | MSIX_CONTROL_FUNCTION_MASK
        } else {
            self.control & !MSIX_CONTROL_FUNCTION_MASK
        };
        config.write16(address, self.offset + MSIX_MESSAGE_CONTROL, control)?;
        self.control = control;
        Ok(())
    }
}

/// One 16-byte MSI-X table entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MsixEntry {
    address_low: u32,
    address_high: u32,
    data: u32,
    control: u32,
}

impl MsixEntry {
    /// Build an entry for a message address/data pair.
    pub const fn new(message_address: u64, message_data: u32) -> Self {
        Self {
            address_low: message_address as u32,
            address_high: (message_address >> 32) as u32,
            data: message_data,
            control: MSIX_VECTOR_MASK,
        }
    }

    /// Decode one entry from sixteen little-endian bytes.
    pub fn from_bytes(bytes: &[u8; MSIX_ENTRY_SIZE as usize]) -> Self {
        Self {
            address_low: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            address_high: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            data: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            control: u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
        }
    }

    /// Encode the entry as sixteen little-endian bytes.
    pub fn to_bytes(self) -> [u8; MSIX_ENTRY_SIZE as usize] {
        let mut out = [0u8; MSIX_ENTRY_SIZE as usize];
        out[0..4].copy_from_slice(&self.address_low.to_le_bytes());
        out[4..8].copy_from_slice(&self.address_high.to_le_bytes());
        out[8..12].copy_from_slice(&self.data.to_le_bytes());
        out[12..16].copy_from_slice(&self.control.to_le_bytes());
        out
    }

    /// Decode one entry from four little-endian dwords.
    pub const fn from_words(words: [u32; 4]) -> Self {
        Self {
            address_low: words[0],
            address_high: words[1],
            data: words[2],
            control: words[3],
        }
    }

    /// Encode the entry as four little-endian dwords.
    pub const fn to_words(self) -> [u32; 4] {
        [self.address_low, self.address_high, self.data, self.control]
    }

    /// 64-bit message address.
    pub const fn message_address(&self) -> u64 {
        ((self.address_high as u64) << 32) | self.address_low as u64
    }

    /// Message data word.
    pub const fn message_data(&self) -> u32 {
        self.data
    }

    /// Raw vector control word.
    pub const fn control(&self) -> u32 {
        self.control
    }

    /// Whether the vector is masked.
    pub const fn masked(&self) -> bool {
        self.control & MSIX_VECTOR_MASK != 0
    }

    /// Replace the message address/data and clear the mask bit.
    pub fn program(&mut self, message_address: u64, message_data: u32) {
        self.address_low = message_address as u32;
        self.address_high = (message_address >> 32) as u32;
        self.data = message_data;
        self.control &= !MSIX_VECTOR_MASK;
    }

    /// Set or clear the vector mask bit.
    pub fn set_masked(&mut self, masked: bool) {
        if masked {
            self.control |= MSIX_VECTOR_MASK;
        } else {
            self.control &= !MSIX_VECTOR_MASK;
        }
    }
}

/// Vector table backed by a mapped BAR window.
#[derive(Debug)]
pub struct MsixTable<'a, M: MmioAccess> {
    window: &'a mut M,
    offset: u64,
    entries: usize,
}

impl<'a, M: MmioAccess> MsixTable<'a, M> {
    /// Bind a table window, validating that the declared entries fit.
    pub fn new(window: &'a mut M, capability: &MsixCapability) -> KernelResult<Self> {
        let offset = u64::from(capability.table_offset());
        let entries = capability.vector_count();
        let bytes = capability.table_bytes();
        let end = offset.checked_add(bytes).ok_or(KernelError::Corrupted)?;
        if end > window.len() {
            return Err(KernelError::InvalidArgument);
        }
        Ok(Self {
            window,
            offset,
            entries,
        })
    }

    /// Number of vectors.
    pub const fn len(&self) -> usize {
        self.entries
    }

    /// Whether the table has no vectors.
    pub const fn is_empty(&self) -> bool {
        self.entries == 0
    }

    fn entry_offset(&self, index: usize) -> KernelResult<u64> {
        if index >= self.entries {
            return Err(KernelError::InvalidArgument);
        }
        self.offset
            .checked_add(index as u64 * MSIX_ENTRY_SIZE)
            .ok_or(KernelError::InvalidArgument)
    }

    /// Read one vector entry.
    ///
    /// The MSI-X table requires 32-bit accesses; byte accesses are ignored by
    /// the device.
    pub fn read(&self, index: usize) -> KernelResult<MsixEntry> {
        let offset = self.entry_offset(index)? as usize;
        let words = [
            self.window.read_u32(offset)?,
            self.window.read_u32(offset + 4)?,
            self.window.read_u32(offset + 8)?,
            self.window.read_u32(offset + 12)?,
        ];
        Ok(MsixEntry::from_words(words))
    }

    /// Write one vector entry with four 32-bit accesses.
    pub fn write(&mut self, index: usize, entry: MsixEntry) -> KernelResult<()> {
        let offset = self.entry_offset(index)? as usize;
        let words = entry.to_words();
        self.window.write_u32(offset, words[0])?;
        self.window.write_u32(offset + 4, words[1])?;
        self.window.write_u32(offset + 8, words[2])?;
        self.window.write_u32(offset + 12, words[3])
    }

    /// Program a vector and unmask it.
    pub fn program(
        &mut self,
        index: usize,
        message_address: u64,
        message_data: u32,
    ) -> KernelResult<()> {
        let mut entry = self.read(index)?;
        entry.program(message_address, message_data);
        self.write(index, entry)
    }

    /// Mask or unmask one vector.
    pub fn set_masked(&mut self, index: usize, masked: bool) -> KernelResult<()> {
        let mut entry = self.read(index)?;
        entry.set_masked(masked);
        self.write(index, entry)
    }

    /// Mask every vector.
    pub fn mask_all(&mut self) -> KernelResult<()> {
        for index in 0..self.entries {
            self.set_masked(index, true)?;
        }
        Ok(())
    }
}

/// Pending-bit array backed by a mapped BAR window.
#[derive(Clone, Copy, Debug)]
pub struct MsixPba<'a, M: MmioAccess> {
    window: &'a M,
    offset: u64,
    vectors: usize,
}

impl<'a, M: MmioAccess> MsixPba<'a, M> {
    /// Bind a PBA window, validating that the declared bits fit.
    pub fn new(window: &'a M, capability: &MsixCapability) -> KernelResult<Self> {
        let offset = u64::from(capability.pba_offset());
        let vectors = capability.vector_count();
        let bytes = capability.pba_bytes();
        let end = offset.checked_add(bytes).ok_or(KernelError::Corrupted)?;
        if end > window.len() {
            return Err(KernelError::InvalidArgument);
        }
        Ok(Self {
            window,
            offset,
            vectors,
        })
    }

    /// Number of vectors covered by the array.
    pub const fn len(&self) -> usize {
        self.vectors
    }

    /// Whether the array covers no vectors.
    pub const fn is_empty(&self) -> bool {
        self.vectors == 0
    }

    /// Read the pending bit of one vector.
    pub fn pending(&self, index: usize) -> KernelResult<bool> {
        if index >= self.vectors {
            return Err(KernelError::InvalidArgument);
        }
        let word_offset = self.offset + ((index / 32) * 4) as u64;
        let word = self.window.read_u32(word_offset as usize)?;
        Ok(word & (1 << (index % 32)) != 0)
    }
}

/// x86 MSI message address for a destination local APIC.
pub const fn x86_msi_address(apic_id: u8) -> u32 {
    X86_MSI_ADDRESS_BASE | ((apic_id as u32) << 12)
}

/// x86 MSI message data for fixed delivery, physical destination, edge,
/// assert and a vector number.
pub const fn x86_msi_data(vector: u8) -> u32 {
    x86_msi_data_with(vector, X86_MSI_DELIVERY_FIXED, false, false)
}

/// x86 MSI message data with explicit delivery mode, level and trigger.
pub const fn x86_msi_data_with(vector: u8, delivery: u8, level: bool, trigger: bool) -> u32 {
    (vector as u32)
        | ((delivery as u32 & 0x7) << 8)
        | ((level as u32) << 14)
        | ((trigger as u32) << 15)
}

/// Table entry index whose message targets `vector`, if any.
pub fn find_vector(
    table: &MsixTable<'_, impl MmioAccess>,
    vector: u8,
) -> KernelResult<Option<usize>> {
    for index in 0..table.len() {
        if table.read(index)?.message_data() & 0xff == u32::from(vector) {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pci::test_support::FakePciConfig;
    use crate::pci::{CAP_ID_MSIX, STATUS_CAPABILITY_LIST, STATUS_REGISTER, find_capability};
    use core::sync::atomic::{AtomicU64, Ordering};
    use kernel_core::mem::PhysAddr;

    const CAP_OFFSET: u16 = 0x60;
    const TABLE_BAR: u8 = 3;
    const TABLE_BASE: u64 = 0x1000_0000;
    const TABLE_OFFSET: u32 = 0x2000;
    const PBA_OFFSET: u32 = 0x3000;

    static NEXT_BASE: AtomicU64 = AtomicU64::new(0x2000_0000);

    fn unique_base(len: u64) -> PhysAddr {
        PhysAddr::new(NEXT_BASE.fetch_add(len, Ordering::Relaxed))
    }

    fn fake_config(vectors: u16, enabled: bool, masked: bool) -> FakePciConfig {
        let mut config = FakePciConfig::new();
        config.poke16(STATUS_REGISTER, STATUS_CAPABILITY_LIST);
        config.poke8(super::super::CAPABILITY_POINTER, CAP_OFFSET as u8);
        config.set_capability(CAP_OFFSET, CAP_ID_MSIX, 0);
        let mut control = vectors - 1;
        if enabled {
            control |= MSIX_CONTROL_ENABLE;
        }
        if masked {
            control |= MSIX_CONTROL_FUNCTION_MASK;
        }
        config.poke16(CAP_OFFSET + MSIX_MESSAGE_CONTROL, control);
        config.poke32(CAP_OFFSET + MSIX_TABLE, TABLE_OFFSET | u32::from(TABLE_BAR));
        config.poke32(CAP_OFFSET + MSIX_PBA, PBA_OFFSET | u32::from(TABLE_BAR));
        config
    }

    fn bars() -> [Bar; 6] {
        let mut bars = [Bar::None; 6];
        bars[TABLE_BAR as usize] = Bar::memory(PhysAddr::new(TABLE_BASE), 0x4000, false).unwrap();
        bars
    }

    fn address() -> PciAddress {
        PciAddress::new(0, 4, 0).unwrap()
    }

    fn capability(config: &FakePciConfig) -> MsixCapability {
        let cap = find_capability(config, address(), CAP_ID_MSIX)
            .unwrap()
            .unwrap();
        MsixCapability::parse(config, address(), cap).unwrap()
    }

    #[test]
    fn parses_capability_fields() {
        let config = fake_config(4, true, false);
        let cap = capability(&config);
        assert_eq!(cap.vector_count(), 4);
        assert!(cap.enabled());
        assert!(!cap.function_masked());
        assert_eq!(cap.table_bar(), TABLE_BAR);
        assert_eq!(cap.table_offset(), TABLE_OFFSET);
        assert_eq!(cap.pba_bar(), TABLE_BAR);
        assert_eq!(cap.pba_offset(), PBA_OFFSET);
        assert_eq!(cap.table_bytes(), 64);
        assert_eq!(cap.pba_bytes(), 8);
        cap.validate_bars(&bars()).unwrap();
    }

    #[test]
    fn rejects_bad_capability_id() {
        let config = fake_config(4, true, false);
        let cap = PciCapability::new(CAP_ID_MSI, CAP_OFFSET, None);
        assert_eq!(
            MsixCapability::parse(&config, address(), cap),
            Err(KernelError::InvalidArgument)
        );
    }

    #[test]
    fn rejects_misaligned_offsets() {
        let mut config = fake_config(4, true, false);
        config.poke32(CAP_OFFSET + MSIX_TABLE, 0x2004 | u32::from(TABLE_BAR));
        let cap = PciCapability::new(CAP_ID_MSIX, CAP_OFFSET, None);
        assert_eq!(
            MsixCapability::parse(&config, address(), cap),
            Err(KernelError::Corrupted)
        );
    }

    #[test]
    fn rejects_table_outside_bar() {
        let config = fake_config(4, true, false);
        let cap = capability(&config);
        let mut bars = bars();
        bars[TABLE_BAR as usize] = Bar::memory(PhysAddr::new(TABLE_BASE), 0x2000, false).unwrap();
        assert_eq!(cap.validate_bars(&bars), Err(KernelError::Corrupted));
    }

    #[test]
    fn rejects_io_table_bar() {
        let config = fake_config(4, true, false);
        let cap = capability(&config);
        let mut bars = bars();
        bars[TABLE_BAR as usize] = Bar::io(0x2000, 0x10).unwrap();
        assert_eq!(cap.validate_bars(&bars), Err(KernelError::NotSupported));
    }

    #[test]
    fn sets_enable_and_function_mask() {
        let mut config = fake_config(4, false, false);
        let mut cap = capability(&config);
        cap.set_enabled(&mut config, address(), true).unwrap();
        assert!(cap.enabled());
        cap.set_function_mask(&mut config, address(), true).unwrap();
        assert!(cap.function_masked());
        assert!(cap.enabled());
        let control = config
            .read16(address(), CAP_OFFSET + MSIX_MESSAGE_CONTROL)
            .unwrap();
        assert_eq!(control & 0x07ff, 3);
        cap.set_enabled(&mut config, address(), false).unwrap();
        assert!(!cap.enabled());
    }

    #[test]
    fn entry_roundtrip() {
        let entry = MsixEntry::new(0xfee0_3000, 0x41);
        let bytes = entry.to_bytes();
        assert_eq!(MsixEntry::from_bytes(&bytes), entry);
        assert_eq!(MsixEntry::from_words(entry.to_words()), entry);
        assert_eq!(entry.message_address(), 0xfee0_3000);
        assert_eq!(entry.message_data(), 0x41);
        assert!(entry.masked());
    }

    #[test]
    fn entry_program_clears_mask() {
        let mut entry = MsixEntry::new(0, 0);
        entry.program(0xfee0_1000, 0x20);
        assert!(!entry.masked());
        assert_eq!(entry.message_address(), 0xfee0_1000);
        assert_eq!(entry.message_data(), 0x20);
        entry.set_masked(true);
        assert!(entry.masked());
    }

    #[test]
    fn table_program_and_mask() {
        let config = fake_config(4, true, false);
        let cap = capability(&config);
        let base = unique_base(0x4000);
        let mut window = kernel_core::mmio::MmioRegion::test_buffer(base, 0x4000).unwrap();
        let mut table = MsixTable::new(&mut window, &cap).unwrap();
        assert_eq!(table.len(), 4);
        table.mask_all().unwrap();
        for index in 0..4 {
            assert!(table.read(index).unwrap().masked());
        }
        table.program(2, 0xfee0_2000, 0x30).unwrap();
        assert!(!table.read(2).unwrap().masked());
        assert_eq!(table.read(2).unwrap().message_data(), 0x30);
        assert_eq!(find_vector(&table, 0x30).unwrap(), Some(2));
        assert_eq!(find_vector(&table, 0x31).unwrap(), None);
    }

    #[test]
    fn table_rejects_out_of_range_index() {
        let config = fake_config(2, true, false);
        let cap = capability(&config);
        let base = unique_base(0x4000);
        let mut window = kernel_core::mmio::MmioRegion::test_buffer(base, 0x4000).unwrap();
        let table = MsixTable::new(&mut window, &cap).unwrap();
        assert_eq!(table.read(2), Err(KernelError::InvalidArgument));
    }

    #[test]
    fn table_rejects_small_window() {
        let config = fake_config(4, true, false);
        let cap = capability(&config);
        let base = unique_base(0x4000);
        let mut window = kernel_core::mmio::MmioRegion::test_buffer(base, 0x1000).unwrap();
        assert_eq!(
            MsixTable::new(&mut window, &cap).err(),
            Some(KernelError::InvalidArgument)
        );
    }

    #[test]
    fn pba_reports_pending_bits() {
        let config = fake_config(70, true, false);
        let cap = capability(&config);
        let base = unique_base(0x4000);
        let mut window = kernel_core::mmio::MmioRegion::test_buffer(base, 0x4000).unwrap();
        window.write_u32(PBA_OFFSET as usize, 0b0000_0100).unwrap();
        window
            .write_u32(PBA_OFFSET as usize + 8, 0b0000_0010)
            .unwrap();
        let pba = MsixPba::new(&window, &cap).unwrap();
        assert_eq!(pba.len(), 70);
        assert!(pba.pending(2).unwrap());
        assert!(!pba.pending(1).unwrap());
        assert!(pba.pending(65).unwrap());
        assert_eq!(pba.pending(70), Err(KernelError::InvalidArgument));
    }

    #[test]
    fn x86_message_encoding() {
        assert_eq!(x86_msi_address(0x20), 0xfee2_0000);
        assert_eq!(x86_msi_data(0x41), 0x41);
        assert_eq!(
            x86_msi_data_with(0x41, X86_MSI_DELIVERY_NMI, true, true),
            0x41 | (4 << 8) | (1 << 14) | (1 << 15)
        );
    }
}
