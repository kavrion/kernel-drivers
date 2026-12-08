//! Legacy virtio PCI transport.
//!
//! Before virtio 1.0, devices exposed their control registers through a PCI
//! I/O BAR: feature bits, queue setup, status, ISR and the device-specific
//! configuration were accessed with port I/O. [`LegacyVirtioPci`] maps that
//! window over any [`PortIo`] backend, so host tests can drive it with a fake
//! port map and bare metal can use [`crate::driver::X86PortIo`].
//!
//! Only the legacy 32-bit feature page is modeled. Modern devices (for example
//! `0x1042` for virtio-blk) require the 64-bit capability-based interface and
//! are outside this transport.

use crate::driver::PortIo;

/// Legacy register offsets relative to the I/O BAR base.
pub mod legacy {
    /// Device feature bits (32-bit read).
    pub const DEVICE_FEATURES: u16 = 0x00;
    /// Driver feature bits (32-bit write).
    pub const DRIVER_FEATURES: u16 = 0x04;
    /// Selected queue PFN (32-bit write).
    pub const QUEUE_PFN: u16 = 0x08;
    /// Selected queue size (16-bit read).
    pub const QUEUE_SIZE: u16 = 0x0c;
    /// Queue selector (16-bit write).
    pub const QUEUE_SELECT: u16 = 0x0e;
    /// Queue notify (16-bit write).
    pub const QUEUE_NOTIFY: u16 = 0x10;
    /// Device status (8-bit read/write).
    pub const STATUS: u16 = 0x12;
    /// Interrupt status (8-bit read).
    pub const ISR: u16 = 0x13;
    /// Start of the device-specific configuration.
    pub const DEVICE_CONFIG: u16 = 0x14;
}

/// A legacy virtio PCI device bound to one I/O BAR.
///
/// Methods take `&mut self` because port I/O has side effects and must be
/// serialized. The I/O base should leave room for the device-specific config;
/// port arithmetic wraps inside the 16-bit port space.
pub struct LegacyVirtioPci<P: PortIo> {
    io_base: u16,
    io: P,
}

impl<P: PortIo> LegacyVirtioPci<P> {
    /// Build a transport over the I/O BAR at `io_base`.
    pub const fn new(io_base: u16, io: P) -> Self {
        Self { io_base, io }
    }

    /// I/O BAR base of this device.
    pub const fn io_base(&self) -> u16 {
        self.io_base
    }

    /// Borrow the underlying port backend.
    pub const fn io(&self) -> &P {
        &self.io
    }

    /// Mutably borrow the underlying port backend.
    pub const fn io_mut(&mut self) -> &mut P {
        &mut self.io
    }

    const fn port(&self, offset: u16) -> u16 {
        self.io_base.wrapping_add(offset)
    }

    /// Read the legacy 32-bit device feature page.
    pub fn device_features(&mut self) -> u32 {
        let port = self.port(legacy::DEVICE_FEATURES);
        self.io.inl(port)
    }

    /// Write the legacy 32-bit driver feature page.
    pub fn set_driver_features(&mut self, features: u32) {
        let port = self.port(legacy::DRIVER_FEATURES);
        self.io.outl(port, features);
    }

    /// Select `queue` and return its maximum size.
    pub fn queue_max_size(&mut self, queue: u16) -> u16 {
        let select = self.port(legacy::QUEUE_SELECT);
        self.io.outw(select, queue);
        let size = self.port(legacy::QUEUE_SIZE);
        self.io.inw(size)
    }

    /// Select `queue` and publish its page frame number.
    pub fn set_queue_pfn(&mut self, queue: u16, pfn: u32) {
        let select = self.port(legacy::QUEUE_SELECT);
        self.io.outw(select, queue);
        let pfn_port = self.port(legacy::QUEUE_PFN);
        self.io.outl(pfn_port, pfn);
    }

    /// Notify `queue` that new buffers are available.
    pub fn notify(&mut self, queue: u16) {
        let port = self.port(legacy::QUEUE_NOTIFY);
        self.io.outw(port, queue);
    }

