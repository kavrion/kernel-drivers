//! Recursive PCI/PCIe bus enumeration, bridge discovery and BAR assignment.
//!
//! [`PciEnumerator`] walks any [`PciConfig`] transport (legacy CF8/CFC or ECAM)
//! starting at a root bus, inspects every device/function, decodes standard
//! and bridge headers and follows PCI-to-PCI bridges and PCIe root ports into
//! their secondary buses. The walk is bounded by [`MAX_PCI_DEVICES`], a bus
//! visit bitmap and a recursion depth limit, so a malformed or cyclic topology
//! cannot loop forever or allocate without bound.
//!
//! Only firmware-assigned bus numbers are traversed: a bridge whose secondary
//! bus is zero is recorded but not entered. BAR sizing uses the standard
//! write-all-ones probe from [`super::bar`]; optional reassignment helpers
//! write 32-bit or 64-bit BARs from a caller-supplied allocator window.

use kernel_core::mem::PhysAddr;
use kernel_core::{KernelError, KernelResult};

use super::bar::{BAR_COUNT, BAR0_OFFSET, read_bar, read_bars};
use super::{Bar, MAX_DEVICE, MAX_FUNCTION, PciAddress, PciClass, PciConfig};

/// Maximum number of functions retained by one inventory.
pub const MAX_PCI_DEVICES: usize = 64;
/// Maximum bridge recursion depth.
pub const MAX_BRIDGE_DEPTH: usize = 8;
/// Maximum number of buses visited in one walk (covering all 256 numbers).
pub const MAX_BUSES: usize = 256;
/// PCI command register offset.
pub const PCI_COMMAND: u16 = 0x04;
/// PCI status register offset.
pub const PCI_STATUS: u16 = 0x06;
/// Command bit 0: decode I/O space.
pub const PCI_COMMAND_IO: u16 = 1 << 0;
/// Command bit 1: decode memory space.
pub const PCI_COMMAND_MEMORY: u16 = 1 << 1;
/// Command bit 2: bus master.
pub const PCI_COMMAND_BUS_MASTER: u16 = 1 << 2;
/// Command bit 10: disable legacy INTx signalling.
pub const PCI_COMMAND_INTX_DISABLE: u16 = 1 << 10;
/// Default I/O BAR allocation ceiling (exclusive).
pub const BAR_ASSIGN_IO_MAX: u64 = 0x1_0000;
/// Default 32-bit memory BAR allocation ceiling (exclusive).
pub const BAR_ASSIGN_32_MAX: u64 = 0x1_0000_0000;
/// Default 64-bit memory BAR allocation ceiling (exclusive).
pub const BAR_ASSIGN_64_MAX: u64 = 1 << 52;

/// `0xffff` is the vendor ID read from an absent function.
const PCI_NO_VENDOR: u16 = 0xffff;
/// Header type field mask (bit 7 is the multifunction flag).
const HEADER_TYPE_MASK: u8 = 0x7f;
/// Type 1 header register offsets.
const BRIDGE_PRIMARY_BUS: u16 = 0x18;
const BRIDGE_SECONDARY_BUS: u16 = 0x19;
const BRIDGE_SUBORDINATE_BUS: u16 = 0x1a;
const BRIDGE_IO_BASE: u16 = 0x1c;
const BRIDGE_MEMORY_BASE: u16 = 0x20;
const BRIDGE_PREFETCH_BASE: u16 = 0x24;
const BRIDGE_PREFETCH_BASE_UPPER: u16 = 0x28;
const BRIDGE_PREFETCH_LIMIT_UPPER: u16 = 0x2c;
const BRIDGE_IO_BASE_UPPER: u16 = 0x30;
const BRIDGE_IO_LIMIT_UPPER: u16 = 0x32;
const BRIDGE_CONTROL: u16 = 0x3e;

/// Standard header type decoded from configuration offset `0x0e`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderType {
    Normal,
    Bridge,
    CardBus,
    Other(u8),
}

impl HeaderType {
    /// Decode the low seven bits of the header-type byte.
    pub const fn from_raw(raw: u8) -> Self {
        match raw & HEADER_TYPE_MASK {
            0 => Self::Normal,
            1 => Self::Bridge,
            2 => Self::CardBus,
            other => Self::Other(other),
        }
    }

    /// Whether this header is a PCI-to-PCI bridge or PCIe root port.
    pub const fn is_bridge(self) -> bool {
        matches!(self, Self::Bridge)
    }
}

