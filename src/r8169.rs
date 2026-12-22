//! Realtek RTL8168/8111 (`r8169`) Ethernet controller, polled core.
//!
//! [`R8169`] resets the MAC, reads the station address from IDR0/IDR4,
//! programs one 16-entry TX ring and one 16-entry RX ring of 16-byte
//! descriptors with 2 KiB buffers inside a contiguous DMA window, and exposes
//! [`R8169::transmit`], [`R8169::receive`] and [`R8169::service`]. Registers
//! go through [`kernel_core::mmio::MmioAccess`] and DMA through [`Dma`], so it
//! is host-testable and the kernel only supplies the MMIO/DMA resources and a
//! `NetDevice` adapter.
//!
//! Scope: polling only, no MSI/MSI-X, no PHY/EEPROM link negotiation (link is
//! reported up after a successful init), no checksum offload, VLAN, jumbo
//! frames, WOL or multiple queues. The RTL8125 2.5GbE family uses the same
//! descriptor layout but requires additional PCIe/register setup; it is
//! detected by [`pci_ids`] but this minimal core covers the 8168/8111 path.
//! QEMU has no r8169 model, so validation is by host mock tests.

use kernel_core::mem::PhysAddr;
use kernel_core::mmio::MmioAccess;
use kernel_core::{KernelError, KernelResult};

/// PCI identity and register offsets.
pub mod pci_ids {
    pub const VENDOR_REALTEK: u16 = 0x10ec;
    pub const DEVICE_RTL8168: u16 = 0x8168;
    pub const DEVICE_RTL8111: u16 = 0x8169;
    pub const DEVICE_RTL8167: u16 = 0x8167;
    pub const DEVICE_RTL8161: u16 = 0x8161;
    pub const DEVICE_RTL8162: u16 = 0x8162;
    pub const DEVICE_RTL8136: u16 = 0x8136;
    pub const DEVICE_RTL8125: u16 = 0x8125;
    pub const SUPPORTED_DEVICES: [u16; 7] = [
        DEVICE_RTL8168,
        DEVICE_RTL8111,
        DEVICE_RTL8167,
        DEVICE_RTL8161,
        DEVICE_RTL8162,
        DEVICE_RTL8136,
        DEVICE_RTL8125,
    ];

    pub const fn is_supported(vendor: u16, device: u16) -> bool {
        vendor == VENDOR_REALTEK && {
            let mut index = 0;
            while index < SUPPORTED_DEVICES.len() {
                if SUPPORTED_DEVICES[index] == device {
                    return true;
                }
                index += 1;
            }
            false
        }
    }
}

/// Register offsets (BAR2 on 8168/8111, BAR0 on some 8168 variants; the caller
/// passes the decoded register window).
pub mod regs {
    pub const IDR0: usize = 0x00;
    pub const IDR4: usize = 0x04;
    pub const TNPDS: usize = 0x20;
    pub const TNPDS_HIGH: usize = 0x24;
    pub const CHIP_CMD: usize = 0x37;
    pub const TX_POLL: usize = 0x38;
    pub const INTR_MASK: usize = 0x3c;
    pub const INTR_STATUS: usize = 0x3e;
    pub const TX_CONFIG: usize = 0x40;
    pub const RX_CONFIG: usize = 0x44;
    pub const CFG9346: usize = 0x50;
    pub const CONFIG1: usize = 0x52;
    pub const RX_MAX_SIZE: usize = 0xda;
    pub const RNPDL: usize = 0xe4;
    pub const RNPDS: usize = 0xe8;
}

