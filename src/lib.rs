//! kernel-drivers: PCIe, virtio, NVMe, xHCI and ACPI.
//!
//! Layering: `kernel` composes this crate; `kernel-drivers` depends only on
//! `kernel-abi` and `kernel-core`. No `unsafe` is allowed here: MMIO, DMA and port
//! I/O live behind safe contracts in `kernel-core`/`arch`.
//!
//! Implemented today:
//! - the bus/device/driver model ([`driver`]);
//! - PCI BDF addresses, class codes, BARs, the configuration contract and the
//!   legacy `0xCF8/0xCFC` transport ([`pci`]);
//! - virtio split-ring layouts and queue validation ([`virtio`]);
//! - the legacy virtio PCI transport over a mockable port backend
//!   ([`virtio_pci`]);
//! - NVMe command/completion/queue skeletons and Identify Controller
//!   ([`nvme`]);
//! - xHCI TRBs, ring cursors and type/completion constants ([`xhci`]);
//! - RSDP/table-header parsing and ACPI checksum validation ([`acpi`]).
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

pub mod acpi;
pub mod driver;
pub mod nvme;
pub mod pci;
pub mod virtio;
pub mod virtio_pci;
pub mod xhci;

pub use acpi::{Rsdp, TableHeader};
pub use driver::{
    Bus, Class, Device, DeviceId, DeviceResources, DmaRegion, Driver, IoRegion, MmioRegion, PortIo,
    X86PortIo,
};
pub use nvme::{
    Completion, CompletionQueue, CompletionStatus, IdentifyController, NvmeCommand, SubmissionQueue,
};
pub use pci::{Bar, LegacyPciConfig, PciAddress, PciClass, PciConfig};
pub use virtio::blk::VirtioBlkReqHeader;
pub use virtio::{
    AvailRing, QueueLayout, UsedElem, UsedRing, VirtioDevice, VirtioError, VirtioQueue, VirtqDesc,
};
pub use virtio_pci::LegacyVirtioPci;
pub use xhci::{Ring, Trb, TrbSlot};
pub use xhci::{completion_code, trb_type};