/// Decoded type 1 bridge header (windows are encoded in PCI units).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PciBridge {
    pub primary_bus: u8,
    pub secondary_bus: u8,
    pub subordinate_bus: u8,
    /// I/O window base/limit in bytes (0 when disabled).
    pub io_base: u32,
    pub io_limit: u32,
    /// Non-prefetchable memory window base/limit in bytes (inclusive).
    pub memory_base: u32,
    pub memory_limit: u32,
    /// Prefetchable memory window base/limit in bytes (inclusive).
    pub prefetch_base: u64,
    pub prefetch_limit: u64,
    pub bridge_control: u16,
}

impl PciBridge {
    /// True when the I/O window is enabled (limit >= base and limit != 0).
    pub const fn has_io_window(&self) -> bool {
        self.io_limit >= self.io_base && self.io_limit != 0
    }

    /// True when the non-prefetchable memory window is enabled.
    pub const fn has_memory_window(&self) -> bool {
        self.memory_limit >= self.memory_base && self.memory_limit != 0
    }

    /// True when the prefetchable memory window is enabled.
    pub const fn has_prefetch_window(&self) -> bool {
        self.prefetch_limit >= self.prefetch_base && self.prefetch_limit != 0
    }
}

/// One discovered PCI function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciDevice {
    pub address: PciAddress,
    pub vendor: u16,
    pub device: u16,
    pub revision: u8,
    pub class: PciClass,
    pub header_type: HeaderType,
    pub multifunction: bool,
    pub subsystem_vendor: u16,
    pub subsystem_device: u16,
    pub bars: [Bar; BAR_COUNT as usize],
    pub bridge: Option<PciBridge>,
    pub irq_line: u8,
    pub irq_pin: u8,
}

impl PciDevice {
    /// Placeholder used to initialize the fixed inventory array.
    const fn empty() -> Self {
        Self {
            address: PciAddress {
                bus: 0,
                device: 0,
                function: 0,
            },
            vendor: 0xffff,
            device: 0xffff,
            revision: 0,
            class: PciClass::new(0xff, 0xff, 0xff),
            header_type: HeaderType::Other(0xff),
            multifunction: false,
            subsystem_vendor: 0,
            subsystem_device: 0,
            bars: [Bar::None; BAR_COUNT as usize],
            bridge: None,
            irq_line: 0,
            irq_pin: 0,
        }
    }

    /// Combined 24-bit class code (`base << 16 | subclass << 8 | interface`).
    pub const fn class_code(&self) -> u32 {
        self.class.to_config_bits() >> 8
    }

    /// Whether the device matches a class base/subclass/programming interface.
    pub const fn has_class(&self, base: u8, subclass: u8, interface: u8) -> bool {
        self.class.base == base
            && self.class.subclass == subclass
            && self.class.interface == interface
    }
}

/// Inventory of discovered PCI functions.
pub struct PciInventory {
    entries: [PciDevice; MAX_PCI_DEVICES],
    len: usize,
}

impl PciInventory {
    const fn new() -> Self {
        Self {
            entries: [PciDevice::empty(); MAX_PCI_DEVICES],
            len: 0,
        }
    }

    /// Number of discovered functions.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// True when no function was found.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Borrow all discovered functions in walk order.
    pub fn devices(&self) -> &[PciDevice] {
        &self.entries[..self.len]
    }

    /// Iterate over discovered functions in walk order.
    pub fn iter(&self) -> core::slice::Iter<'_, PciDevice> {
        self.devices().iter()
    }

    /// First function matching `predicate`.
    pub fn find<P>(&self, predicate: P) -> Option<&PciDevice>
    where
        P: Fn(&PciDevice) -> bool,
    {
        self.iter().find(|device| predicate(device))
    }

    /// First function with vendor/device IDs.
    pub fn find_id(&self, vendor: u16, device: u16) -> Option<&PciDevice> {
        self.find(|entry| entry.vendor == vendor && entry.device == device)
    }

    /// First function with a class triple.
    pub fn find_class(&self, base: u8, subclass: u8, interface: u8) -> Option<&PciDevice> {
        self.find(|entry| entry.has_class(base, subclass, interface))
    }

    fn push(&mut self, device: PciDevice) -> KernelResult<()> {
        if self.len >= MAX_PCI_DEVICES {
            return Err(KernelError::NoMemory);
        }
        self.entries[self.len] = device;
        self.len += 1;
        Ok(())
    }
}

/// Bounds applied to one enumeration pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciScanConfig {
    /// First bus scanned (usually 0).
    pub root_bus: u8,
    /// Highest bus number scanned.
    pub max_bus: u8,
}

impl PciScanConfig {
    /// Scan all 256 buses starting from bus 0.
    pub const fn full() -> Self {
        Self {
            root_bus: 0,
            max_bus: u8::MAX,
        }
    }

    /// Scan a single root bus without descending.
    pub const fn single(bus: u8) -> Self {
        Self {
            root_bus: bus,
            max_bus: bus,
        }
    }
}

impl Default for PciScanConfig {
    fn default() -> Self {
        Self::full()
    }
}