/// Register bits.
pub mod bits {
    pub const CHIP_CMD_RESET: u8 = 1 << 4;
    pub const CHIP_CMD_TX_ENABLE: u8 = 1 << 2;
    pub const CHIP_CMD_RX_ENABLE: u8 = 1 << 3;
    pub const CFG9346_UNLOCK: u8 = 0xc0;
    pub const CFG9346_LOCK: u8 = 0x00;
    pub const DESC_OWN: u32 = 1 << 31;
    pub const DESC_EOR: u32 = 1 << 30;
    pub const DESC_FS: u32 = 1 << 29;
    pub const DESC_LS: u32 = 1 << 28;
    pub const TX_POLL_NPQ: u8 = 0x40;
    pub const RX_CONFIG_ACCEPT: u32 = (1 << 1) | (1 << 2) | (1 << 3);
    pub const TX_CONFIG_NORMAL: u32 = 0x0300_0000;
}

/// Ring geometry and DMA layout constants.
pub const RX_RING_ENTRIES: usize = 16;
/// TX ring entries.
pub const TX_RING_ENTRIES: usize = 16;
/// Descriptor size.
pub const DESC_SIZE: usize = 16;
/// Per-packet buffer size.
pub const BUFFER_SIZE: usize = 2048;
/// Maximum Ethernet frame accepted/stored.
pub const MAX_FRAME_BYTES: usize = 1518;
/// Minimum Ethernet frame.
pub const MIN_FRAME_BYTES: usize = 14;
/// RX descriptor offset inside the DMA window.
pub const RX_DESC_OFFSET: usize = 0x0000;
/// TX descriptor offset inside the DMA window.
pub const TX_DESC_OFFSET: usize = RX_DESC_OFFSET + RX_RING_ENTRIES * DESC_SIZE;
/// RX buffer offset inside the DMA window.
pub const RX_BUFFER_OFFSET: usize = 0x0200;
/// TX buffer offset inside the DMA window.
pub const TX_BUFFER_OFFSET: usize = RX_BUFFER_OFFSET + RX_RING_ENTRIES * BUFFER_SIZE;
/// Total DMA bytes required.
pub const DMA_BYTES: usize = TX_BUFFER_OFFSET + TX_RING_ENTRIES * BUFFER_SIZE;
/// Required contiguous frames.
pub const DMA_FRAMES: usize = DMA_BYTES.div_ceil(kernel_core::mem::PAGE_SIZE);
/// Minimum register window size.
pub const MIN_BAR_BYTES: u64 = 0x100;
/// Default reset poll budget.
pub const RESET_POLL_LIMIT: u32 = 1_000_000;

/// DMA contract for the NIC.
pub trait Dma {
    fn phys(&self) -> PhysAddr;
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn read(&self, offset: usize, out: &mut [u8]) -> KernelResult<()>;
    fn write(&mut self, offset: usize, data: &[u8]) -> KernelResult<()>;
}

impl Dma for kernel_core::dma::DmaBuffer {
    fn phys(&self) -> PhysAddr {
        kernel_core::dma::DmaBuffer::phys(self)
    }
    fn len(&self) -> usize {
        kernel_core::dma::DmaBuffer::len(self)
    }
    fn read(&self, offset: usize, out: &mut [u8]) -> KernelResult<()> {
        self.copy_out(offset, out).ok_or(KernelError::Corrupted)
    }
    fn write(&mut self, offset: usize, data: &[u8]) -> KernelResult<()> {
        self.copy_in(offset, data).ok_or(KernelError::Corrupted)
    }
}

/// Typed r8169 errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum R8169Error {
    Timeout,
    InvalidArgument,
    QueueFull,
    Corrupted,
    Kernel(KernelError),
}

impl From<KernelError> for R8169Error {
    fn from(error: KernelError) -> Self {
        Self::Kernel(error)
    }
}

impl From<R8169Error> for KernelError {
    fn from(error: R8169Error) -> Self {
        match error {
            R8169Error::Timeout => KernelError::Timeout,
            R8169Error::InvalidArgument => KernelError::InvalidArgument,
            R8169Error::QueueFull => KernelError::Busy,
            R8169Error::Corrupted => KernelError::Corrupted,
            R8169Error::Kernel(error) => error,
        }
    }
}

