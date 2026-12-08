//! Device model shared by the bus implementations.
//!
//! A [`Bus`] owns [`Device`]s. A [`Driver`] matches a device by
//! [`DeviceId`] (or a custom predicate), probes it and receives the
//! device resources (MMIO, I/O ports, DMA and IRQ) through [`Device`].
//!
//! All resource tracking is bounded and allocation-free so the model can be
//! used from early boot and from interrupt context.

use kernel_core::irq::IrqNumber;
use kernel_core::mem::{Frame, PhysAddr, VirtAddr};
use kernel_core::{KernelError, KernelResult};

/// Maximum number of resources of each kind tracked per device.
pub const MAX_REGIONS: usize = 6;

/// Bus that owns a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Bus {
    Pci,
    VirtioMmio,
    VirtioPci,
    Usb,
    Acpi,
    Platform,
    Unknown,
}

impl Bus {
    /// Short stable name, suitable for `/sys` attributes and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pci => "pci",
            Self::VirtioMmio => "virtio-mmio",
            Self::VirtioPci => "virtio-pci",
            Self::Usb => "usb",
            Self::Acpi => "acpi",
            Self::Platform => "platform",
            Self::Unknown => "unknown",
        }
    }
}

/// Logical class exposed by a device to the upper layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    Block,
    Network,
    Input,
    Display,
    Serial,
    Usb,
    Rng,
    Other,
}

impl Class {
    /// Short stable name, suitable for `/sys/class` and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Network => "net",
            Self::Input => "input",
            Self::Display => "drm",
            Self::Serial => "serial",
            Self::Usb => "usb",
            Self::Rng => "rng",
            Self::Other => "other",
        }
    }
}

/// Hardware identity used for driver matching.
///
/// `vendor`, `device` and `class` are bus-specific numeric identifiers; for
/// PCI they mirror the configuration-space vendor ID, device ID and the
/// combined class code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DeviceId {
    pub bus: Bus,
    pub vendor: u16,
    pub device: u16,
    pub class: u32,
}

impl DeviceId {
    pub const fn new(bus: Bus, vendor: u16, device: u16, class: u32) -> Self {
        Self {
            bus,
            vendor,
            device,
            class,
        }
    }

    /// Exact identity match. Drivers that need wildcards can override
    /// [`Driver::matches`].
    pub fn matches(&self, other: &Self) -> bool {
        self.bus == other.bus
            && self.vendor == other.vendor
            && self.device == other.device
            && self.class == other.class
    }
}

/// A memory-mapped register window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MmioRegion {
    /// Physical base address.
    pub phys: PhysAddr,
    /// Kernel virtual mapping, once established by the architecture layer.
    pub virt: Option<VirtAddr>,
    /// Window length in bytes.
    pub len: u64,
}

impl MmioRegion {
    pub const fn new(phys: PhysAddr, len: u64) -> Self {
        Self {
            phys,
            virt: None,
            len,
        }
    }

    pub const fn with_virtual(self, virt: VirtAddr) -> Self {
        Self {
            phys: self.phys,
            virt: Some(virt),
            len: self.len,
        }
    }

    /// Exclusive end address.
    pub const fn end(self) -> u64 {
        self.phys.get().saturating_add(self.len)
    }

    pub const fn contains(self, address: PhysAddr) -> bool {
        address.get() >= self.phys.get() && address.get() < self.end()
    }

    pub const fn overlaps(self, other: Self) -> bool {
        self.phys.get() < other.end() && other.phys.get() < self.end()
    }
}

/// A legacy I/O port window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoRegion {
    pub base: u16,
    pub len: u16,
}

impl IoRegion {
    pub const fn new(base: u16, len: u16) -> Self {
        Self { base, len }
    }

    pub const fn end(self) -> u32 {
        self.base as u32 + self.len as u32
    }

    pub const fn overlaps(self, other: Self) -> bool {
        (self.base as u32) < other.end() && (other.base as u32) < self.end()
    }
}

