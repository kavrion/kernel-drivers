//! kernel-drivers: PCIe, virtio, NVMe, xHCI, ACPI and TPM2.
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
//! - the polled Intel 82574L (`e1000e`) Ethernet controller with legacy
//!   RX/TX descriptor rings ([`e1000e`]);
//! - xHCI TRBs, software/hardware ring cursors, type/completion constants and
//!   the polling controller with boot-keyboard HID decoding ([`xhci`]);
//! - ACPI RSDP/table-header checks, XSDT/RSDT discovery of FACP/DSDT/SSDT,
//!   DMAR (VT-d) DRHD/RMRR/ATSR and TPM2 table parsing ([`acpi`]);
//! - the TPM2 CRB polling foundation over a safe MMIO transport and TPM2
//!   command/response codecs ([`tpm2`]);
//! - the CMOS real-time clock and Unix-time conversion ([`rtc`]).
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

#[cfg(test)]
extern crate std;

pub mod acpi;
pub mod driver;
pub mod e1000e;
pub mod nvme;
pub mod pci;
pub mod rtc;
pub mod tpm2;
pub mod virtio;
pub mod virtio_gpu;
pub mod virtio_input;
pub mod virtio_pci;
pub mod virtio_pci_modern;
pub mod vtd;
pub mod xhci;

pub use acpi::{
    AcpiTables, Atsr, DMAR_SIGNATURE, DeviceScope, Dmar, DmarUnit, Drhd, Fadt, Rmrr, RootTableKind,
    Rsdp, SsdtList, TPM2_SIGNATURE, TPM2_START_METHOD_CRB, TPM2_START_METHOD_TIS, TableHeader,
    TableRef, Tpm2, Tpm2LogArea,
};
pub use driver::{
    Bus, Class, Device, DeviceId, DeviceResources, DmaRegion, Driver, IoRegion, MmioRegion, PortIo,
    X86PortIo,
};
pub use e1000e::{
    Dma as E1000eDma, E1000e, E1000eError, E1000eStats, InitOptions as E1000eInitOptions,
    ServiceReport as E1000eServiceReport,
};
pub use nvme::{
    Completion, CompletionQueue, CompletionStatus, IdentifyController, NvmeCommand, NvmeController,
    NvmeDma, NvmeError, NvmeInfo, SubmissionQueue, decode_completion, encode_command,
    encode_completion,
};
pub use pci::{Bar, LegacyPciConfig, PciAddress, PciClass, PciConfig};
pub use rtc::{CmosRtc, RtcDateTime, RtcError, RtcRegisters};
pub use tpm2::{
    CrbDriver, CrbLayout, MMIO_WINDOW_SIZE, PcrSelection, TisTransport, TpmCapabilityResponse,
    TpmDigest, TpmError, TpmPcrReadResponse, TpmProperty, TpmResponseHeader, TpmResult,
    TpmTransport, get_capability_command, parse_get_capability_response, parse_pcr_extend_response,
    parse_pcr_read_response, parse_response_header, parse_startup_response,
    pcr_extend_sha256_command, pcr_read_command, startup_command,
};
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
pub use xhci::{
    HostEventSink, KEY_BITS_BYTES, KeyboardInfo, Ring, Trb, TrbRing, TrbSlot, XhciController,
    XhciDma, XhciError, XhciLayout, XhciPollReport, fill_key_bitmap, probe_layout,
};
pub use xhci::{completion_code, trb_type};