/// Statistics for the minimal controller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct R8169Stats {
    pub tx_packets: u64,
    pub rx_packets: u64,
    pub tx_errors: u64,
    pub rx_errors: u64,
}

/// Polled RTL8168/8111 controller.
pub struct R8169<A: MmioAccess, D: Dma> {
    regs: A,
    dma: D,
    mac: [u8; 6],
    tx_next: usize,
    tx_pending: usize,
    rx_next: usize,
    stats: R8169Stats,
    link_up: bool,
    reset_limit: u32,
}

impl<A: MmioAccess, D: Dma> R8169<A, D> {
    /// Initialize the controller over mapped registers and DMA memory.
    pub fn init(regs: A, dma: D) -> Result<Self, R8169Error> {
        if regs.len() < MIN_BAR_BYTES {
            return Err(R8169Error::InvalidArgument);
        }
        if dma.len() < DMA_BYTES {
            return Err(R8169Error::InvalidArgument);
        }
        let phys = dma.phys().get();
        if phys == 0 || !phys.is_multiple_of(16) {
            return Err(R8169Error::InvalidArgument);
        }
        let mut nic = Self {
            regs,
            dma,
            mac: [0; 6],
            tx_next: 0,
            tx_pending: 0,
            rx_next: 0,
            stats: R8169Stats::default(),
            link_up: false,
            reset_limit: RESET_POLL_LIMIT,
        };
        nic.reset()?;
        nic.read_mac()?;
        nic.program_rings()?;
        nic.start()?;
        Ok(nic)
    }

    /// Override the reset poll budget (tests).
    pub const fn with_reset_limit(mut self, limit: u32) -> Self {
        self.reset_limit = limit;
        self
    }

    /// Station MAC address.
    pub const fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// Link state (reported up after a successful init; PHY polling is out of
    /// scope for this minimal core).
    pub const fn link_up(&self) -> bool {
        self.link_up
    }

    /// Transmit queue occupancy.
    pub const fn pending_tx(&self) -> usize {
        self.tx_pending
    }

    /// Statistics counters.
    pub const fn stats(&self) -> R8169Stats {
        self.stats
    }

    /// Borrow the register window.
    pub const fn regs(&self) -> &A {
        &self.regs
    }