    /// Read the device status byte.
    pub fn status(&mut self) -> u8 {
        let port = self.port(legacy::STATUS);
        self.io.inb(port)
    }

    /// Write the device status byte.
    pub fn set_status(&mut self, status: u8) {
        let port = self.port(legacy::STATUS);
        self.io.outb(port, status);
    }

    /// Read and clear the interrupt status byte.
    pub fn read_isr(&mut self) -> u8 {
        let port = self.port(legacy::ISR);
        self.io.inb(port)
    }

    /// Read one 32-bit device-configuration dword at `offset`.
    ///
    /// `offset` is relative to [`legacy::DEVICE_CONFIG`] and should be
    /// naturally aligned for the field being read.
    pub fn read_device_config_u32(&mut self, offset: u16) -> u32 {
        let port = self.port(legacy::DEVICE_CONFIG).wrapping_add(offset);
        self.io.inl(port)
    }

    /// Capacity in 512-byte sectors (`capacity` is a 64-bit little-endian
    /// field at device-config offset zero).
    pub fn read_capacity_sectors(&mut self) -> u64 {
        let low = self.read_device_config_u32(crate::virtio::blk::CAPACITY_LOW);
        let high = self.read_device_config_u32(crate::virtio::blk::CAPACITY_HIGH);
        (u64::from(high) << 32) | u64::from(low)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::virtio::{blk, status};
    use std::collections::BTreeMap;

    /// Port access recorded by [`MockPortIo`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Op {
        Inb(u16),
        Inw(u16),
        Inl(u16),
        Outb(u16, u8),
        Outw(u16, u16),
        Outl(u16, u32),
    }

    /// Byte-addressed fake port space that records every access.
    #[derive(Default)]
    struct MockPortIo {
        bytes: BTreeMap<u16, u8>,
        ops: Vec<Op>,
    }

    impl MockPortIo {
        fn poke(&mut self, port: u16, value: u32) {
            for (index, byte) in value.to_le_bytes().iter().enumerate() {
                self.bytes.insert(port.wrapping_add(index as u16), *byte);
            }
            self.ops.clear();
        }

        fn peek8(&self, port: u16) -> u8 {
            self.bytes.get(&port).copied().unwrap_or(0)
        }

        fn peek16(&self, port: u16) -> u16 {
            u16::from_le_bytes([self.peek8(port), self.peek8(port.wrapping_add(1))])
        }

        fn peek32(&self, port: u16) -> u32 {
            u32::from_le_bytes([
                self.peek8(port),
                self.peek8(port.wrapping_add(1)),
                self.peek8(port.wrapping_add(2)),
                self.peek8(port.wrapping_add(3)),
            ])
        }
    }

    impl PortIo for MockPortIo {
        fn inb(&mut self, port: u16) -> u8 {
            self.ops.push(Op::Inb(port));
            self.peek8(port)
        }

        fn inw(&mut self, port: u16) -> u16 {
            self.ops.push(Op::Inw(port));
            self.peek16(port)
        }

        fn inl(&mut self, port: u16) -> u32 {
            self.ops.push(Op::Inl(port));
            self.peek32(port)
        }

        fn outb(&mut self, port: u16, value: u8) {
            self.ops.push(Op::Outb(port, value));
            self.bytes.insert(port, value);
        }

        fn outw(&mut self, port: u16, value: u16) {
            self.ops.push(Op::Outw(port, value));
            for (index, byte) in value.to_le_bytes().iter().enumerate() {
                self.bytes.insert(port.wrapping_add(index as u16), *byte);
            }
        }

        fn outl(&mut self, port: u16, value: u32) {
            self.ops.push(Op::Outl(port, value));
            for (index, byte) in value.to_le_bytes().iter().enumerate() {
                self.bytes.insert(port.wrapping_add(index as u16), *byte);
            }
        }
    }

