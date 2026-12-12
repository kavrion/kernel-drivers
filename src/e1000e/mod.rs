//! Intel 82574L (`e1000e`) Ethernet controller, host-testable and polled.
//!
//! [`E1000e`] resets the MAC, reads the station address from RAL0/RAH0,
//! programs one legacy RX ring and one legacy TX ring and exposes
//! [`E1000e::transmit`], [`E1000e::receive`] and [`E1000e::service`]. It never
//! performs `unsafe` itself: registers go through
//! [`kernel_core::mmio::MmioAccess`] and DMA through [`Dma`], so the kernel can
//! plug in `MmioRegion`/`DmaBuffer` and host tests can plug in mocks.
//!
//! This crate does not depend on `kernel-net`; the `NetDevice` adapter lives in
//! `kernel` and converts `[u8; 6]` to `MacAddr`. The kernel must enable PCI
//! memory space and bus master in the command register before init, because
//! QEMU drops RX traffic until bus mastering is on.
//!
//! Scope: 82574L-style legacy descriptors, polling only. No MSI-X, advanced or
//! packet-split descriptors, EEPROM writes, VLAN, checksum offload, long
//! packets or multiple queues.
//!
//! QEMU smoke setup:
//!
//! ```text
//! -netdev user,id=n0 -device e1000e,netdev=n0
//! ```

mod device;
mod dma;
mod error;
mod rings;

/// Register offsets and bit definitions for the 82574L.
pub mod regs;

pub use device::{
    DEFAULT_RESET_POLL_LIMIT, DMA_ALIGNMENT, DMA_BYTES, DMA_FRAMES, E1000e, E1000eStats,
    InitOptions, MAX_FRAME_BYTES, MIN_BAR_BYTES, MTU, RX_BUFFER_BYTES, RX_RING_ENTRIES,
    ServiceReport, TX_BUFFER_BYTES, TX_QUEUE_CAPACITY, TX_RING_ENTRIES,
};
pub use dma::Dma;
pub use error::E1000eError;
pub use rings::{
    RX_DESC_SIZE, RxDescriptor, TX_DESC_SIZE, TxDescriptor, rx_error, rx_status, tx_cmd, tx_status,
};

/// PCI identity of the 82574L family.
pub mod pci_ids {
    /// Intel vendor ID.
    pub const VENDOR_INTEL: u16 = 0x8086;
    /// 82574L Gigabit Ethernet Controller (the QEMU `e1000e` device).
    pub const DEVICE_82574L: u16 = 0x10d3;
    /// 82574LA variant.
    pub const DEVICE_82574LA: u16 = 0x10f6;
    /// 82583V variant.
    pub const DEVICE_82583V: u16 = 0x150c;
    /// Base class: network controller.
    pub const CLASS_NETWORK: u8 = 0x02;
    /// Subclass: Ethernet controller.
    pub const SUBCLASS_ETHERNET: u8 = 0x00;
    /// Programming interface.
    pub const PROG_IF: u8 = 0x00;
    /// Class code as stored in the upper 24 bits of config dword `0x08`.
    pub const CLASS_CODE: u32 = 0x0002_0000;
    /// BAR0 holds the register window.
    pub const BAR: u8 = 0;

    /// Device IDs accepted by this driver.
    pub const SUPPORTED_DEVICES: [u16; 3] = [DEVICE_82574L, DEVICE_82574LA, DEVICE_82583V];

    /// Whether `vendor:device` is an 82574L-family controller.
    pub const fn is_supported(vendor: u16, device: u16) -> bool {
        vendor == VENDOR_INTEL && matches!(device, DEVICE_82574L | DEVICE_82574LA | DEVICE_82583V)
    }
}
