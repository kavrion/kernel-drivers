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
//! - the transport-agnostic virtio-gpu 2D control protocol, encoder/decoder,
//!   resource bookkeeping, polling driver and mock device ([`virtio_gpu`]);
//! - the virtio-input protocol, configuration selectors, feature negotiation,
//!   polling device and mock event queue ([`virtio_input`]);
//! - NVMe command/completion/queue ABI, Identify Controller and the polling
//!   controller driver with PRP-based read/write/flush ([`nvme`]);
//! - xHCI TRBs, ring cursors and type/completion constants ([`xhci`]);
//! - RSDP/table-header parsing and ACPI checksum validation ([`acpi`]);
//! - the CMOS real-time clock and Unix-time conversion ([`rtc`]).
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate std;

pub mod acpi;
pub mod driver;
pub mod nvme;
pub mod pci;
pub mod rtc;
pub mod virtio;
pub mod virtio_gpu;
pub mod virtio_input;
pub mod virtio_pci;
pub mod virtio_pci_modern;
pub mod xhci;

pub use acpi::{Rsdp, TableHeader};
pub use driver::{
    Bus, Class, Device, DeviceId, DeviceResources, DmaRegion, Driver, IoRegion, MmioRegion, PortIo,
    X86PortIo,
};
pub use nvme::{
    Completion, CompletionQueue, CompletionStatus, IdentifyController, NvmeCommand, NvmeController,
    NvmeDma, NvmeError, NvmeInfo, SubmissionQueue, decode_completion, encode_command,
    encode_completion,
};
pub use pci::{Bar, LegacyPciConfig, PciAddress, PciClass, PciConfig};
pub use rtc::{CmosRtc, RtcDateTime, RtcError, RtcRegisters};
pub use virtio::blk::VirtioBlkReqHeader;
pub use virtio::{
    AvailRing, QueueLayout, UsedElem, UsedRing, VirtioDevice, VirtioError, VirtioQueue, VirtqDesc,
};
pub use virtio_gpu::Response as GpuResponse;
pub use virtio_gpu::{
    Backing, CapsetInfo, CtrlHeader, DisplayInfo, DisplayOne, GpuCommand, GpuConfig, GpuError,
    GpuFormat, GpuQueue, MAX_RESOURCES, MAX_SCANOUTS, MemEntry, MockFault, MockGpu, Rect, Resource,
    ResourceSpec, ResourceTable, ResponseError, VirtioGpu2D,
};
pub use virtio_input::{
    ConfigReader, EventQueue as InputEventQueue, EventSink, PollReport, VirtioInput,
    VirtioInputAbsInfo, VirtioInputDevIds, VirtioInputError, VirtioInputEvent,
};
pub use virtio_pci::LegacyVirtioPci;
pub use virtio_pci_modern::{ModernVirtioPci, SplitQueue, VirtioPciCapability, VirtioPciCaps};
pub use xhci::{Ring, Trb, TrbSlot};
pub use xhci::{completion_code, trb_type};