    #[test]
    fn legacy_offsets_and_block_ids_match_the_specification() {
        assert_eq!(legacy::DEVICE_FEATURES, 0x00);
        assert_eq!(legacy::DRIVER_FEATURES, 0x04);
        assert_eq!(legacy::QUEUE_PFN, 0x08);
        assert_eq!(legacy::QUEUE_SIZE, 0x0c);
        assert_eq!(legacy::QUEUE_SELECT, 0x0e);
        assert_eq!(legacy::QUEUE_NOTIFY, 0x10);
        assert_eq!(legacy::STATUS, 0x12);
        assert_eq!(legacy::ISR, 0x13);
        assert_eq!(legacy::DEVICE_CONFIG, 0x14);

        assert_eq!(blk::PCI_VENDOR_ID, 0x1af4);
        assert_eq!(blk::PCI_DEVICE_ID_LEGACY, 0x1001);
        assert_eq!(blk::PCI_DEVICE_ID_MODERN, 0x1042);
        assert_eq!(
            blk::PCI_SUBSYSTEM_ID,
            crate::virtio::device_type::BLOCK as u16
        );
    }

    #[test]
    fn features_use_the_legacy_dwords() {
        let mut io = MockPortIo::default();
        io.poke(0x1000, 0xdead_beef);
        let mut device = LegacyVirtioPci::new(0x1000, io);

        assert_eq!(device.io_base(), 0x1000);
        assert_eq!(device.device_features(), 0xdead_beef);

        device.set_driver_features(0x0000_0208);
        assert_eq!(device.io().peek32(0x1004), 0x0000_0208);
        assert_eq!(
            device.io().ops,
            vec![Op::Inl(0x1000), Op::Outl(0x1004, 0x0000_0208)]
        );
    }

    #[test]
    fn capacity_reads_low_then_high_device_config_dwords() {
        let mut io = MockPortIo::default();
        io.poke(0x1014, 0x1234_5678);
        io.poke(0x1018, 0x0000_0001);
        let mut device = LegacyVirtioPci::new(0x1000, io);

        assert_eq!(device.read_capacity_sectors(), 0x0000_0001_1234_5678);
        assert_eq!(device.io().ops, vec![Op::Inl(0x1014), Op::Inl(0x1018)]);
    }

    #[test]
    fn queue_select_is_programmed_before_size_and_pfn() {
        let mut io = MockPortIo::default();
        io.poke(0x100c, 0x0000_0100);
        let mut device = LegacyVirtioPci::new(0x1000, io);

        assert_eq!(device.queue_max_size(3), 0x0100);
        assert_eq!(device.io().ops, vec![Op::Outw(0x100e, 3), Op::Inw(0x100c)]);

        device.io_mut().ops.clear();
        device.set_queue_pfn(2, 0x0000_1234);
        assert_eq!(
            device.io().ops,
            vec![Op::Outw(0x100e, 2), Op::Outl(0x1008, 0x0000_1234)]
        );
        assert_eq!(device.io().peek32(0x1008), 0x0000_1234);
    }

    #[test]
    fn status_isr_and_notify_use_the_legacy_ports() {
        let mut io = MockPortIo::default();
        io.poke(0x1013, 0x01);
        let mut device = LegacyVirtioPci::new(0x1000, io);

        device.set_status(status::ACKNOWLEDGE | status::DRIVER);
        assert_eq!(device.status(), status::ACKNOWLEDGE | status::DRIVER);
        assert_eq!(device.read_isr(), 0x01);
        device.notify(5);

        assert_eq!(
            device.io().ops,
            vec![
                Op::Outb(0x1012, 0x03),
                Op::Inb(0x1012),
                Op::Inb(0x1013),
                Op::Outw(0x1010, 5),
            ]
        );
        assert_eq!(device.io().peek8(0x1010), 5);
    }

    #[test]
    fn io_base_changes_the_whole_register_window() {
        let mut io = MockPortIo::default();
        io.poke(0x2014, 0x0000_0020);
        io.poke(0x2018, 0x0000_0000);
        let mut device = LegacyVirtioPci::new(0x2000, io);

        assert_eq!(device.read_capacity_sectors(), 0x20);
        device.notify(1);
        assert_eq!(device.io().peek16(0x2010), 1);
        assert_eq!(legacy::DEVICE_CONFIG, 0x14);
    }
}