    fn reset(&mut self) -> Result<(), R8169Error> {
        self.regs.write_u8(regs::CHIP_CMD, bits::CHIP_CMD_RESET)?;
        let mut cleared = false;
        for _ in 0..self.reset_limit {
            if self.regs.read_u8(regs::CHIP_CMD)? & bits::CHIP_CMD_RESET == 0 {
                cleared = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !cleared {
            return Err(R8169Error::Timeout);
        }
        self.regs.write_u8(regs::CHIP_CMD, 0)?;
        self.regs.write_u16(regs::INTR_STATUS, 0xffff)?;
        self.regs.write_u16(regs::INTR_MASK, 0)?;
        Ok(())
    }

    fn read_mac(&mut self) -> Result<(), R8169Error> {
        let low = self.regs.read_u32(regs::IDR0)?;
        let high = self.regs.read_u32(regs::IDR4)?;
        let low_bytes = low.to_le_bytes();
        let high_bytes = high.to_le_bytes();
        self.mac = [
            low_bytes[0],
            low_bytes[1],
            low_bytes[2],
            low_bytes[3],
            high_bytes[0],
            high_bytes[1],
        ];
        if self.mac == [0; 6] || self.mac == [0xff; 6] {
            return Err(R8169Error::Corrupted);
        }
        Ok(())
    }

    fn write_descriptor(
        &mut self,
        base: usize,
        index: usize,
        opts1: u32,
        opts2: u32,
        buffer_phys: u64,
    ) -> Result<(), R8169Error> {
        let mut descriptor = [0u8; DESC_SIZE];
        descriptor[0..4].copy_from_slice(&opts1.to_le_bytes());
        descriptor[4..8].copy_from_slice(&opts2.to_le_bytes());
        descriptor[8..12].copy_from_slice(&(buffer_phys as u32).to_le_bytes());
        descriptor[12..16].copy_from_slice(&((buffer_phys >> 32) as u32).to_le_bytes());
        self.dma
            .write(base + index * DESC_SIZE, &descriptor)
            .map_err(R8169Error::Kernel)
    }

    fn read_descriptor(&self, base: usize, index: usize) -> Result<[u32; 4], R8169Error> {
        let mut bytes = [0u8; DESC_SIZE];
        self.dma
            .read(base + index * DESC_SIZE, &mut bytes)
            .map_err(R8169Error::Kernel)?;
        let word = |offset: usize| -> u32 {
            u32::from_le_bytes([
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ])
        };
        Ok([word(0), word(4), word(8), word(12)])
    }

    fn program_rings(&mut self) -> Result<(), R8169Error> {
        let phys = self.dma.phys().get();
        // Clear descriptor rings.
        let zeros = [0u8; 256];
        for offset in [RX_DESC_OFFSET, TX_DESC_OFFSET] {
            self.dma
                .write(offset, &zeros[..RX_RING_ENTRIES * DESC_SIZE])
                .map_err(R8169Error::Kernel)?;
        }
        for index in 0..RX_RING_ENTRIES {
            let opts1 = bits::DESC_OWN
                | if index + 1 == RX_RING_ENTRIES {
                    bits::DESC_EOR
                } else {
                    0
                };
            let buffer = phys + (RX_BUFFER_OFFSET + index * BUFFER_SIZE) as u64;
            self.write_descriptor(RX_DESC_OFFSET, index, opts1, 0, buffer)?;
        }
        self.regs.write_u8(regs::CFG9346, bits::CFG9346_UNLOCK)?;
        let tx_desc = phys + TX_DESC_OFFSET as u64;
        let rx_desc = phys + RX_DESC_OFFSET as u64;
        self.regs.write_u32(regs::TNPDS, tx_desc as u32)?;
        self.regs
            .write_u32(regs::TNPDS_HIGH, (tx_desc >> 32) as u32)?;
        self.regs.write_u32(regs::RNPDL, rx_desc as u32)?;
        self.regs.write_u32(regs::RNPDS, (rx_desc >> 32) as u32)?;
        self.regs.write_u16(regs::RX_MAX_SIZE, BUFFER_SIZE as u16)?;
        self.regs
            .write_u32(regs::RX_CONFIG, bits::RX_CONFIG_ACCEPT)?;
        self.regs
            .write_u32(regs::TX_CONFIG, bits::TX_CONFIG_NORMAL)?;
        self.regs.write_u8(regs::CFG9346, bits::CFG9346_LOCK)?;
        self.tx_next = 0;
        self.tx_pending = 0;
        self.rx_next = 0;
        Ok(())
    }

    fn start(&mut self) -> Result<(), R8169Error> {
        self.regs.write_u16(regs::INTR_MASK, 0)?;
        self.regs.write_u16(regs::INTR_STATUS, 0xffff)?;
        self.regs.write_u8(
            regs::CHIP_CMD,
            bits::CHIP_CMD_TX_ENABLE | bits::CHIP_CMD_RX_ENABLE,
        )?;
        self.link_up = true;
        Ok(())
    }

    /// Queue one Ethernet frame for transmission.
    pub fn transmit(&mut self, frame: &[u8]) -> Result<(), R8169Error> {
        if frame.len() < MIN_FRAME_BYTES || frame.len() > MAX_FRAME_BYTES {
            return Err(R8169Error::InvalidArgument);
        }
        self.service()?;
        if self.tx_pending >= TX_RING_ENTRIES {
            self.stats.tx_errors = self.stats.tx_errors.saturating_add(1);
            return Err(R8169Error::QueueFull);
        }
        let index = self.tx_next;
        let descriptor = self.read_descriptor(TX_DESC_OFFSET, index)?;
        if descriptor[0] & bits::DESC_OWN != 0 {
            self.stats.tx_errors = self.stats.tx_errors.saturating_add(1);
            return Err(R8169Error::QueueFull);
        }
        let buffer_offset = TX_BUFFER_OFFSET + index * BUFFER_SIZE;
        self.dma
            .write(buffer_offset, frame)
            .map_err(R8169Error::Kernel)?;
        let phys = self.dma.phys().get() + buffer_offset as u64;
        let opts1 = bits::DESC_OWN
            | bits::DESC_FS
            | bits::DESC_LS
            | if index + 1 == TX_RING_ENTRIES {
                bits::DESC_EOR
            } else {
                0
            }
            | (frame.len() as u32 & 0xffff);
        self.write_descriptor(TX_DESC_OFFSET, index, opts1, 0, phys)?;
        self.tx_next = (index + 1) % TX_RING_ENTRIES;
        self.tx_pending += 1;
        self.regs.write_u8(regs::TX_POLL, bits::TX_POLL_NPQ)?;
        Ok(())
    }

    /// Reclaim completed TX descriptors.
    pub fn service(&mut self) -> Result<(), R8169Error> {
        let mut completed = 0usize;
        while completed < self.tx_pending {
            let index = (self.tx_next + TX_RING_ENTRIES - self.tx_pending + TX_RING_ENTRIES)
                % TX_RING_ENTRIES;
            let descriptor = self.read_descriptor(TX_DESC_OFFSET, index)?;
            if descriptor[0] & bits::DESC_OWN != 0 {
                break;
            }
            self.tx_pending -= 1;
            self.stats.tx_packets = self.stats.tx_packets.saturating_add(1);
            completed += 1;
        }
        Ok(())
    }

    /// Poll one received frame from the RX ring.
    pub fn receive(&mut self, out: &mut [u8]) -> Result<Option<usize>, R8169Error> {
        if out.len() < MIN_FRAME_BYTES {
            return Err(R8169Error::InvalidArgument);
        }
        let index = self.rx_next;
        let descriptor = self.read_descriptor(RX_DESC_OFFSET, index)?;
        if descriptor[0] & bits::DESC_OWN != 0 {
            return Ok(None);
        }
        let length = (descriptor[0] & 0x1fff) as usize;
        if !(MIN_FRAME_BYTES..=BUFFER_SIZE).contains(&length) {
            self.stats.rx_errors = self.stats.rx_errors.saturating_add(1);
            return Err(R8169Error::Corrupted);
        }
        let copy_len = length.min(out.len());
        let buffer_offset = RX_BUFFER_OFFSET + index * BUFFER_SIZE;
        self.dma
            .read(buffer_offset, &mut out[..copy_len])
            .map_err(R8169Error::Kernel)?;
        let phys = self.dma.phys().get() + buffer_offset as u64;
        let opts1 = bits::DESC_OWN
            | if index + 1 == RX_RING_ENTRIES {
                bits::DESC_EOR
            } else {
                0
            };
        self.write_descriptor(RX_DESC_OFFSET, index, opts1, 0, phys)?;
        self.rx_next = (index + 1) % RX_RING_ENTRIES;
        self.stats.rx_packets = self.stats.rx_packets.saturating_add(1);
        Ok(Some(copy_len))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;
    use std::rc::Rc;

    struct MockDma {
        phys: u64,
        data: Rc<RefCell<Vec<u8>>>,
    }

    impl Dma for MockDma {
        fn phys(&self) -> PhysAddr {
            PhysAddr::new(self.phys)
        }
        fn len(&self) -> usize {
            self.data.borrow().len()
        }
        fn read(&self, offset: usize, out: &mut [u8]) -> KernelResult<()> {
            let data = self.data.borrow();
            out.copy_from_slice(
                data.get(offset..offset + out.len())
                    .ok_or(KernelError::InvalidArgument)?,
            );
            Ok(())
        }
        fn write(&mut self, offset: usize, data: &[u8]) -> KernelResult<()> {
            let mut buffer = self.data.borrow_mut();
            buffer
                .get_mut(offset..offset + data.len())
                .ok_or(KernelError::InvalidArgument)?
                .copy_from_slice(data);
            Ok(())
        }
    }

    struct MockRegs {
        bytes: Vec<u8>,
        stuck_reset: bool,
        tx_polls: usize,
    }

    impl MockRegs {
        fn new(_data: Rc<RefCell<Vec<u8>>>) -> Self {
            let mut regs = Self {
                bytes: vec![0u8; MIN_BAR_BYTES as usize],
                stuck_reset: false,
                tx_polls: 0,
            };
            regs.write_raw_u32(regs::IDR0, u32::from_le_bytes([0x02, 0x11, 0x22, 0x33]));
            regs.write_raw_u32(regs::IDR4, u32::from_le_bytes([0x44, 0x55, 0, 0]));
            regs
        }

        fn write_raw_u32(&mut self, offset: usize, value: u32) {
            self.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }

        fn raw_u16(&self, offset: usize) -> u16 {
            u16::from_le_bytes([self.bytes[offset], self.bytes[offset + 1]])
        }

        fn raw_u32(&self, offset: usize) -> u32 {
            u32::from_le_bytes([
                self.bytes[offset],
                self.bytes[offset + 1],
                self.bytes[offset + 2],
                self.bytes[offset + 3],
            ])
        }
    }

    impl MmioAccess for MockRegs {
        fn len(&self) -> u64 {
            self.bytes.len() as u64
        }
        fn read_u8(&self, offset: usize) -> KernelResult<u8> {
            if offset == regs::CHIP_CMD
                && self.bytes[offset] & bits::CHIP_CMD_RESET != 0
                && self.stuck_reset
            {
                return Ok(self.bytes[offset]);
            }
            self.bytes
                .get(offset)
                .copied()
                .ok_or(KernelError::InvalidArgument)
        }
        fn read_u16(&self, offset: usize) -> KernelResult<u16> {
            if offset + 2 > self.bytes.len() || !offset.is_multiple_of(2) {
                return Err(KernelError::InvalidArgument);
            }
            Ok(self.raw_u16(offset))
        }
        fn read_u32(&self, offset: usize) -> KernelResult<u32> {
            if offset + 4 > self.bytes.len() || !offset.is_multiple_of(4) {
                return Err(KernelError::InvalidArgument);
            }
            Ok(self.raw_u32(offset))
        }
        fn read_u64(&self, offset: usize) -> KernelResult<u64> {
            Ok(u64::from(self.read_u32(offset)?) | (u64::from(self.read_u32(offset + 4)?) << 32))
        }
        fn read_slice(&self, _: usize, _: &mut [u8]) -> KernelResult<()> {
            Err(KernelError::NotSupported)
        }
        fn write_u8(&mut self, offset: usize, value: u8) -> KernelResult<()> {
            if offset >= self.bytes.len() {
                return Err(KernelError::InvalidArgument);
            }
            if offset == regs::CHIP_CMD && value & bits::CHIP_CMD_RESET != 0 && !self.stuck_reset {
                // Emulate immediate self-clearing reset bit.
                self.bytes[offset] = value & !bits::CHIP_CMD_RESET;
                return Ok(());
            }
            if offset == regs::TX_POLL {
                self.tx_polls += 1;
            }
            self.bytes[offset] = value;
            Ok(())
        }
        fn write_u16(&mut self, offset: usize, value: u16) -> KernelResult<()> {
            if offset + 2 > self.bytes.len() || !offset.is_multiple_of(2) {
                return Err(KernelError::InvalidArgument);
            }
            self.bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
            Ok(())
        }
        fn write_u32(&mut self, offset: usize, value: u32) -> KernelResult<()> {
            if offset + 4 > self.bytes.len() || !offset.is_multiple_of(4) {
                return Err(KernelError::InvalidArgument);
            }
            self.write_raw_u32(offset, value);
            Ok(())
        }
        fn write_u64(&mut self, offset: usize, value: u64) -> KernelResult<()> {
            self.write_u32(offset, value as u32)?;
            self.write_u32(offset + 4, (value >> 32) as u32)
        }
        fn write_slice(&mut self, _: usize, _: &[u8]) -> KernelResult<()> {
            Err(KernelError::NotSupported)
        }
    }

    fn fixture() -> (Rc<RefCell<Vec<u8>>>, R8169<MockRegs, MockDma>) {
        let data = Rc::new(RefCell::new(vec![0u8; DMA_FRAMES * 4096]));
        let regs = MockRegs::new(data.clone());
        let dma = MockDma {
            phys: 0x400000,
            data: data.clone(),
        };
        let nic = R8169::init(regs, dma).unwrap();
        (data, nic)
    }

    #[test]
    fn initializes_mac_rings_and_engine() {
        let (data, nic) = fixture();
        assert_eq!(nic.mac(), [0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);
        assert!(nic.link_up());
        assert_eq!(nic.pending_tx(), 0);
        assert_eq!(
            nic.regs().read_u8(regs::CHIP_CMD).unwrap()
                & (bits::CHIP_CMD_TX_ENABLE | bits::CHIP_CMD_RX_ENABLE),
            bits::CHIP_CMD_TX_ENABLE | bits::CHIP_CMD_RX_ENABLE
        );
        assert_eq!(nic.regs().raw_u16(regs::INTR_MASK), 0);
        let phys = 0x0040_0000u64;
        assert_eq!(
            u64::from(nic.regs().raw_u32(regs::TNPDS))
                | (u64::from(nic.regs().raw_u32(regs::TNPDS_HIGH)) << 32),
            phys + TX_DESC_OFFSET as u64
        );
        assert_eq!(
            u64::from(nic.regs().raw_u32(regs::RNPDL))
                | (u64::from(nic.regs().raw_u32(regs::RNPDS)) << 32),
            phys + RX_DESC_OFFSET as u64
        );
        // Every RX descriptor owns its 2 KiB buffer, last one has EOR.
        let buffer = data.borrow();
        for index in 0..RX_RING_ENTRIES {
            let base = RX_DESC_OFFSET + index * DESC_SIZE;
            let opts1 = u32::from_le_bytes(buffer[base..base + 4].try_into().unwrap());
            assert_ne!(opts1 & bits::DESC_OWN, 0);
            assert_eq!(opts1 & bits::DESC_EOR != 0, index + 1 == RX_RING_ENTRIES);
            let addr = u64::from(u32::from_le_bytes(
                buffer[base + 8..base + 12].try_into().unwrap(),
            )) | (u64::from(u32::from_le_bytes(
                buffer[base + 12..base + 16].try_into().unwrap(),
            )) << 32);
            assert_eq!(addr, phys + (RX_BUFFER_OFFSET + index * BUFFER_SIZE) as u64);
        }
    }

    #[test]
    fn transmits_frames_and_reclaims_descriptors() {
        let (data, mut nic) = fixture();
        let frame = [0xaau8; 60];
        nic.transmit(&frame).unwrap();
        assert_eq!(nic.pending_tx(), 1);
        let buffer = data.borrow();
        let desc = TX_DESC_OFFSET;
        let opts1 = u32::from_le_bytes(buffer[desc..desc + 4].try_into().unwrap());
        assert_ne!(opts1 & bits::DESC_OWN, 0);
        assert_ne!(opts1 & bits::DESC_FS, 0);
        assert_ne!(opts1 & bits::DESC_LS, 0);
        assert_eq!(opts1 & 0xffff, 60);
        assert_eq!(buffer[TX_BUFFER_OFFSET..TX_BUFFER_OFFSET + 60], frame);
        drop(buffer);
        // Simulate the device clearing OWN, then reclaim through service().
        {
            let mut buffer = data.borrow_mut();
            let desc = TX_DESC_OFFSET;
            let opts1 = u32::from_le_bytes(buffer[desc..desc + 4].try_into().unwrap());
            buffer[desc..desc + 4].copy_from_slice(&(opts1 & !bits::DESC_OWN).to_le_bytes());
        }
        nic.service().unwrap();
        assert_eq!(nic.pending_tx(), 0);
        assert_eq!(nic.stats().tx_packets, 1);
        assert!(nic.transmit(&[0u8; 13]).is_err());
    }

    #[test]
    fn receives_frames_and_rearms_descriptors() {
        let (data, mut nic) = fixture();
        {
            let mut buffer = data.borrow_mut();
            let desc = RX_DESC_OFFSET;
            let len = 64u32;
            let opts1 = len | bits::DESC_EOR; // OWN cleared -> packet ready
            buffer[desc..desc + 4].copy_from_slice(&opts1.to_le_bytes());
            for index in 0..len as usize {
                buffer[RX_BUFFER_OFFSET + index] = index as u8;
            }
        }
        let mut out = [0u8; MAX_FRAME_BYTES];
        let received = nic.receive(&mut out).unwrap().unwrap();
        assert_eq!(received, 64);
        assert_eq!(&out[..4], &[0, 1, 2, 3]);
        assert_eq!(nic.stats().rx_packets, 1);
        let data = data.borrow();
        let desc = RX_DESC_OFFSET;
        let opts1 = u32::from_le_bytes(data[desc..desc + 4].try_into().unwrap());
        assert_ne!(opts1 & bits::DESC_OWN, 0);
        drop(data);
        // Empty ring: descriptor still owned by hardware.
        assert_eq!(nic.receive(&mut out).unwrap(), None);
    }

    #[test]
    fn reset_timeout_and_mac_errors_are_reported() {
        let data = Rc::new(RefCell::new(vec![0u8; DMA_FRAMES * 4096]));
        let mut regs = MockRegs::new(data.clone());
        regs.stuck_reset = true;
        let dma = MockDma {
            phys: 0x400000,
            data: data.clone(),
        };
        let error = R8169::init(regs, dma).err().unwrap();
        assert!(matches!(error, R8169Error::Kernel(_)) || error == R8169Error::Timeout);

        let data = Rc::new(RefCell::new(vec![0u8; DMA_FRAMES * 4096]));
        let mut regs = MockRegs::new(data.clone());
        regs.write_raw_u32(regs::IDR0, 0);
        regs.write_raw_u32(regs::IDR4, 0);
        let dma = MockDma {
            phys: 0x400000,
            data,
        };
        assert_eq!(R8169::init(regs, dma).err(), Some(R8169Error::Corrupted));
    }

    #[test]
    fn rejects_invalid_dma_and_window() {
        let data = Rc::new(RefCell::new(vec![0u8; 1024]));
        let regs = MockRegs::new(data.clone());
        let dma = MockDma {
            phys: 0x400000,
            data,
        };
        assert_eq!(
            R8169::init(regs, dma).err(),
            Some(R8169Error::InvalidArgument)
        );
        // Real MmioRegion-backed DmaBuffer layout constants are consistent.
        assert_eq!(DMA_FRAMES, DMA_BYTES.div_ceil(4096));
        assert_eq!(TX_BUFFER_OFFSET + TX_RING_ENTRIES * BUFFER_SIZE, DMA_BYTES);
        assert!(pci_ids::is_supported(0x10ec, 0x8168));
        assert!(!pci_ids::is_supported(0x10ec, 0x8139));
    }
}