/// Byte, word and dword I/O-port access.
///
/// This trait is the seam between the bus transports and the architecture.
/// [`X86PortIo`] executes the real `in`/`out` instructions, while host tests
/// can supply a recording fake. Every method takes `&mut self` because port
/// I/O has side effects and must be serialized.
pub trait PortIo {
    fn inb(&mut self, port: u16) -> u8;
    fn inw(&mut self, port: u16) -> u16;
    fn inl(&mut self, port: u16) -> u32;
    fn outb(&mut self, port: u16, value: u8);
    fn outw(&mut self, port: u16, value: u16);
    fn outl(&mut self, port: u16, value: u32);
}

/// [`PortIo`] backend for x86_64.
///
/// Delegates to the safe port wrappers in `kernel_core::arch::x86_64::port`,
/// which own the only `unsafe` block needed to execute `in`/`out`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct X86PortIo;

impl PortIo for X86PortIo {
    fn inb(&mut self, port: u16) -> u8 {
        kernel_core::arch::x86_64::port::inb(port)
    }

    fn inw(&mut self, port: u16) -> u16 {
        kernel_core::arch::x86_64::port::inw(port)
    }

    fn inl(&mut self, port: u16) -> u32 {
        kernel_core::arch::x86_64::port::inl(port)
    }

    fn outb(&mut self, port: u16, value: u8) {
        kernel_core::arch::x86_64::port::outb(port, value);
    }

    fn outw(&mut self, port: u16, value: u16) {
        kernel_core::arch::x86_64::port::outw(port, value);
    }

    fn outl(&mut self, port: u16, value: u32) {
        kernel_core::arch::x86_64::port::outl(port, value);
    }
}

/// A physically contiguous DMA window expressed in frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaRegion {
    pub frame: Frame,
    pub len: u64,
}

impl DmaRegion {
    pub const fn new(frame: Frame, len: u64) -> Self {
        Self { frame, len }
    }

    pub const fn start(self) -> PhysAddr {
        self.frame.start()
    }

    pub const fn end(self) -> u64 {
        self.start().get().saturating_add(self.len)
    }
}

/// Resources assigned to a device by its bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceResources {
    mmio: [Option<MmioRegion>; MAX_REGIONS],
    io: [Option<IoRegion>; MAX_REGIONS],
    dma: [Option<DmaRegion>; MAX_REGIONS],
    irq: Option<IrqNumber>,
}

impl DeviceResources {
    pub const fn new() -> Self {
        Self {
            mmio: [None; MAX_REGIONS],
            io: [None; MAX_REGIONS],
            dma: [None; MAX_REGIONS],
            irq: None,
        }
    }

    /// Store an MMIO window in `index`.
    ///
    /// Fails with `AlreadyExists` if the slot is occupied or the window
    /// overlaps another one, and with `InvalidArgument` on a zero-length or
    /// overflowing window.
    pub fn set_mmio(&mut self, index: usize, region: MmioRegion) -> KernelResult<()> {
        if region.len == 0 || region.phys.get().checked_add(region.len).is_none() {
            return Err(KernelError::InvalidArgument);
        }
        for existing in self.mmio.iter().flatten() {
            if existing.overlaps(region) {
                return Err(KernelError::Busy);
            }
        }
        let slot = self
            .mmio
            .get_mut(index)
            .ok_or(KernelError::InvalidArgument)?;
        if slot.is_some() {
            return Err(KernelError::AlreadyExists);
        }
        *slot = Some(region);
        Ok(())
    }

    pub fn mmio(&self, index: usize) -> Option<MmioRegion> {
        self.mmio.get(index).copied().flatten()
    }

    /// Store an I/O port window in `index`.
    pub fn set_io(&mut self, index: usize, region: IoRegion) -> KernelResult<()> {
        if region.len == 0 || region.end() > u16::MAX as u32 + 1 {
            return Err(KernelError::InvalidArgument);
        }
        for existing in self.io.iter().flatten() {
            if existing.overlaps(region) {
                return Err(KernelError::Busy);
            }
        }
        let slot = self.io.get_mut(index).ok_or(KernelError::InvalidArgument)?;
        if slot.is_some() {
            return Err(KernelError::AlreadyExists);
        }
        *slot = Some(region);
        Ok(())
    }