/// Recursive PCI enumerator.
pub struct PciEnumerator {
    config: PciScanConfig,
    visited: [u64; 4],
}

impl PciEnumerator {
    /// Create an enumerator with explicit scan bounds.
    pub const fn new(config: PciScanConfig) -> Self {
        Self {
            config,
            visited: [0; 4],
        }
    }

    /// Walk the hierarchy and return every discovered function.
    pub fn scan<C: PciConfig>(&mut self, config: &mut C) -> KernelResult<PciInventory> {
        let mut inventory = PciInventory::new();
        self.scan_bus(config, self.config.root_bus, 0, &mut inventory)?;
        Ok(inventory)
    }

    fn mark_bus(&mut self, bus: u8) -> bool {
        let index = usize::from(bus / 64);
        let bit = 1u64 << (bus % 64);
        if self.visited[index] & bit != 0 {
            return false;
        }
        self.visited[index] |= bit;
        true
    }

    fn scan_bus<C: PciConfig>(
        &mut self,
        config: &mut C,
        bus: u8,
        depth: usize,
        inventory: &mut PciInventory,
    ) -> KernelResult<()> {
        if bus > self.config.max_bus || depth > MAX_BRIDGE_DEPTH || !self.mark_bus(bus) {
            return Ok(());
        }
        for device_number in 0..=MAX_DEVICE {
            let first = PciAddress::new(bus, device_number, 0)?;
            if config.vendor_id(first)? == PCI_NO_VENDOR {
                continue;
            }
            let first_header = config.header_type(first)?;
            let functions = if first_header & 0x80 != 0 {
                MAX_FUNCTION + 1
            } else {
                1
            };
            for function in 0..functions {
                let address = PciAddress::new(bus, device_number, function)?;
                let vendor = config.vendor_id(address)?;
                if vendor == PCI_NO_VENDOR {
                    continue;
                }
                let entry = read_device(config, address, vendor)?;
                let bridge = entry.bridge;
                inventory.push(entry)?;
                if let Some(bridge) = bridge {
                    let secondary = bridge.secondary_bus;
                    if secondary != 0
                        && secondary != bus
                        && secondary <= self.config.max_bus
                        && depth < MAX_BRIDGE_DEPTH
                    {
                        self.scan_bus(config, secondary, depth + 1, inventory)?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Convenience wrapper: enumerate with [`PciScanConfig::default`] bounds.
pub fn enumerate<C: PciConfig>(config: &mut C) -> KernelResult<PciInventory> {
    PciEnumerator::new(PciScanConfig::default()).scan(config)
}

fn read_device<C: PciConfig>(
    config: &mut C,
    address: PciAddress,
    vendor: u16,
) -> KernelResult<PciDevice> {
    let device = config.device_id(address)?;
    let class_raw = config.read32(address, 0x08)?;
    let revision = (class_raw & 0xff) as u8;
    let class = PciClass::from_config(class_raw);
    let raw_header = config.header_type(address)?;
    let header_type = HeaderType::from_raw(raw_header);
    let multifunction = raw_header & 0x80 != 0;

    let mut bars = [Bar::None; BAR_COUNT as usize];
    let bridge = match header_type {
        HeaderType::Normal => {
            bars = read_bars(config, address)?;
            None
        }
        HeaderType::Bridge => {
            // Type 1 headers only implement BAR0/BAR1; higher offsets carry
            // bridge windows, so probing them as BARs would corrupt config.
            bars[0] = read_bar(config, address, 0)?;
            bars[1] = read_bar(config, address, 1)?;
            Some(read_bridge(config, address)?)
        }
        HeaderType::CardBus | HeaderType::Other(_) => {
            bars[0] = read_bar(config, address, 0)?;
            None
        }
    };

    let (subsystem_vendor, subsystem_device) = if header_type == HeaderType::Normal {
        (config.read16(address, 0x2c)?, config.read16(address, 0x2e)?)
    } else {
        (0, 0)
    };

    Ok(PciDevice {
        address,
        vendor,
        device,
        revision,
        class,
        header_type,
        multifunction,
        subsystem_vendor,
        subsystem_device,
        bars,
        bridge,
        irq_line: config.read8(address, 0x3c)?,
        irq_pin: config.read8(address, 0x3d)?,
    })
}

fn read_bridge<C: PciConfig>(config: &C, address: PciAddress) -> KernelResult<PciBridge> {
    let primary_bus = config.read8(address, BRIDGE_PRIMARY_BUS)?;
    let secondary_bus = config.read8(address, BRIDGE_SECONDARY_BUS)?;
    let subordinate_bus = config.read8(address, BRIDGE_SUBORDINATE_BUS)?;

    let io_base_limit = config.read16(address, BRIDGE_IO_BASE)?;
    let io_base_upper = config.read16(address, BRIDGE_IO_BASE_UPPER)?;
    let io_limit_upper = config.read16(address, BRIDGE_IO_LIMIT_UPPER)?;
    let io_base =
        ((u32::from(io_base_limit & 0xf0) << 8) | (u32::from(io_base_upper) << 16)) & !0xfff;
    let io_limit = u32::from(io_base_limit & 0xf000) | 0xfff | (u32::from(io_limit_upper) << 16);

    let memory_base_limit = config.read32(address, BRIDGE_MEMORY_BASE)?;
    let memory_base = (memory_base_limit & 0xfff0) << 16;
    let memory_limit = (memory_base_limit & 0xfff0_0000) | 0xfffff;

    let prefetch_base_limit = config.read32(address, BRIDGE_PREFETCH_BASE)?;
    let prefetch_base_low = (prefetch_base_limit & 0xfff0) << 16;
    let prefetch_limit_low = (prefetch_base_limit & 0xfff0_0000) | 0xfffff;
    let prefetch_base_upper = config.read32(address, BRIDGE_PREFETCH_BASE_UPPER)?;
    let prefetch_limit_upper = config.read32(address, BRIDGE_PREFETCH_LIMIT_UPPER)?;
    let prefetch_base = u64::from(prefetch_base_low) | (u64::from(prefetch_base_upper) << 32);
    let prefetch_limit = u64::from(prefetch_limit_low) | (u64::from(prefetch_limit_upper) << 32);
    let bridge_control = config.read16(address, BRIDGE_CONTROL)?;

    Ok(PciBridge {
        primary_bus,
        secondary_bus,
        subordinate_bus,
        io_base,
        io_limit,
        memory_base,
        memory_limit,
        prefetch_base,
        prefetch_limit,
        bridge_control,
    })
}

/// Disable I/O and memory decoding on a function before programming BARs.
pub fn disable_decode<C: PciConfig>(config: &mut C, address: PciAddress) -> KernelResult<()> {
    let command = config.read16(address, PCI_COMMAND)?;
    config.write16(
        address,
        PCI_COMMAND,
        command & !(PCI_COMMAND_IO | PCI_COMMAND_MEMORY),
    )
}

/// Enable I/O and memory decoding on a function.
pub fn enable_decode<C: PciConfig>(config: &mut C, address: PciAddress) -> KernelResult<()> {
    let command = config.read16(address, PCI_COMMAND)?;
    config.write16(
        address,
        PCI_COMMAND,
        command | PCI_COMMAND_IO | PCI_COMMAND_MEMORY,
    )
}

/// Simple first-fit MMIO/IO window allocator used by [`assign_bar`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarAllocator {
    next: u64,
    limit: u64,
}

impl BarAllocator {
    /// Create an allocator spanning `start..limit` (exclusive).
    pub const fn new(start: u64, limit: u64) -> Self {
        Self { next: start, limit }
    }

    /// Next free address, or `None` when the window is exhausted.
    pub const fn next(&self) -> u64 {
        self.next
    }

    /// Exclusive upper bound of the window.
    pub const fn limit(&self) -> u64 {
        self.limit
    }

    /// Reserve `size` bytes aligned to `max(size, 4 KiB)` and return the base.
    pub fn allocate(&mut self, size: u64) -> Option<u64> {
        if size == 0 || !size.is_power_of_two() {
            return None;
        }
        let alignment = size.max(0x1000);
        let aligned = self.next.checked_add(alignment - 1)? & !(alignment - 1);
        let end = aligned.checked_add(size)?;
        if end > self.limit {
            return None;
        }
        self.next = end;
        Some(aligned)
    }
}

impl Default for BarAllocator {
    fn default() -> Self {
        Self::new(0x4000_0000, BAR_ASSIGN_32_MAX)
    }
}

/// Program one BAR with a new base address, preserving its type bits.
///
/// The caller must have disabled decoding (see [`disable_decode`]) and should
/// re-enable it afterwards. A 64-bit memory BAR consumes the next register for
/// its upper 32 bits; `new_base` must be aligned to the BAR size and representable
/// in 32 bits for a 32-bit BAR.
pub fn assign_bar<C: PciConfig>(
    config: &mut C,
    address: PciAddress,
    index: u8,
    bar: Bar,
    new_base: u64,
) -> KernelResult<()> {
    if index >= BAR_COUNT {
        return Err(KernelError::InvalidArgument);
    }
    let offset = BAR0_OFFSET + u16::from(index) * 4;
    let current = config.read32(address, offset)?;
    match bar {
        Bar::None => Err(KernelError::InvalidArgument),
        Bar::Io { size, .. } => {
            if current & 1 == 0 {
                return Err(KernelError::InvalidArgument);
            }
            if new_base > u64::from(u16::MAX) || new_base & (u64::from(size) - 1) != 0 {
                return Err(KernelError::InvalidArgument);
            }
            config.write32(address, offset, (new_base as u32 & !0x3) | 1)
        }
        Bar::Memory { size, .. } => {
            if current & 1 != 0 || new_base & (size - 1) != 0 {
                return Err(KernelError::InvalidArgument);
            }
            let is_64bit = current & 0x6 == 0x4;
            if is_64bit {
                if index + 1 >= BAR_COUNT {
                    return Err(KernelError::Corrupted);
                }
                let low_low = (new_base as u32) & !0xf;
                let low_high = (new_base >> 32) as u32;
                config.write32(address, offset, low_low | (current & 0xf))?;
                config.write32(address, offset + 4, low_high)
            } else {
                if new_base > u64::from(u32::MAX) {
                    return Err(KernelError::InvalidArgument);
                }
                let low = (new_base as u32) & !0xf;
                config.write32(address, offset, low | (current & 0xf))
            }
        }
    }
}

/// Assign every non-empty BAR of a device from separate memory and I/O
/// allocators, then enable decoding. Returns the assigned bars.
pub fn assign_bars<C: PciConfig>(
    config: &mut C,
    address: PciAddress,
    bars: &[Bar; BAR_COUNT as usize],
    memory: &mut BarAllocator,
    io: &mut BarAllocator,
) -> KernelResult<[Bar; BAR_COUNT as usize]> {
    disable_decode(config, address)?;
    let mut assigned = *bars;
    let mut index = 0usize;
    while index < bars.len() {
        match bars[index] {
            Bar::None => {}
            Bar::Io { size, .. } => {
                let base = io.allocate(u64::from(size)).ok_or(KernelError::NoMemory)?;
                assign_bar(config, address, index as u8, bars[index], base)?;
                assigned[index] = Bar::io(base as u16, size)?;
            }
            Bar::Memory {
                size, prefetchable, ..
            } => {
                let current = config.read32(address, BAR0_OFFSET + index as u16 * 4)?;
                let is_64bit = current & 0x6 == 0x4;
                let base = memory.allocate(size).ok_or(KernelError::NoMemory)?;
                if !is_64bit && base > u64::from(u32::MAX) {
                    return Err(KernelError::NoMemory);
                }
                assign_bar(config, address, index as u8, bars[index], base)?;
                assigned[index] = Bar::memory(PhysAddr::new(base), size, prefetchable)?;
                if is_64bit {
                    index += 1;
                }
            }
        }
        index += 1;
    }
    enable_decode(config, address)?;
    Ok(assigned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Multi-function, multi-bus synthetic PCI topology.
    struct TreeConfig {
        spaces: BTreeMap<PciAddress, [u8; 4096]>,
        bar_masks: BTreeMap<(PciAddress, u16), u32>,
    }

    impl TreeConfig {
        fn new() -> Self {
            Self {
                spaces: BTreeMap::new(),
                bar_masks: BTreeMap::new(),
            }
        }

        fn add_function(&mut self, address: PciAddress, vendor: u16, device: u16, class: u32) {
            let mut space = [0u8; 4096];
            space[0..2].copy_from_slice(&vendor.to_le_bytes());
            space[2..4].copy_from_slice(&device.to_le_bytes());
            space[4..6].copy_from_slice(&0x0006u16.to_le_bytes());
            space[8..12].copy_from_slice(&class.to_le_bytes());
            space[14] = 0;
            space[0x3c] = 0x0b;
            space[0x3d] = 1;
            self.spaces.insert(address, space);
        }

        fn set_bars(&mut self, address: PciAddress, bars: &[(u16, u32, u32)]) {
            let space = self.spaces.get_mut(&address).unwrap();
            for &(offset, value, mask) in bars {
                space[offset as usize..offset as usize + 4].copy_from_slice(&value.to_le_bytes());
                self.bar_masks.insert((address, offset), mask);
            }
        }

        fn poke8(&mut self, address: PciAddress, offset: u16, value: u8) {
            self.spaces.get_mut(&address).unwrap()[offset as usize] = value;
        }

        fn poke16(&mut self, address: PciAddress, offset: u16, value: u16) {
            let space = self.spaces.get_mut(&address).unwrap();
            space[offset as usize..offset as usize + 2].copy_from_slice(&value.to_le_bytes());
        }

        fn poke32(&mut self, address: PciAddress, offset: u16, value: u32) {
            let space = self.spaces.get_mut(&address).unwrap();
            space[offset as usize..offset as usize + 4].copy_from_slice(&value.to_le_bytes());
        }

        fn peek16(&self, address: PciAddress, offset: u16) -> u16 {
            let space = &self.spaces[&address];
            u16::from_le_bytes([space[offset as usize], space[offset as usize + 1]])
        }

        fn peek32(&self, address: PciAddress, offset: u16) -> u32 {
            let space = &self.spaces[&address];
            u32::from_le_bytes([
                space[offset as usize],
                space[offset as usize + 1],
                space[offset as usize + 2],
                space[offset as usize + 3],
            ])
        }
    }

    fn check(offset: u16, width: u16) -> KernelResult<()> {
        let end = offset
            .checked_add(width)
            .ok_or(KernelError::InvalidArgument)?;
        if end > 4096 || !offset.is_multiple_of(width) {
            return Err(KernelError::InvalidArgument);
        }
        Ok(())
    }

    impl PciConfig for TreeConfig {
        fn read8(&self, address: PciAddress, offset: u16) -> KernelResult<u8> {
            check(offset, 1)?;
            Ok(self
                .spaces
                .get(&address)
                .map_or(0xff, |space| space[offset as usize]))
        }

        fn read16(&self, address: PciAddress, offset: u16) -> KernelResult<u16> {
            check(offset, 2)?;
            Ok(self.spaces.get(&address).map_or(0xffff, |space| {
                u16::from_le_bytes([space[offset as usize], space[offset as usize + 1]])
            }))
        }

        fn read32(&self, address: PciAddress, offset: u16) -> KernelResult<u32> {
            check(offset, 4)?;
            Ok(self.spaces.get(&address).map_or(0xffff_ffff, |space| {
                u32::from_le_bytes([
                    space[offset as usize],
                    space[offset as usize + 1],
                    space[offset as usize + 2],
                    space[offset as usize + 3],
                ])
            }))
        }

        fn write8(&mut self, address: PciAddress, offset: u16, value: u8) -> KernelResult<()> {
            check(offset, 1)?;
            if let Some(space) = self.spaces.get_mut(&address) {
                space[offset as usize] = value;
            }
            Ok(())
        }

        fn write16(&mut self, address: PciAddress, offset: u16, value: u16) -> KernelResult<()> {
            check(offset, 2)?;
            if let Some(space) = self.spaces.get_mut(&address) {
                space[offset as usize..offset as usize + 2].copy_from_slice(&value.to_le_bytes());
            }
            Ok(())
        }

        fn write32(&mut self, address: PciAddress, offset: u16, value: u32) -> KernelResult<()> {
            check(offset, 4)?;
            let value = if value == u32::MAX {
                self.bar_masks
                    .get(&(address, offset))
                    .copied()
                    .unwrap_or(value)
            } else {
                value
            };
            if let Some(space) = self.spaces.get_mut(&address) {
                space[offset as usize..offset as usize + 4].copy_from_slice(&value.to_le_bytes());
            }
            Ok(())
        }
    }

    fn tree() -> TreeConfig {
        TreeConfig::sample()
    }

    impl TreeConfig {
        fn sample() -> Self {
            let mut config = TreeConfig::new();
            // Root bus 0: multifunction device 1 (NVMe + audio).
            let nvme = PciAddress::new(0, 1, 0).unwrap();
            let audio = PciAddress::new(0, 1, 1).unwrap();
            config.add_function(nvme, 0x8086, 0x1234, 0x0108_0200);
            config.add_function(audio, 0x8086, 0x5678, 0x0403_0000);
            config.poke8(nvme, 0x0e, 0x80); // multifunction
            config.set_bars(
                nvme,
                &[
                    (0x10, 0x0000_0004, !(0x4000 - 1) & !0xf),
                    (0x14, 0x0000_0002, 0xffff_ffff),
                    (0x18, 0x0000_0000, 0),
                    (0x1c, 0x0000_0000, 0),
                    (0x20, 0x0000_0000, 0),
                    (0x24, 0x0000_0000, 0),
                ],
            );
            config.poke32(nvme, 0x14, 0x0000_0002);

            // Root port at 00:1c.0 -> bus 1.
            let root_port = PciAddress::new(0, 0x1c, 0).unwrap();
            config.add_function(root_port, 0x8086, 0x9d14, 0x0604_0000);
            config.poke8(root_port, 0x0e, 0x01);
            config.poke8(root_port, 0x18, 0);
            config.poke8(root_port, 0x19, 1);
            config.poke8(root_port, 0x1a, 2);
            config.poke16(root_port, 0x20, 0x9000);
            config.poke16(root_port, 0x22, 0x9010);
            config.poke16(root_port, 0x24, 0x9000);
            config.poke16(root_port, 0x26, 0x9010);
            config.poke32(root_port, 0x28, 0x0000_0000);
            config.poke32(root_port, 0x2c, 0x0000_0000);

            // Bus 1: Realtek NIC at 01:00.0.
            let nic = PciAddress::new(1, 0, 0).unwrap();
            config.add_function(nic, 0x10ec, 0x8168, 0x0200_0000);
            config.set_bars(nic, &[(0x10, 0x0000_2001, !(0x100 - 1) & !0x3)]);
            config.poke32(nic, 0x14, 0);
            config.poke32(nic, 0x18, 0);
            config.poke32(nic, 0x1c, 0);
            config.poke32(nic, 0x20, 0);
            config.poke32(nic, 0x24, 0);

            // Bus 1 bridge at 01:02.0 -> bus 2.
            let bridge = PciAddress::new(1, 2, 0).unwrap();
            config.add_function(bridge, 0x8086, 0x244e, 0x0604_0000);
            config.poke8(bridge, 0x0e, 0x01);
            config.poke8(bridge, 0x18, 1);
            config.poke8(bridge, 0x19, 2);
            config.poke8(bridge, 0x1a, 2);

            // Bus 2: xHCI at 02:00.0.
            let xhci = PciAddress::new(2, 0, 0).unwrap();
            config.add_function(xhci, 0x8086, 0xa12f, 0x0c03_3000);
            config.poke16(xhci, 0x10, 0xfe00);
            config.set_bars(
                xhci,
                &[
                    (0x10, 0x0000_0004, !(0x10000 - 1) & !0xf),
                    (0x14, 0, 0xffff_ffff),
                ],
            );

            config
        }
    }

    #[test]
    fn enumerates_nested_bridges_and_multifunction() {
        let mut config = tree();
        let inventory = PciEnumerator::new(PciScanConfig::full())
            .scan(&mut config)
            .unwrap();
        assert_eq!(inventory.len(), 6);
        assert!(inventory.find_id(0x8086, 0x1234).is_some());
        let audio = inventory.find_id(0x8086, 0x5678).unwrap();
        assert_eq!(audio.address.function(), 1);
        let nic = inventory.find_id(0x10ec, 0x8168).unwrap();
        assert_eq!(nic.address.bus(), 1);
        assert_eq!(nic.address.device(), 0);
        let xhci = inventory.find_class(0x0c, 0x03, 0x30).unwrap();
        assert_eq!(xhci.address.bus(), 2);
        assert_eq!(
            xhci.bars[0],
            Bar::memory(PhysAddr::new(0), 0x10000, false).unwrap()
        );

        let root_port = inventory.find_id(0x8086, 0x9d14).unwrap();
        assert!(root_port.header_type.is_bridge());
        let bridge = root_port.bridge.unwrap();
        assert_eq!(bridge.secondary_bus, 1);
        assert_eq!(bridge.subordinate_bus, 2);
        assert_eq!(bridge.memory_base, 0x9000_0000);
        assert_eq!(bridge.memory_limit, 0x901f_ffff);
        assert_eq!(bridge.bridge_control, 0);
        assert!(bridge.has_memory_window());

        let second = inventory.find_id(0x8086, 0x244e).unwrap();
        assert_eq!(second.address.bus(), 1);
        assert_eq!(second.bridge.unwrap().secondary_bus, 2);
    }

    #[test]
    fn single_bus_scan_does_not_descend() {
        let mut config = tree();
        let inventory = PciEnumerator::new(PciScanConfig::single(0))
            .scan(&mut config)
            .unwrap();
        assert_eq!(inventory.len(), 3);
        assert!(inventory.find_id(0x10ec, 0x8168).is_none());
    }

    #[test]
    fn self_referential_bridge_is_not_recursed_forever() {
        let mut config = TreeConfig::new();
        let bridge = PciAddress::new(0, 3, 0).unwrap();
        config.add_function(bridge, 0x8086, 0x1111, 0x0604_0000);
        config.poke8(bridge, 0x0e, 0x01);
        config.poke8(bridge, 0x18, 0);
        config.poke8(bridge, 0x19, 0); // secondary 0: not entered
        let inventory = PciEnumerator::new(PciScanConfig::full())
            .scan(&mut config)
            .unwrap();
        assert_eq!(inventory.len(), 1);

        config.poke8(bridge, 0x19, 0); // still guarded by secondary != 0
        let inventory = PciEnumerator::new(PciScanConfig::full())
            .scan(&mut config)
            .unwrap();
        assert_eq!(inventory.len(), 1);
    }

    #[test]
    fn bridge_io_and_prefetch_windows_decode() {
        let mut config = TreeConfig::new();
        let bridge = PciAddress::new(0, 2, 0).unwrap();
        config.add_function(bridge, 0x8086, 0x2222, 0x0604_0000);
        config.poke8(bridge, 0x0e, 0x01);
        config.poke8(bridge, 0x18, 0);
        config.poke8(bridge, 0x19, 1);
        config.poke16(bridge, 0x1c, 0xc0c0); // io base 0xc000, limit 0xcfff
        config.poke16(bridge, 0x30, 0x0000);
        config.poke32(bridge, 0x24, 0xa000_b000);
        config.poke32(bridge, 0x28, 0x0000_0003);
        config.poke32(bridge, 0x2c, 0x0000_0004);
        config.poke16(bridge, 0x3e, 0x0002);
        let inventory = PciEnumerator::new(PciScanConfig::full())
            .scan(&mut config)
            .unwrap();
        let bridge = inventory.devices()[0].bridge.unwrap();
        assert_eq!(bridge.io_base, 0xc000);
        assert_eq!(bridge.io_limit, 0xcfff);
        assert!(bridge.has_io_window());
        assert_eq!(bridge.prefetch_base, 0x0000_0003_b000_0000);
        assert_eq!(bridge.prefetch_limit, 0x0000_0004_a00f_ffff);
        assert_eq!(bridge.bridge_control, 0x0002);
    }

    #[test]
    fn inventory_is_bounded() {
        let mut config = TreeConfig::new();
        for device in 0..32u8 {
            for function in 0..8u8 {
                let address = PciAddress::new(0, device, function).unwrap();
                config.add_function(address, 0x1234, 0x0001, 0x0200_0000);
                config.poke8(address, 0x0e, 0x80);
            }
        }
        // More functions than MAX_PCI_DEVICES: overflow is reported.
        assert_eq!(
            PciEnumerator::new(PciScanConfig::single(0))
                .scan(&mut config)
                .err(),
            Some(KernelError::NoMemory)
        );
    }

    #[test]
    fn assigns_32_and_64_bit_bars_and_enables_decode() {
        let mut config = tree();
        let nvme = PciAddress::new(0, 1, 0).unwrap();
        // Fake BAR masks must be in place before enumeration reads sizes.
        let bars = read_bars(&mut config, nvme).unwrap();
        assert_eq!(bars[0].size(), 0x4000);
        assert!(bars[1].is_none());

        config.poke16(nvme, 0x04, 0);
        let mut memory = BarAllocator::new(0x4000_0000, BAR_ASSIGN_32_MAX);
        let mut io = BarAllocator::new(0xd000, BAR_ASSIGN_IO_MAX);
        let assigned = assign_bars(&mut config, nvme, &bars, &mut memory, &mut io).unwrap();
        assert_eq!(
            assigned[0],
            Bar::memory(PhysAddr::new(0x4000_0000), 0x4000, false).unwrap()
        );
        assert!(assigned[1].is_none());
        assert_eq!(config.peek32(nvme, 0x10), 0x4000_0004);
        assert_eq!(config.peek32(nvme, 0x14), 0);
        assert_eq!(
            config.peek16(nvme, 0x04) & (PCI_COMMAND_IO | PCI_COMMAND_MEMORY),
            PCI_COMMAND_IO | PCI_COMMAND_MEMORY
        );
        // I/O BAR on the Realtek NIC goes to the I/O allocator.
        let nic = PciAddress::new(1, 0, 0).unwrap();
        let bars = read_bars(&mut config, nic).unwrap();
        let assigned = assign_bars(&mut config, nic, &bars, &mut memory, &mut io).unwrap();
        assert_eq!(assigned[0], Bar::io(0xd000, 0x100).unwrap());
        assert_eq!(config.peek32(nic, 0x10), 0xd001);

        // 64-bit BAR upper dword is written too.
        let xhci = PciAddress::new(2, 0, 0).unwrap();
        let bars = read_bars(&mut config, xhci).unwrap();
        let mut high = BarAllocator::new(0x2_0000_0000, BAR_ASSIGN_64_MAX);
        let assigned = assign_bars(&mut config, xhci, &bars, &mut high, &mut io).unwrap();
        assert_eq!(
            assigned[0],
            Bar::memory(PhysAddr::new(0x2_0000_0000), 0x10000, false).unwrap()
        );
        assert_eq!(config.peek32(xhci, 0x10), 0x0000_0004);
        assert_eq!(config.peek32(xhci, 0x14), 0x0000_0002);
    }

    #[test]
    fn rejects_unaligned_and_overflowing_bar_assignment() {
        let mut config = tree();
        let nic = PciAddress::new(1, 0, 0).unwrap();
        let bar = Bar::memory(PhysAddr::new(0x1000), 0x1000, false).unwrap();
        assert_eq!(
            assign_bar(&mut config, nic, 0, bar, 0x800),
            Err(KernelError::InvalidArgument)
        );
        let mut allocator = BarAllocator::new(0x2000, 0x3000);
        assert_eq!(allocator.allocate(0x1000), Some(0x2000));
        assert_eq!(allocator.allocate(0x1000), None);
    }
}