    pub fn io(&self, index: usize) -> Option<IoRegion> {
        self.io.get(index).copied().flatten()
    }

    /// Store a DMA window in `index`.
    pub fn set_dma(&mut self, index: usize, region: DmaRegion) -> KernelResult<()> {
        if region.len == 0 || region.start().get().checked_add(region.len).is_none() {
            return Err(KernelError::InvalidArgument);
        }
        let slot = self
            .dma
            .get_mut(index)
            .ok_or(KernelError::InvalidArgument)?;
        if slot.is_some() {
            return Err(KernelError::AlreadyExists);
        }
        *slot = Some(region);
        Ok(())
    }

    pub fn dma(&self, index: usize) -> Option<DmaRegion> {
        self.dma.get(index).copied().flatten()
    }

    pub fn set_irq(&mut self, irq: IrqNumber) {
        self.irq = Some(irq);
    }

    pub fn irq(&self) -> Option<IrqNumber> {
        self.irq
    }
}

impl Default for DeviceResources {
    fn default() -> Self {
        Self::new()
    }
}

/// A device discovered on a bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    id: DeviceId,
    class: Class,
    resources: DeviceResources,
}

impl Device {
    pub const fn new(id: DeviceId, class: Class) -> Self {
        Self {
            id,
            class,
            resources: DeviceResources::new(),
        }
    }

    pub const fn id(&self) -> DeviceId {
        self.id
    }

    pub const fn class(&self) -> Class {
        self.class
    }

    pub const fn resources(&self) -> &DeviceResources {
        &self.resources
    }

    pub fn resources_mut(&mut self) -> &mut DeviceResources {
        &mut self.resources
    }
}

/// Driver contract.
///
/// `probe` must not assume a global ordering and must release every resource
/// it acquires when it fails or when `remove` is called.
pub trait Driver {
    fn name(&self) -> &'static str;

    /// Logical class implemented by this driver.
    fn class(&self) -> Class;

    /// Static identity table. The default [`Driver::matches`] uses it.
    fn id_table(&self) -> &'static [DeviceId] {
        &[]
    }

    /// Match predicate, exact by default. Override for wildcard matching.
    fn matches(&self, device: &Device) -> bool {
        self.id_table().iter().any(|id| id.matches(&device.id()))
    }

    fn probe(&mut self, device: &mut Device) -> KernelResult<()>;

    /// Release resources. Default is a no-op for stateless drivers.
    fn remove(&mut self, device: &mut Device) -> KernelResult<()> {
        let _ = device;
        Ok(())
    }

    fn suspend(&mut self, device: &Device) -> KernelResult<()> {
        let _ = device;
        Err(KernelError::NotSupported)
    }

    fn resume(&mut self, device: &Device) -> KernelResult<()> {
        let _ = device;
        Err(KernelError::NotSupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_ids_match_exactly() {
        let a = DeviceId::new(Bus::Pci, 0x8086, 0x1234, 0x0001_0800);
        let b = DeviceId::new(Bus::Pci, 0x8086, 0x1234, 0x0001_0800);
        let c = DeviceId::new(Bus::Pci, 0x8086, 0x1235, 0x0001_0800);
        assert!(a.matches(&b));
        assert!(!a.matches(&c));
        assert_eq!(Bus::Pci.as_str(), "pci");
        assert_eq!(Class::Network.as_str(), "net");
    }

    #[test]
    fn resources_reject_overlap_and_reuse() {
        let mut device = Device::new(DeviceId::new(Bus::Pci, 1, 2, 0), Class::Block);
        let resources = device.resources_mut();
        resources
            .set_mmio(0, MmioRegion::new(PhysAddr::new(0x1000), 0x1000))
            .unwrap();
        assert_eq!(
            resources.set_mmio(0, MmioRegion::new(PhysAddr::new(0x8000), 0x1000)),
            Err(KernelError::AlreadyExists)
        );
        assert_eq!(
            resources.set_mmio(1, MmioRegion::new(PhysAddr::new(0x1800), 0x1000)),
            Err(KernelError::Busy)
        );
        resources.set_irq(IrqNumber::new(32));
        assert_eq!(resources.irq().map(IrqNumber::get), Some(32));
    }
}
