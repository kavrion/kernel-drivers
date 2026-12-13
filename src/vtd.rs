//! Intel VT-d DMA remapping core.
//!
//! This module programs the root table, context tables and second-level page
//! tables that make a VT-d unit translate a guest physical address range
//! identically. It talks to the remapping unit through [`MmioAccess`] and to
//! page-table memory through [`VtdMemory`], so it contains no `unsafe`, no
//! direct physical dereference and no external dependency.
//!
//! Scope: 48-bit second-level translation with 4 KiB and 2 MiB pages, a
//! 256-entry root table whose entries share one 256-entry context table,
//! fault-record decoding, global IOTLB invalidation through the invalidation
//! queue, per-source context entries for a small set of devices, and
//! interrupt remapping (IRT programming plus the 128-bit remapped IRTE
//! layout) with the handle-based MSI/MSI-X message format. PASID, nested
//! translation and device-TLB invalidation are out of scope.
//!
//! Interrupt remapping is opt-in: [`enable_interrupt_remapping`] is only
//! called by the composition layer when `ECAP.IR` is set and the target
//! device (the e1000e) is present, so a normal boot with plain
//! `-device intel-iommu` keeps the direct-MSI path.
//!
//! The device domains built by [`IommuDomain::identity_for_sids`] still use
//! an identity second-level table: separate domain IDs and context entries
//! exist, but DMA ranges are not isolated per device yet.

use kernel_core::mem::{PAGE_SIZE, PhysAddr};
use kernel_core::mmio::MmioAccess;
use kernel_core::{KernelError, KernelResult, PhysRange};

/// VT-d register offsets.
pub mod regs {
    pub const VER: usize = 0x00;
    pub const CAP: usize = 0x08;
    pub const ECAP: usize = 0x10;
    pub const GCMD: usize = 0x18;
    pub const GSTS: usize = 0x1c;
    pub const RTADDR: usize = 0x20;
    pub const CCMD: usize = 0x28;
    pub const FSTS: usize = 0x34;
    pub const FECTL: usize = 0x38;
    /// Interrupt remapping table address (64-bit).
    pub const IRTA: usize = 0xb8;
    pub const IQH: usize = 0x80;
    pub const IQT: usize = 0x88;
    pub const IQA: usize = 0x90;
    pub const ICS: usize = 0x9c;
}

/// Global command bits (`GCMD`).
pub const GCMD_QIE: u32 = 1 << 26;
/// Set interrupt remapping table pointer.
pub const GCMD_SIRTP: u32 = 1 << 24;
/// Interrupt remapping enable.
pub const GCMD_IRE: u32 = 1 << 25;
/// Set root table pointer.
pub const GCMD_SRTP: u32 = 1 << 30;
/// Translation enable.
pub const GCMD_TE: u32 = 1 << 31;

/// Global status bits (`GSTS`).
pub const GSTS_QIES: u32 = 1 << 26;
/// Interrupt remapping table pointer status.
pub const GSTS_IRTPS: u32 = 1 << 24;
/// Interrupt remapping enabled status.
pub const GSTS_IRES: u32 = 1 << 25;
/// Translation enabled status.
pub const GSTS_TES: u32 = 1 << 31;

/// Extended capability bits (`ECAP`).
pub const ECAP_QI: u64 = 1 << 1;
pub const CAP_CM: u64 = 1 << 7;
pub const ECAP_IR: u64 = 1 << 3;

/// `CAP.ND` mask (bits 7:0).
pub const CAP_ND_MASK: u64 = 0x7;
/// `CAP.MGAW` shift and mask (bits 15:8).
pub const CAP_MGAW_SHIFT: u32 = 16;
pub const CAP_MGAW_MASK: u64 = 0x3f;
/// `CAP.SAGAW` shift and mask (bits 20:16).
pub const CAP_SAGAW_SHIFT: u32 = 8;
pub const CAP_SAGAW_MASK: u64 = 0x1f;
/// `CAP.FRO` shift and mask (bits 39:32), in 16-byte units.
pub const CAP_FRO_SHIFT: u32 = 24;
pub const CAP_FRO_MASK: u64 = 0x3ff;
/// `CAP.NFR` shift and mask (bits 47:40).
pub const CAP_NFR_SHIFT: u32 = 40;
pub const CAP_NFR_MASK: u64 = 0xff;

/// `SAGAW` bit advertising 48-bit second-level translation.
pub const SAGAW_48BIT: u8 = 1 << 2;

/// `FSTS` fault bit.
pub const FSTS_FAULT: u32 = 1;
/// `FSTS` primary fault pending.
pub const FSTS_PPF: u32 = 1 << 1;
/// `FSTS` advisory fault pending.
pub const FSTS_AFF: u32 = 1 << 2;
/// `FSTS` fault-record index shift and mask.
pub const FSTS_FRI_SHIFT: u32 = 8;
pub const FSTS_FRI_MASK: u32 = 0xff << FSTS_FRI_SHIFT;

/// `CCMD` invalidation completion control.
pub const CCMD_ICC: u64 = 1 << 63;
/// `CCMD` invalidation granularity: global (bits 62:61).
pub const CCMD_GLOBAL: u64 = 1 << 61;
/// `ICS` invalidation wait complete.
pub const ICS_IWC: u32 = 1;
/// `ICS` invalidation timeout error.
pub const ICS_ITE: u32 = 1 << 1;

/// Polling budget while waiting for `GSTS.TES`.
pub const ENABLE_TIMEOUT_ITERATIONS: u32 = 1024;
/// Polling budget while waiting for `ICS.IWC`.
pub const INVALIDATION_TIMEOUT_ITERATIONS: u32 = 1024;

/// Encoded size of a root entry.
pub const ROOT_ENTRY_SIZE: usize = 16;
/// Root entries, one per PCI bus.
pub const ROOT_ENTRIES: usize = 256;
/// Encoded size of a context entry.
pub const CONTEXT_ENTRY_SIZE: usize = 16;
/// Context entries, one per PCI device/function.
pub const CONTEXT_ENTRIES: usize = 256;
/// Encoded size of one second-level page-table entry.
pub const SLPT_ENTRY_SIZE: usize = 8;
/// Entries per second-level table page.
pub const SLPT_ENTRIES: usize = 512;
/// Second-level translation levels for a 48-bit address.
pub const SLPT_LEVELS: usize = 4;
/// Second-level table page size.
pub const SLPT_PAGE_SIZE: u64 = PAGE_SIZE as u64;
/// Second-level huge page size.
pub const SLPT_HUGE_PAGE_SIZE: u64 = 2 * 1024 * 1024;
/// Encoded size of a fault record.
pub const FAULT_RECORD_SIZE: usize = 16;
/// Encoded size of an invalidation-queue descriptor.
pub const QINVAL_DESCRIPTOR_SIZE: usize = 16;
/// Encoded size of one interrupt-remapping table entry.
pub const IRTE_SIZE: usize = 16;
/// Smallest IRT size encodable in `IRTA` (`2^(N+1)` entries).
pub const IRT_MIN_ENTRIES: usize = 2;
/// Largest IRT size encodable in `IRTA`.
pub const IRT_MAX_ENTRIES: usize = 1 << 16;
/// `IRTA` address alignment; the low 12 bits hold the size and `EIME`.
pub const IRT_ALIGNMENT: u64 = PAGE_SIZE as u64;

const PHYS_4K_MASK: u64 = 0x000f_ffff_ffff_f000;
const IDENTITY_LIMIT: u64 = 1 << 48;

/// Capability and version register snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VtdInfo {
    version: u32,
    cap: u64,
    ecap: u64,
}

impl VtdInfo {
    /// Build a snapshot from already-read registers.
    pub const fn new(version: u32, cap: u64, ecap: u64) -> Self {
        Self { version, cap, ecap }
    }

    /// Read `VER`, `CAP` and `ECAP` from a remapping unit.
    pub fn probe<M: MmioAccess + ?Sized>(regs: &M) -> KernelResult<Self> {
        let version = regs.read_u32(regs::VER)?;
        let cap = regs.read_u64(regs::CAP)?;
        let ecap = regs.read_u64(regs::ECAP)?;
        Ok(Self { version, cap, ecap })
    }

    pub const fn version(self) -> u32 {
        self.version
    }

    pub const fn cap(self) -> u64 {
        self.cap
    }

    pub const fn ecap(self) -> u64 {
        self.ecap
    }

    /// Raw `CAP.ND` field.
    pub const fn nd(self) -> u8 {
        ((self.cap >> CAP_ND_SHIFT) & CAP_ND_MASK) as u8
    }

    /// Number of supported domains, `2^(ND + 1)`, capped at 65536.
    pub const fn domain_count(self) -> u32 {
        if self.nd() >= 15 {
            1 << 16
        } else {
            1 << (self.nd() as u32 + 1)
        }
    }

    /// Raw `CAP.MGAW` field.
    pub const fn mgaw(self) -> u8 {
        ((self.cap >> CAP_MGAW_SHIFT) & CAP_MGAW_MASK) as u8
    }

    /// Raw `CAP.SAGAW` field.
    pub const fn sagaw(self) -> u8 {
        ((self.cap >> CAP_SAGAW_SHIFT) & CAP_SAGAW_MASK) as u8
    }

    /// Whether 48-bit second-level translation is advertised.
    pub const fn supports_48bit(self) -> bool {
        self.sagaw() & SAGAW_48BIT != 0
    }

    /// Fault-record offset in bytes (`CAP.FRO * 16`).
    pub const fn fault_record_offset(self) -> u64 {
        ((self.cap >> CAP_FRO_SHIFT) & CAP_FRO_MASK) * FAULT_RECORD_SIZE as u64
    }

    /// Number of fault records (`CAP.NFR`).
    pub const fn fault_record_count(self) -> u32 {
        (((self.cap >> CAP_NFR_SHIFT) & CAP_NFR_MASK) as u32).saturating_add(1)
    }

    pub const fn supports_qi(self) -> bool {
        self.ecap & ECAP_QI != 0
    }

    pub const fn supports_ir(self) -> bool {
        self.ecap & ECAP_IR != 0
    }

    /// Whether caching mode is enabled (`CAP.CM`).
    pub const fn caching_mode(self) -> bool {
        self.cap & CAP_CM != 0
    }

    /// Reject a domain identifier outside `CAP.ND`.
    pub const fn validate_domain(self, domain: DomainId) -> KernelResult<()> {
        if (domain.get() as u32) < self.domain_count() {
            Ok(())
        } else {
            Err(KernelError::InvalidArgument)
        }
    }

    fn identity_address_limit(self) -> u64 {
        if self.mgaw() >= 48 {
            IDENTITY_LIMIT
        } else {
            1u64 << self.mgaw()
        }
    }
}

const CAP_ND_SHIFT: u32 = 0;

/// 16-bit VT-d domain identifier.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DomainId(u16);

impl DomainId {
    pub const fn new(value: u16) -> Self {
        Self(value)
    }

    pub const fn get(self) -> u16 {
        self.0
    }
}

impl From<u16> for DomainId {
    fn from(value: u16) -> Self {
        Self(value)
    }
}

/// Memory access used to build and inspect VT-d tables.
///
/// Implementations hand out page-aligned zeroed frames and perform copies
/// between the kernel and physical memory. Writing through this trait must be
/// coherent with the remapping unit before `TE` is set.
pub trait VtdMemory {
    /// Allocate one page-aligned, zeroed 4 KiB frame.
    fn alloc_zeroed_page(&mut self) -> KernelResult<PhysAddr>;

    /// Return a frame previously obtained from [`VtdMemory::alloc_zeroed_page`].
    fn free_page(&mut self, phys: PhysAddr) -> KernelResult<()>;

    /// Copy `data` to physical address `phys`.
    fn write(&mut self, phys: PhysAddr, data: &[u8]) -> KernelResult<()>;

    /// Copy bytes starting at `phys` into `out`.
    fn read(&self, phys: PhysAddr, out: &mut [u8]) -> KernelResult<()>;
}

/// A 128-bit root-table entry.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RootEntry {
    pub low: u64,
    pub high: u64,
}

impl RootEntry {
    /// Present bit.
    pub const PRESENT: u64 = 1;

    /// Entry pointing at a context table.
    pub const fn new(context_table: PhysAddr) -> Self {
        Self {
            low: (context_table.get() & PHYS_4K_MASK) | Self::PRESENT,
            high: 0,
        }
    }

    pub const fn from_raw(low: u64, high: u64) -> Self {
        Self { low, high }
    }

    pub const fn is_present(self) -> bool {
        self.low & Self::PRESENT != 0
    }

    pub const fn context_table(self) -> PhysAddr {
        PhysAddr::new(self.low & PHYS_4K_MASK)
    }

    pub fn encode(self) -> [u8; ROOT_ENTRY_SIZE] {
        let mut bytes = [0u8; ROOT_ENTRY_SIZE];
        bytes[..8].copy_from_slice(&self.low.to_le_bytes());
        bytes[8..].copy_from_slice(&self.high.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8; ROOT_ENTRY_SIZE]) -> Self {
        let mut low = [0u8; 8];
        let mut high = [0u8; 8];
        low.copy_from_slice(&bytes[..8]);
        high.copy_from_slice(&bytes[8..]);
        Self {
            low: u64::from_le_bytes(low),
            high: u64::from_le_bytes(high),
        }
    }
}

/// A 128-bit context-table entry for second-level translation.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextEntry {
    pub low: u64,
    pub high: u64,
}

impl ContextEntry {
    pub const PRESENT: u64 = 1;
    pub const FPD: u64 = 1 << 1;
    pub const T_SHIFT: u32 = 2;
    pub const AW_SHIFT: u32 = 0;
    pub const AW_MASK: u64 = 0x7 << Self::AW_SHIFT;
    pub const AW_48BIT: u8 = 2;
    pub const DOMAIN_SHIFT: u32 = 8;

    /// Fully specified entry. `translation` and `address_width` are masked to
    /// their three-bit fields; domain identifiers are masked to 16 bits.
    pub const fn new(
        present: bool,
        fpd: bool,
        translation: u8,
        address_width: u8,
        asr: PhysAddr,
        domain: DomainId,
    ) -> Self {
        let mut low = (asr.get() & PHYS_4K_MASK) | (((translation as u64) & 0x3) << Self::T_SHIFT);
        if present {
            low |= Self::PRESENT;
        }
        if fpd {
            low |= Self::FPD;
        }
        Self {
            low,
            high: (((domain.get() as u64) & 0xffff) << Self::DOMAIN_SHIFT)
                | ((address_width as u64) & 0x7),
        }
    }

    /// Present 48-bit second-level entry for `domain` rooted at `asr`.
    pub const fn for_domain(domain: DomainId, asr: PhysAddr) -> Self {
        Self::new(true, false, 0, Self::AW_48BIT, asr, domain)
    }

    pub const fn is_present(self) -> bool {
        self.low & Self::PRESENT != 0
    }

    pub const fn fault_processing_disabled(self) -> bool {
        self.low & Self::FPD != 0
    }

    pub const fn translation_type(self) -> u8 {
        ((self.low >> Self::T_SHIFT) & 0x3) as u8
    }

    pub const fn address_width(self) -> u8 {
        (self.high & 0x7) as u8
    }

    pub const fn address_space_root(self) -> PhysAddr {
        PhysAddr::new(self.low & PHYS_4K_MASK)
    }

    pub const fn domain_id(self) -> DomainId {
        DomainId::new(((self.high >> Self::DOMAIN_SHIFT) & 0xffff) as u16)
    }

    pub fn encode(self) -> [u8; CONTEXT_ENTRY_SIZE] {
        let mut bytes = [0u8; CONTEXT_ENTRY_SIZE];
        bytes[..8].copy_from_slice(&self.low.to_le_bytes());
        bytes[8..].copy_from_slice(&self.high.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8; CONTEXT_ENTRY_SIZE]) -> Self {
        let mut low = [0u8; 8];
        let mut high = [0u8; 8];
        low.copy_from_slice(&bytes[..8]);
        high.copy_from_slice(&bytes[8..]);
        Self {
            low: u64::from_le_bytes(low),
            high: u64::from_le_bytes(high),
        }
    }
}

/// One 64-bit second-level page-table entry.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlptEntry(pub u64);

impl SlptEntry {
    pub const READ: u64 = 1;
    pub const WRITE: u64 = 1 << 1;
    pub const HUGE: u64 = 1 << 7;

    /// Present read/write entry pointing at the next table.
    pub const fn table(phys: PhysAddr) -> Self {
        Self((phys.get() & PHYS_4K_MASK) | Self::READ | Self::WRITE)
    }

    /// Present read/write 4 KiB leaf.
    pub const fn page(phys: PhysAddr) -> Self {
        Self((phys.get() & PHYS_4K_MASK) | Self::READ | Self::WRITE)
    }

    /// Present read/write 2 MiB leaf.
    pub const fn huge(phys: PhysAddr) -> Self {
        Self((phys.get() & PHYS_4K_MASK) | Self::READ | Self::WRITE | Self::HUGE)
    }

    pub const fn is_present(self) -> bool {
        self.0 & Self::READ != 0
    }

    pub const fn is_writable(self) -> bool {
        self.0 & Self::WRITE != 0
    }

    pub const fn is_huge(self) -> bool {
        self.0 & Self::HUGE != 0
    }

    pub const fn address(self) -> PhysAddr {
        PhysAddr::new(self.0 & PHYS_4K_MASK)
    }

    pub fn encode(self) -> [u8; SLPT_ENTRY_SIZE] {
        self.0.to_le_bytes()
    }

    pub fn decode(bytes: &[u8; SLPT_ENTRY_SIZE]) -> Self {
        Self(u64::from_le_bytes(*bytes))
    }
}

/// A 128-bit VT-d fault record.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FaultRecord {
    pub low: u64,
    pub high: u64,
}

impl FaultRecord {
    /// Source identifier bits (63:48 of the low word).
    pub const SOURCE_ID_SHIFT: u32 = 48;
    /// Fault reason bits (31:24 of the low word).
    pub const REASON_SHIFT: u32 = 24;

    pub const fn new(source_id: u16, reason: u8, page_address: PhysAddr) -> Self {
        Self {
            low: ((source_id as u64) << Self::SOURCE_ID_SHIFT)
                | ((reason as u64) << Self::REASON_SHIFT),
            high: page_address.get() & PHYS_4K_MASK,
        }
    }

    pub const fn from_raw(low: u64, high: u64) -> Self {
        Self { low, high }
    }

    pub const fn source_id(self) -> u16 {
        ((self.low >> Self::SOURCE_ID_SHIFT) & 0xffff) as u16
    }

    pub const fn reason(self) -> u8 {
        ((self.low >> Self::REASON_SHIFT) & 0xff) as u8
    }

    pub const fn page_address(self) -> PhysAddr {
        PhysAddr::new(self.high & PHYS_4K_MASK)
    }

    pub fn encode(self) -> [u8; FAULT_RECORD_SIZE] {
        let mut bytes = [0u8; FAULT_RECORD_SIZE];
        bytes[..8].copy_from_slice(&self.low.to_le_bytes());
        bytes[8..].copy_from_slice(&self.high.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8; FAULT_RECORD_SIZE]) -> Self {
        let mut low = [0u8; 8];
        let mut high = [0u8; 8];
        low.copy_from_slice(&bytes[..8]);
        high.copy_from_slice(&bytes[8..]);
        Self {
            low: u64::from_le_bytes(low),
            high: u64::from_le_bytes(high),
        }
    }
}

/// Invalidation queue descriptor type: context-cache invalidation.
pub const QI_TYPE_CONTEXT_CACHE: u8 = 1;
/// Invalidation queue descriptor type: IOTLB invalidation.
pub const QI_TYPE_IOTLB: u8 = 2;
/// Invalidation queue descriptor type: interrupt-entry-cache invalidation.
pub const QI_TYPE_INTERRUPT_ENTRY: u8 = 4;
/// Invalidation queue descriptor type: invalidation wait.
pub const QI_TYPE_WAIT: u8 = 5;

const QI_GRANULARITY_SHIFT: u32 = 4;
const QI_GRANULARITY_GLOBAL: u64 = 1 << QI_GRANULARITY_SHIFT;
const QI_GRANULARITY_DOMAIN: u64 = 2 << QI_GRANULARITY_SHIFT;
const QI_GRANULARITY_PAGE: u64 = 3 << QI_GRANULARITY_SHIFT;
const QI_DOMAIN_SHIFT: u32 = 16;
const QI_WAIT_SW: u64 = 1 << 5;
const QI_WAIT_DATA_SHIFT: u32 = 32;

/// A 128-bit invalidation-queue descriptor.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QinvalDescriptor {
    pub low: u64,
    pub high: u64,
}

impl QinvalDescriptor {
    /// Global context-cache invalidation.
    pub const fn context_cache_global() -> Self {
        Self {
            low: QI_TYPE_CONTEXT_CACHE as u64 | QI_GRANULARITY_GLOBAL,
            high: 0,
        }
    }

    /// Global IOTLB invalidation.
    pub const fn iotlb_global() -> Self {
        Self {
            low: QI_TYPE_IOTLB as u64 | QI_GRANULARITY_GLOBAL,
            high: 0,
        }
    }

    /// Domain-selective IOTLB invalidation.
    pub const fn iotlb_domain(domain: DomainId) -> Self {
        Self {
            low: QI_TYPE_IOTLB as u64
                | QI_GRANULARITY_DOMAIN
                | ((domain.get() as u64) << QI_DOMAIN_SHIFT),
            high: 0,
        }
    }

    /// Page-selective IOTLB invalidation. `address_mask` is the encoded `AM`
    /// field (page size is `2^AM * 4 KiB`).
    pub const fn iotlb_page(domain: DomainId, address: PhysAddr, address_mask: u8) -> Self {
        Self {
            low: QI_TYPE_IOTLB as u64
                | QI_GRANULARITY_PAGE
                | ((domain.get() as u64) << QI_DOMAIN_SHIFT),
            high: (address.get() & PHYS_4K_MASK) | (address_mask as u64 & 0x3f),
        }
    }

    /// Interrupt-entry-cache invalidation.
    pub const fn interrupt_entry() -> Self {
        Self {
            low: QI_TYPE_INTERRUPT_ENTRY as u64,
            high: 0,
        }
    }

    /// Invalidation wait descriptor with status write-back.
    pub const fn wait(status: u32, status_address: PhysAddr) -> Self {
        Self {
            low: QI_TYPE_WAIT as u64 | QI_WAIT_SW | ((status as u64) << QI_WAIT_DATA_SHIFT),
            high: status_address.get(),
        }
    }

    pub const fn descriptor_type(self) -> u8 {
        (self.low & 0xf) as u8
    }

    pub fn encode(self) -> [u8; QINVAL_DESCRIPTOR_SIZE] {
        let mut bytes = [0u8; QINVAL_DESCRIPTOR_SIZE];
        bytes[..8].copy_from_slice(&self.low.to_le_bytes());
        bytes[8..].copy_from_slice(&self.high.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8; QINVAL_DESCRIPTOR_SIZE]) -> Self {
        let mut low = [0u8; 8];
        let mut high = [0u8; 8];
        low.copy_from_slice(&bytes[..8]);
        high.copy_from_slice(&bytes[8..]);
        Self {
            low: u64::from_le_bytes(low),
            high: u64::from_le_bytes(high),
        }
    }
}

/// A 128-bit VT-d interrupt-remapping table entry (remapped format).
///
/// Bit positions follow the Intel VT-d specification and QEMU:
///
/// - `low` bits 0/1: present and fault-processing disabled;
/// - `low` bit 2: destination mode (0 = physical);
/// - `low` bits 7:5: delivery mode (0 = fixed);
/// - `low` bit 15: IRTE mode (0 = remapped, 1 = posted);
/// - `low` bits 23:16: vector;
/// - `low` bits 63:32: destination ID (x86 APIC ID in bits 15:8 when EIM is
///   off);
/// - `high` bits 15:0: source ID;
/// - `high` bits 17:16: source-ID qualifier;
/// - `high` bits 19:18: source-ID validation type.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IrtEntry {
    pub low: u64,
    pub high: u64,
}

impl IrtEntry {
    pub const PRESENT: u64 = 1;
    pub const FPD: u64 = 1 << 1;
    pub const DEST_MODE_SHIFT: u32 = 2;
    pub const REDIR_HINT_SHIFT: u32 = 3;
    pub const TRIGGER_MODE_SHIFT: u32 = 4;
    pub const DELIVERY_MODE_SHIFT: u32 = 5;
    pub const AVAIL_SHIFT: u32 = 8;
    pub const MODE_SHIFT: u32 = 15;
    pub const VECTOR_SHIFT: u32 = 16;
    pub const VECTOR_MASK: u64 = 0xff << Self::VECTOR_SHIFT;
    pub const DEST_SHIFT: u32 = 32;
    pub const DEST_MASK: u64 = 0xffff_ffff << Self::DEST_SHIFT;
    pub const SQ_SHIFT: u32 = 16;
    pub const SQ_MASK: u64 = 0x3 << Self::SQ_SHIFT;
    pub const SVT_SHIFT: u32 = 18;
    pub const SVT_MASK: u64 = 0x3 << Self::SVT_SHIFT;
    /// Source-ID validation disabled.
    pub const SVT_NONE: u8 = 0;
    /// Full source-ID validation.
    pub const SVT_ALL: u8 = 1;
    /// Bus-range source-ID validation.
    pub const SVT_BUS: u8 = 2;
    /// Full source-ID qualifier.
    pub const SQ_FULL: u8 = 0;

    /// Build an entry from decoded fields. `destination` is stored raw in
    /// bits 63:32 of the low word.
    pub const fn new(
        present: bool,
        fpd: bool,
        svt: u8,
        sq: u8,
        source_id: u16,
        vector: u8,
        destination: u32,
    ) -> Self {
        let mut low = ((vector as u64) << Self::VECTOR_SHIFT)
            | (((destination as u64) & 0xffff_ffff) << Self::DEST_SHIFT);
        if present {
            low |= Self::PRESENT;
        }
        if fpd {
            low |= Self::FPD;
        }
        let high = (source_id as u64)
            | (((sq as u64) & 0x3) << Self::SQ_SHIFT)
            | (((svt as u64) & 0x3) << Self::SVT_SHIFT);
        Self { low, high }
    }

    /// Present fixed-delivery remapped entry for one source ID, vector and
    /// physical x86 APIC destination (EIM off).
    pub const fn for_msi(source_id: u16, vector: u8, apic_id: u8) -> Self {
        Self::new(
            true,
            false,
            Self::SVT_ALL,
            Self::SQ_FULL,
            source_id,
            vector,
            (apic_id as u32) << 8,
        )
    }

    pub const fn from_raw(low: u64, high: u64) -> Self {
        Self { low, high }
    }

    pub const fn is_present(self) -> bool {
        self.low & Self::PRESENT != 0
    }

    pub const fn fault_processing_disabled(self) -> bool {
        self.low & Self::FPD != 0
    }

    pub const fn vector(self) -> u8 {
        ((self.low & Self::VECTOR_MASK) >> Self::VECTOR_SHIFT) as u8
    }

    pub const fn destination(self) -> u32 {
        ((self.low & Self::DEST_MASK) >> Self::DEST_SHIFT) as u32
    }

    /// Physical x86 APIC ID for entries built with EIM off.
    pub const fn destination_apic_id(self) -> u8 {
        ((self.destination() >> 8) & 0xff) as u8
    }

    pub const fn source_id(self) -> u16 {
        (self.high & 0xffff) as u16
    }

    pub const fn source_id_qualifier(self) -> u8 {
        ((self.high & Self::SQ_MASK) >> Self::SQ_SHIFT) as u8
    }

    pub const fn source_id_validation(self) -> u8 {
        ((self.high & Self::SVT_MASK) >> Self::SVT_SHIFT) as u8
    }

    pub fn encode(self) -> [u8; IRTE_SIZE] {
        let mut bytes = [0u8; IRTE_SIZE];
        bytes[..8].copy_from_slice(&self.low.to_le_bytes());
        bytes[8..].copy_from_slice(&self.high.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8; IRTE_SIZE]) -> Self {
        let mut low = [0u8; 8];
        let mut high = [0u8; 8];
        low.copy_from_slice(&bytes[..8]);
        high.copy_from_slice(&bytes[8..]);
        Self {
            low: u64::from_le_bytes(low),
            high: u64::from_le_bytes(high),
        }
    }
}

/// x86 MSI address base for the local APIC.
pub const MSI_ADDRESS_BASE: u32 = 0xfee0_0000;
/// Interrupt-remapping format marker (address bit 4).
pub const MSI_ADDRESS_REMAP: u32 = 1 << 4;
/// Sub-handle valid marker (address bit 3).
pub const MSI_ADDRESS_SUBHANDLE_VALID: u32 = 1 << 3;

/// Remappable MSI/MSI-X address for an IRTE handle.
///
/// The 16-bit handle occupies address bits 19:5 and bit 2 (index bits 14:0
/// and 15); bits 4 and 3 select the remappable format and the valid
/// sub-handle. This is the format consumed by VT-d hardware and QEMU.
pub const fn msi_address_for_handle(handle: u16) -> u32 {
    let index = handle as u32;
    MSI_ADDRESS_BASE
        | MSI_ADDRESS_REMAP
        | MSI_ADDRESS_SUBHANDLE_VALID
        | ((index & 0x7fff) << 5)
        | (((index >> 15) & 1) << 2)
}

/// Remappable MSI/MSI-X data word for a single-vector handle.
///
/// The handle indexes the IRTE through the address; the data word carries the
/// optional 16-bit sub-handle, which is zero for one vector per handle.
pub const fn msi_data_for_handle(handle: u16) -> u32 {
    let _ = handle;
    0
}

/// MSI/MSI-X data word carrying an explicit sub-handle.
pub const fn msi_data_for_subhandle(subhandle: u16) -> u32 {
    subhandle as u32
}

/// Bounded allocator for interrupt-remapping handles.
///
/// Handles are one-based so zero can mean "no handle". Each handle is the
/// index of an IRTE in the interrupt-remapping table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandleTable<const N: usize> {
    used: [bool; N],
}

impl<const N: usize> HandleTable<N> {
    pub const fn new() -> Self {
        Self { used: [false; N] }
    }

    /// Allocate the lowest free handle, if any.
    pub fn allocate_handle(&mut self) -> Option<u16> {
        for (index, used) in self.used.iter_mut().enumerate() {
            if !*used {
                *used = true;
                return u16::try_from(index + 1).ok();
            }
        }
        None
    }

    /// Release a handle previously returned by [`Self::allocate_handle`].
    pub fn free_handle(&mut self, handle: u16) -> KernelResult<()> {
        let index = usize::from(handle)
            .checked_sub(1)
            .ok_or(KernelError::InvalidArgument)?;
        let slot = self
            .used
            .get_mut(index)
            .ok_or(KernelError::InvalidArgument)?;
        if !*slot {
            return Err(KernelError::NotFound);
        }
        *slot = false;
        Ok(())
    }

    pub fn is_allocated(&self, handle: u16) -> bool {
        usize::from(handle)
            .checked_sub(1)
            .and_then(|index| self.used.get(index))
            .copied()
            .unwrap_or(false)
    }

    /// Number of handles currently allocated.
    pub fn allocated(&self) -> usize {
        self.used.iter().filter(|used| **used).count()
    }
}

impl<const N: usize> Default for HandleTable<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// An identity-mapped VT-d domain.
///
/// The domain owns the physical pages of its root, context and second-level
/// tables. [`IommuDomain::teardown`] releases them through the same
/// [`VtdMemory`] that built them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IommuDomain {
    id: DomainId,
    root_table: PhysAddr,
    context_table: PhysAddr,
    slpt_root: PhysAddr,
}

impl IommuDomain {
    /// Build a domain whose second-level tables map every page of `ranges`
    /// identically, using 2 MiB leaves when a full aligned chunk is covered
    /// and 4 KiB leaves otherwise.
    ///
    /// `ranges` must be 4 KiB aligned, non-overlapping and inside both the
    /// 48-bit second-level limit and `CAP.MGAW`. Empty ranges are accepted and
    /// produce an empty second-level tree.
    pub fn identity<M: VtdMemory>(
        memory: &mut M,
        id: DomainId,
        ranges: &[PhysRange],
        info: &VtdInfo,
    ) -> KernelResult<Self> {
        Self::build(memory, id, ranges, info, None)
    }

    /// Build an identity domain whose context table has a present entry only
    /// for `sid` (the other devfn slots stay non-present).
    ///
    /// The root table still points every bus at the shared context table,
    /// matching [`Self::identity`]; the domain is meant to be installed into
    /// an active passthrough domain through [`program_device_domain`].
    pub fn identity_for_sid<M: VtdMemory>(
        memory: &mut M,
        id: DomainId,
        ranges: &[PhysRange],
        info: &VtdInfo,
        sid: u16,
    ) -> KernelResult<Self> {
        Self::identity_for_sids(memory, id, ranges, info, core::slice::from_ref(&sid))
    }

    /// Build an identity domain with context entries for the given BDFs.
    pub fn identity_for_sids<M: VtdMemory>(
        memory: &mut M,
        id: DomainId,
        ranges: &[PhysRange],
        info: &VtdInfo,
        sids: &[u16],
    ) -> KernelResult<Self> {
        if sids.is_empty() {
            return Err(KernelError::InvalidArgument);
        }
        Self::build(memory, id, ranges, info, Some(sids))
    }

    fn build<M: VtdMemory>(
        memory: &mut M,
        id: DomainId,
        ranges: &[PhysRange],
        info: &VtdInfo,
        sids: Option<&[u16]>,
    ) -> KernelResult<Self> {
        info.validate_domain(id)?;
        if !info.supports_48bit() {
            return Err(KernelError::NotSupported);
        }
        validate_ranges(ranges, info)?;

        let root_table = alloc_page(memory)?;
        let context_table = match alloc_page(memory) {
            Ok(context_table) => context_table,
            Err(error) => {
                let _ = memory.free_page(root_table);
                return Err(error);
            }
        };
        let slpt_root = match build_slpt(memory, ranges) {
            Ok(slpt_root) => slpt_root,
            Err(error) => {
                let _ = memory.free_page(context_table);
                let _ = memory.free_page(root_table);
                return Err(error);
            }
        };

        let domain = Self {
            id,
            root_table,
            context_table,
            slpt_root,
        };
        if let Err(error) = domain.program_tables(memory, sids) {
            let _ = domain.release_tables(memory);
            return Err(error);
        }
        Ok(domain)
    }

    pub const fn domain_id(self) -> DomainId {
        self.id
    }

    pub const fn root_table(self) -> PhysAddr {
        self.root_table
    }

    pub const fn context_table(self) -> PhysAddr {
        self.context_table
    }

    pub const fn slpt_root(self) -> PhysAddr {
        self.slpt_root
    }

    /// Free the root, context and second-level tables.
    pub fn teardown<M: VtdMemory>(self, memory: &mut M) -> KernelResult<()> {
        self.release_tables(memory)
    }

    fn program_tables<M: VtdMemory>(
        self,
        memory: &mut M,
        sids: Option<&[u16]>,
    ) -> KernelResult<()> {
        let root = RootEntry::new(self.context_table);
        for index in 0..ROOT_ENTRIES {
            write_root_entry(memory, self.root_table, index, root)?;
        }
        let context = ContextEntry::for_domain(self.id, self.slpt_root);
        match sids {
            None => {
                for index in 0..CONTEXT_ENTRIES {
                    write_context_entry(memory, self.context_table, index, context)?;
                }
            }
            Some(sids) => {
                for &sid in sids {
                    write_context_entry(memory, self.context_table, context_index(sid), context)?;
                }
            }
        }
        Ok(())
    }

    fn release_tables<M: VtdMemory>(self, memory: &mut M) -> KernelResult<()> {
        let mut first_error = None;
        if let Err(error) = release_slpt(memory, self.slpt_root) {
            first_error = Some(error);
        }
        if let Err(error) = memory.free_page(self.context_table) {
            first_error.get_or_insert(error);
        }
        if let Err(error) = memory.free_page(self.root_table) {
            first_error.get_or_insert(error);
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// Install `device`'s domain and identity second-level table into `active`
/// for every source ID in `sids`.
///
/// `active` is the domain currently referenced by `RTADDR` (normally the
/// passthrough domain); its root table selects the bus and its context entry
/// for the BDF is rewritten to point at `device`. The device domain must have
/// been built with the same source IDs (for example with
/// [`IommuDomain::identity_for_sid`]), otherwise an entry mismatch is
/// reported as [`KernelError::InvalidArgument`].
///
/// This kernel keeps one context table shared by every root entry, so BDFs
/// with the same devfn on different buses still collide. Per-bus context
/// tables and per-device DMA range isolation are pending; the second-level
/// table here remains an identity map.
pub fn program_device_domain<M: VtdMemory + ?Sized>(
    memory: &mut M,
    active: &IommuDomain,
    device: &IommuDomain,
    sids: &[u16],
) -> KernelResult<()> {
    if sids.is_empty() {
        return Err(KernelError::InvalidArgument);
    }
    let context = ContextEntry::for_domain(device.id, device.slpt_root);
    for &sid in sids {
        let index = context_index(sid);
        if read_context_entry(memory, device.context_table, index)? != context {
            return Err(KernelError::InvalidArgument);
        }
        let root = read_root_entry(memory, active.root_table, usize::from(sid >> 8))?;
        if !root.is_present() {
            return Err(KernelError::NotFound);
        }
        write_context_entry(memory, root.context_table(), index, context)?;
    }
    Ok(())
}

/// Program the interrupt remapping table pointer and enable interrupt
/// remapping: `IRTA`, `SIRTP`, wait for `IRTPS`, `IRE`, wait for `IRES`.
///
/// `entries` is the power-of-two table size (`2^(size+1)`), between
/// [`IRT_MIN_ENTRIES`] and [`IRT_MAX_ENTRIES`]. `irta_phys` must be 4 KiB
/// aligned because the low `IRTA` bits encode the size.
pub fn enable_interrupt_remapping<M: MmioAccess + ?Sized>(
    regs: &mut M,
    info: &VtdInfo,
    irta_phys: PhysAddr,
    entries: usize,
) -> KernelResult<()> {
    if !info.supports_ir() {
        return Err(KernelError::NotSupported);
    }
    if !entries.is_power_of_two() || !(IRT_MIN_ENTRIES..=IRT_MAX_ENTRIES).contains(&entries) {
        return Err(KernelError::InvalidArgument);
    }
    let address = irta_phys.get();
    if address & (IRT_ALIGNMENT - 1) != 0 || address & !PHYS_4K_MASK != 0 {
        return Err(KernelError::InvalidArgument);
    }
    let size = entries.trailing_zeros() as u64 - 1;
    regs.write_u64(regs::IRTA, address | size)?;

    let gcmd = regs.read_u32(regs::GCMD)?;
    regs.write_u32(regs::GCMD, gcmd | GCMD_SIRTP)?;
    if !poll_bit(regs, regs::GSTS, GSTS_IRTPS, ENABLE_TIMEOUT_ITERATIONS)? {
        return Err(KernelError::Timeout);
    }

    let gcmd = regs.read_u32(regs::GCMD)?;
    regs.write_u32(regs::GCMD, gcmd | GCMD_IRE)?;
    if !poll_bit(regs, regs::GSTS, GSTS_IRES, ENABLE_TIMEOUT_ITERATIONS)? {
        return Err(KernelError::Timeout);
    }
    Ok(())
}

/// Clear `GCMD.IRE`, leaving the `IRTA` programmed.
pub fn disable_interrupt_remapping<M: MmioAccess + ?Sized>(regs: &mut M) -> KernelResult<()> {
    let gcmd = regs.read_u32(regs::GCMD)?;
    regs.write_u32(regs::GCMD, gcmd & !GCMD_IRE)?;
    Ok(())
}

/// Write one IRTE into a table of `entries` slots.
pub fn write_irt_entry<M: VtdMemory + ?Sized>(
    memory: &mut M,
    irta_phys: PhysAddr,
    entries: usize,
    index: usize,
    entry: IrtEntry,
) -> KernelResult<()> {
    memory.write(irt_slot(irta_phys, entries, index)?, &entry.encode())
}

/// Read one IRTE from a table of `entries` slots.
pub fn read_irt_entry<M: VtdMemory + ?Sized>(
    memory: &M,
    irta_phys: PhysAddr,
    entries: usize,
    index: usize,
) -> KernelResult<IrtEntry> {
    let mut bytes = [0u8; IRTE_SIZE];
    memory.read(irt_slot(irta_phys, entries, index)?, &mut bytes)?;
    Ok(IrtEntry::decode(&bytes))
}

/// Enable translation: program `RTADDR`, set `SRTP|TE` and wait for `TES`.
pub fn enable<M: MmioAccess + ?Sized>(
    regs: &mut M,
    root: PhysAddr,
    info: &VtdInfo,
) -> KernelResult<()> {
    if !info.supports_48bit() {
        return Err(KernelError::NotSupported);
    }
    if root.get() & (SLPT_PAGE_SIZE - 1) != 0 || root.get() & !PHYS_4K_MASK != 0 {
        return Err(KernelError::InvalidArgument);
    }
    regs.write_u64(regs::RTADDR, root.get())?;
    let gcmd = regs.read_u32(regs::GCMD)?;
    regs.write_u32(regs::GCMD, gcmd | GCMD_SRTP | GCMD_TE)?;
    if !poll_bit(regs, regs::GSTS, GSTS_TES, ENABLE_TIMEOUT_ITERATIONS)? {
        return Err(KernelError::Timeout);
    }
    Ok(())
}

/// Disable translation, interrupt remapping and the invalidation queue,
/// preserving `SRTP`.
pub fn disable<M: MmioAccess + ?Sized>(regs: &mut M) -> KernelResult<()> {
    let gcmd = regs.read_u32(regs::GCMD)?;
    regs.write_u32(regs::GCMD, gcmd & !(GCMD_TE | GCMD_QIE | GCMD_IRE))?;
    Ok(())
}

/// Invalidate the context cache globally through `CCMD` and wait for
/// hardware to clear `ICC`.
///
/// Queued invalidation must be disabled (the passthrough path does not enable
/// it). A timeout is harmless when no context entry was cached yet but is
/// reported so the caller can log it.
pub fn invalidate_context_cache_global<M: MmioAccess + ?Sized>(regs: &mut M) -> KernelResult<()> {
    let ccmd = regs.read_u64(regs::CCMD)?;
    regs.write_u64(regs::CCMD, ccmd | CCMD_GLOBAL | CCMD_ICC)?;
    for _ in 0..INVALIDATION_TIMEOUT_ITERATIONS {
        if regs.read_u64(regs::CCMD)? & CCMD_ICC == 0 {
            return Ok(());
        }
    }
    Err(KernelError::Timeout)
}

/// Build an identity domain for domain zero and enable it.
pub fn program_passthrough<M: MmioAccess, P: VtdMemory>(
    regs: &mut M,
    memory: &mut P,
    ranges: &[PhysRange],
) -> KernelResult<IommuDomain> {
    let info = VtdInfo::probe(regs)?;
    let domain = IommuDomain::identity(memory, DomainId::new(0), ranges, &info)?;
    if let Err(error) = enable(regs, domain.root_table(), &info) {
        let _ = domain.teardown(memory);
        return Err(error);
    }
    Ok(domain)
}

/// Number of pending fault records: `FRI + 1` when `FSTS.F` is set, else 0.
pub fn fault_count<M: MmioAccess + ?Sized>(regs: &M) -> KernelResult<u32> {
    let fsts = regs.read_u32(regs::FSTS)?;
    if fsts & FSTS_FAULT == 0 {
        Ok(0)
    } else {
        Ok(((fsts & FSTS_FRI_MASK) >> FSTS_FRI_SHIFT) + 1)
    }
}

/// Read the most recent fault record, or `None` when no fault is pending.
pub fn read_fault<M: MmioAccess + ?Sized>(
    regs: &M,
    info: &VtdInfo,
) -> KernelResult<Option<FaultRecord>> {
    let fsts = regs.read_u32(regs::FSTS)?;
    if fsts & FSTS_FAULT == 0 {
        return Ok(None);
    }
    let index = (fsts & FSTS_FRI_MASK) >> FSTS_FRI_SHIFT;
    if index >= info.fault_record_count() {
        return Err(KernelError::Corrupted);
    }
    let offset = info
        .fault_record_offset()
        .checked_add(index as u64 * FAULT_RECORD_SIZE as u64)
        .ok_or(KernelError::InvalidArgument)?;
    let offset = usize::try_from(offset).map_err(|_| KernelError::InvalidArgument)?;
    let low = regs.read_u64(offset)?;
    let high = regs.read_u64(offset + 8)?;
    Ok(Some(FaultRecord::from_raw(low, high)))
}

/// Clear the pending fault bits in `FSTS`.
pub fn clear_faults<M: MmioAccess + ?Sized>(regs: &mut M) -> KernelResult<()> {
    let pending = regs.read_u32(regs::FSTS)?;
    regs.write_u32(regs::FSTS, pending & (FSTS_FAULT | FSTS_PPF | FSTS_AFF))?;
    Ok(())
}

/// Submit a global IOTLB invalidation and wait for `ICS.IWC`.
///
/// The invalidation queue page is allocated from `memory` and retained by the
/// hardware pointer; it is not freed here.
pub fn invalidate_iotlb_global<M: MmioAccess, P: VtdMemory>(
    regs: &mut M,
    memory: &mut P,
    info: &VtdInfo,
) -> KernelResult<()> {
    if !info.supports_qi() {
        return Err(KernelError::NotSupported);
    }
    let queue = alloc_page(memory)?;

    let gcmd = regs.read_u32(regs::GCMD)?;
    regs.write_u32(regs::GCMD, gcmd | GCMD_QIE)?;
    regs.write_u64(regs::IQA, queue.get())?;
    regs.write_u32(regs::IQH, 0)?;
    regs.write_u32(regs::IQT, 0)?;

    let descriptor = QinvalDescriptor::iotlb_global();
    memory.write(queue, &descriptor.encode())?;
    regs.write_u32(regs::IQT, 1)?;

    let ccmd = regs.read_u64(regs::CCMD)?;
    regs.write_u64(regs::CCMD, ccmd | CCMD_ICC)?;

    if !poll_bit(regs, regs::ICS, ICS_IWC, INVALIDATION_TIMEOUT_ITERATIONS)? {
        return Err(KernelError::Timeout);
    }
    if regs.read_u32(regs::ICS)? & ICS_ITE != 0 {
        return Err(KernelError::Timeout);
    }
    Ok(())
}

fn poll_bit<M: MmioAccess + ?Sized>(
    regs: &M,
    offset: usize,
    mask: u32,
    iterations: u32,
) -> KernelResult<bool> {
    for _ in 0..iterations {
        if regs.read_u32(offset)? & mask != 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn validate_ranges(ranges: &[PhysRange], info: &VtdInfo) -> KernelResult<()> {
    let limit = info.identity_address_limit();
    for (index, range) in ranges.iter().enumerate() {
        if range.len == 0
            || range.start & (SLPT_PAGE_SIZE - 1) != 0
            || range.len & (SLPT_PAGE_SIZE - 1) != 0
        {
            return Err(KernelError::InvalidArgument);
        }
        let end = range
            .start
            .checked_add(range.len)
            .ok_or(KernelError::InvalidArgument)?;
        if end > limit {
            return Err(KernelError::InvalidArgument);
        }
        for other in &ranges[..index] {
            let other_end = other
                .start
                .checked_add(other.len)
                .ok_or(KernelError::InvalidArgument)?;
            if range.start < other_end && other.start < end {
                return Err(KernelError::InvalidArgument);
            }
        }
    }
    Ok(())
}

fn alloc_page<M: VtdMemory>(memory: &mut M) -> KernelResult<PhysAddr> {
    let phys = memory.alloc_zeroed_page()?;
    if phys.get() & (SLPT_PAGE_SIZE - 1) != 0 || phys.get() & !PHYS_4K_MASK != 0 {
        let _ = memory.free_page(phys);
        return Err(KernelError::Corrupted);
    }
    Ok(phys)
}

fn table_slot(base: PhysAddr, index: usize, stride: u64) -> KernelResult<PhysAddr> {
    let offset = (index as u64)
        .checked_mul(stride)
        .ok_or(KernelError::InvalidArgument)?;
    let address = base
        .get()
        .checked_add(offset)
        .ok_or(KernelError::InvalidArgument)?;
    Ok(PhysAddr::new(address))
}

fn root_slot(table: PhysAddr, index: usize) -> KernelResult<PhysAddr> {
    if index >= ROOT_ENTRIES {
        return Err(KernelError::InvalidArgument);
    }
    table_slot(table, index, ROOT_ENTRY_SIZE as u64)
}

fn context_slot(table: PhysAddr, index: usize) -> KernelResult<PhysAddr> {
    if index >= CONTEXT_ENTRIES {
        return Err(KernelError::InvalidArgument);
    }
    table_slot(table, index, CONTEXT_ENTRY_SIZE as u64)
}

/// Context-table index for a source ID. The root entry selects the bus, so
/// only the device/function byte is used here.
const fn context_index(sid: u16) -> usize {
    (sid & 0xff) as usize
}

fn irt_slot(irta_phys: PhysAddr, entries: usize, index: usize) -> KernelResult<PhysAddr> {
    if !(IRT_MIN_ENTRIES..=IRT_MAX_ENTRIES).contains(&entries)
        || !entries.is_power_of_two()
        || index >= entries
    {
        return Err(KernelError::InvalidArgument);
    }
    let base = irta_phys.get();
    if base & (IRT_ALIGNMENT - 1) != 0 || base & !PHYS_4K_MASK != 0 {
        return Err(KernelError::InvalidArgument);
    }
    table_slot(irta_phys, index, IRTE_SIZE as u64)
}

fn slpt_slot(table: PhysAddr, index: usize) -> KernelResult<PhysAddr> {
    if index >= SLPT_ENTRIES {
        return Err(KernelError::InvalidArgument);
    }
    table_slot(table, index, SLPT_ENTRY_SIZE as u64)
}

fn read_root_entry<M: VtdMemory + ?Sized>(
    memory: &M,
    table: PhysAddr,
    index: usize,
) -> KernelResult<RootEntry> {
    let mut bytes = [0u8; ROOT_ENTRY_SIZE];
    memory.read(root_slot(table, index)?, &mut bytes)?;
    Ok(RootEntry::decode(&bytes))
}

fn write_root_entry<M: VtdMemory + ?Sized>(
    memory: &mut M,
    table: PhysAddr,
    index: usize,
    entry: RootEntry,
) -> KernelResult<()> {
    memory.write(root_slot(table, index)?, &entry.encode())
}

fn read_context_entry<M: VtdMemory + ?Sized>(
    memory: &M,
    table: PhysAddr,
    index: usize,
) -> KernelResult<ContextEntry> {
    let mut bytes = [0u8; CONTEXT_ENTRY_SIZE];
    memory.read(context_slot(table, index)?, &mut bytes)?;
    Ok(ContextEntry::decode(&bytes))
}

fn write_context_entry<M: VtdMemory + ?Sized>(
    memory: &mut M,
    table: PhysAddr,
    index: usize,
    entry: ContextEntry,
) -> KernelResult<()> {
    memory.write(context_slot(table, index)?, &entry.encode())
}

fn read_slpt_entry<M: VtdMemory + ?Sized>(
    memory: &M,
    table: PhysAddr,
    index: usize,
) -> KernelResult<SlptEntry> {
    let mut bytes = [0u8; SLPT_ENTRY_SIZE];
    memory.read(slpt_slot(table, index)?, &mut bytes)?;
    Ok(SlptEntry::decode(&bytes))
}

fn write_slpt_entry<M: VtdMemory + ?Sized>(
    memory: &mut M,
    table: PhysAddr,
    index: usize,
    entry: SlptEntry,
) -> KernelResult<()> {
    memory.write(slpt_slot(table, index)?, &entry.encode())
}

fn ensure_child<M: VtdMemory>(
    memory: &mut M,
    table: PhysAddr,
    index: usize,
) -> KernelResult<PhysAddr> {
    let entry = read_slpt_entry(memory, table, index)?;
    if entry.is_present() {
        if entry.is_huge() {
            return Err(KernelError::Corrupted);
        }
        return Ok(entry.address());
    }
    let child = alloc_page(memory)?;
    if let Err(error) = write_slpt_entry(memory, table, index, SlptEntry::table(child)) {
        let _ = memory.free_page(child);
        return Err(error);
    }
    Ok(child)
}

fn build_slpt<M: VtdMemory>(memory: &mut M, ranges: &[PhysRange]) -> KernelResult<PhysAddr> {
    let root = alloc_page(memory)?;
    if let Err(error) = fill_slpt(memory, root, ranges) {
        let _ = release_slpt(memory, root);
        return Err(error);
    }
    Ok(root)
}

fn fill_slpt<M: VtdMemory>(
    memory: &mut M,
    root: PhysAddr,
    ranges: &[PhysRange],
) -> KernelResult<()> {
    for range in ranges {
        let end = range
            .start
            .checked_add(range.len)
            .ok_or(KernelError::InvalidArgument)?;
        let mut cursor = range.start;
        while cursor < end {
            let huge_base = cursor & !(SLPT_HUGE_PAGE_SIZE - 1);
            let huge_end = huge_base
                .checked_add(SLPT_HUGE_PAGE_SIZE)
                .ok_or(KernelError::InvalidArgument)?;
            let pdpt = ensure_child(memory, root, ((cursor >> 39) & 0x1ff) as usize)?;
            let pd = ensure_child(memory, pdpt, ((cursor >> 30) & 0x1ff) as usize)?;
            let pd_index = ((cursor >> 21) & 0x1ff) as usize;
            let stop = end.min(huge_end);

            if cursor == huge_base && stop == huge_end {
                let existing = read_slpt_entry(memory, pd, pd_index)?;
                if existing.is_present() {
                    return Err(KernelError::Corrupted);
                }
                write_slpt_entry(
                    memory,
                    pd,
                    pd_index,
                    SlptEntry::huge(PhysAddr::new(huge_base)),
                )?;
                cursor = huge_end;
                continue;
            }

            let pd_entry = read_slpt_entry(memory, pd, pd_index)?;
            let pt = if pd_entry.is_present() {
                if pd_entry.is_huge() {
                    return Err(KernelError::Corrupted);
                }
                pd_entry.address()
            } else {
                let pt = alloc_page(memory)?;
                if let Err(error) = write_slpt_entry(memory, pd, pd_index, SlptEntry::table(pt)) {
                    let _ = memory.free_page(pt);
                    return Err(error);
                }
                pt
            };

            let mut page = cursor;
            while page < stop {
                let index = ((page >> 12) & 0x1ff) as usize;
                let existing = read_slpt_entry(memory, pt, index)?;
                if existing.is_present() {
                    return Err(KernelError::Corrupted);
                }
                write_slpt_entry(memory, pt, index, SlptEntry::page(PhysAddr::new(page)))?;
                page += SLPT_PAGE_SIZE;
            }
            cursor = stop;
        }
    }
    Ok(())
}

fn release_slpt<M: VtdMemory>(memory: &mut M, root: PhysAddr) -> KernelResult<()> {
    release_slpt_level(memory, root, 0)?;
    memory.free_page(root)
}

fn release_slpt_level<M: VtdMemory>(
    memory: &mut M,
    table: PhysAddr,
    depth: usize,
) -> KernelResult<()> {
    for index in 0..SLPT_ENTRIES {
        let entry = read_slpt_entry(memory, table, index)?;
        if !entry.is_present() {
            continue;
        }
        match depth {
            0 | 1 => {
                let child = entry.address();
                release_slpt_level(memory, child, depth + 1)?;
                memory.free_page(child)?;
            }
            2 if !entry.is_huge() => {
                let child = entry.address();
                release_slpt_level(memory, child, depth + 1)?;
                memory.free_page(child)?;
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{align_of, offset_of, size_of};
    use core::sync::atomic::{AtomicU64, Ordering};
    use kernel_core::mmio::MmioRegion;
    use std::collections::BTreeMap;
    use std::vec::Vec;

    const TEST_VERSION: u32 = 0x0010;
    const TEST_CAP: u64 = 3
        | (47 << CAP_MGAW_SHIFT)
        | (4 << CAP_SAGAW_SHIFT)
        | (4 << CAP_FRO_SHIFT)
        | (3 << CAP_NFR_SHIFT);
    const TEST_ECAP: u64 = ECAP_QI | ECAP_IR;

    static NEXT_MMIO: AtomicU64 = AtomicU64::new(0x1000);

    struct TestMemory {
        next: u64,
        pages: BTreeMap<u64, Vec<u8>>,
        limit: usize,
        allocations: usize,
        frees: usize,
    }

    impl TestMemory {
        fn new() -> Self {
            Self {
                next: 0x10_0000,
                pages: BTreeMap::new(),
                limit: usize::MAX,
                allocations: 0,
                frees: 0,
            }
        }

        fn with_limit(limit: usize) -> Self {
            Self {
                limit,
                ..Self::new()
            }
        }

        fn resident_pages(&self) -> usize {
            self.pages.len()
        }
    }

    impl VtdMemory for TestMemory {
        fn alloc_zeroed_page(&mut self) -> KernelResult<PhysAddr> {
            if self.pages.len() >= self.limit {
                return Err(KernelError::NoMemory);
            }
            let phys = self.next;
            self.next = self.next.checked_add(SLPT_PAGE_SIZE).unwrap();
            self.pages
                .insert(phys, std::vec![0u8; SLPT_PAGE_SIZE as usize]);
            self.allocations += 1;
            Ok(PhysAddr::new(phys))
        }

        fn free_page(&mut self, phys: PhysAddr) -> KernelResult<()> {
            if self.pages.remove(&phys.get()).is_some() {
                self.frees += 1;
                Ok(())
            } else {
                Err(KernelError::NotFound)
            }
        }

        fn write(&mut self, phys: PhysAddr, data: &[u8]) -> KernelResult<()> {
            let mut address = phys.get();
            let mut remaining = data;
            while !remaining.is_empty() {
                let base = address & !(SLPT_PAGE_SIZE - 1);
                let offset = (address & (SLPT_PAGE_SIZE - 1)) as usize;
                let page = self.pages.get_mut(&base).ok_or(KernelError::NotFound)?;
                let take = core::cmp::min(page.len() - offset, remaining.len());
                page[offset..offset + take].copy_from_slice(&remaining[..take]);
                remaining = &remaining[take..];
                address = address
                    .checked_add(take as u64)
                    .ok_or(KernelError::InvalidArgument)?;
            }
            Ok(())
        }

        fn read(&self, phys: PhysAddr, out: &mut [u8]) -> KernelResult<()> {
            let mut address = phys.get();
            let mut filled = 0;
            while filled < out.len() {
                let base = address & !(SLPT_PAGE_SIZE - 1);
                let offset = (address & (SLPT_PAGE_SIZE - 1)) as usize;
                let page = self.pages.get(&base).ok_or(KernelError::NotFound)?;
                let take = core::cmp::min(page.len() - offset, out.len() - filled);
                out[filled..filled + take].copy_from_slice(&page[offset..offset + take]);
                filled += take;
                address = address
                    .checked_add(take as u64)
                    .ok_or(KernelError::InvalidArgument)?;
            }
            Ok(())
        }
    }

    fn test_regs() -> MmioRegion {
        let phys = NEXT_MMIO.fetch_add(0x2000, Ordering::Relaxed);
        MmioRegion::test_buffer(PhysAddr::new(phys), 0x2000).expect("test MMIO")
    }

    fn program_info(regs: &mut MmioRegion, cap: u64, ecap: u64) {
        regs.write_u32(regs::VER, TEST_VERSION).unwrap();
        regs.write_u64(regs::CAP, cap).unwrap();
        regs.write_u64(regs::ECAP, ecap).unwrap();
    }

    fn configured_regs(cap: u64) -> (MmioRegion, VtdInfo) {
        let mut regs = test_regs();
        program_info(&mut regs, cap, TEST_ECAP);
        let info = VtdInfo::probe(&regs).unwrap();
        (regs, info)
    }

    fn cap_with_nd(nd: u64) -> u64 {
        (TEST_CAP & !CAP_ND_MASK) | nd
    }

    fn root_context(memory: &TestMemory, root: PhysAddr, bus: usize) -> PhysAddr {
        read_root_entry(memory, root, bus).unwrap().context_table()
    }

    fn walk_slpt(memory: &TestMemory, root: PhysAddr, address: u64) -> [SlptEntry; 4] {
        let l0 = read_slpt_entry(memory, root, ((address >> 39) & 0x1ff) as usize).unwrap();
        let l1 = read_slpt_entry(memory, l0.address(), ((address >> 30) & 0x1ff) as usize).unwrap();
        let l2 = read_slpt_entry(memory, l1.address(), ((address >> 21) & 0x1ff) as usize).unwrap();
        if l2.is_huge() {
            return [l0, l1, l2, SlptEntry::default()];
        }
        let l3 = read_slpt_entry(memory, l2.address(), ((address >> 12) & 0x1ff) as usize).unwrap();
        [l0, l1, l2, l3]
    }

    #[test]
    fn probe_decodes_capabilities() {
        let (regs, info) = configured_regs(TEST_CAP);
        assert_eq!(info.version(), TEST_VERSION);
        assert_eq!(info.cap(), TEST_CAP);
        assert_eq!(info.ecap(), TEST_ECAP);
        assert_eq!(info.nd(), 3);
        assert_eq!(info.domain_count(), 16);
        assert_eq!(info.mgaw(), 47);
        assert_eq!(info.sagaw(), 4);
        assert!(info.supports_48bit());
        assert_eq!(info.fault_record_offset(), 0x40);
        assert_eq!(info.fault_record_count(), 4);
        assert!(info.supports_qi());
        assert!(info.supports_ir());
        assert_eq!(
            VtdInfo::probe(&regs).unwrap(),
            VtdInfo::new(TEST_VERSION, TEST_CAP, TEST_ECAP)
        );
    }

    #[test]
    fn root_entry_layout() {
        assert_eq!(size_of::<RootEntry>(), ROOT_ENTRY_SIZE);
        assert_eq!(align_of::<RootEntry>(), 8);
        assert_eq!(offset_of!(RootEntry, low), 0);
        assert_eq!(offset_of!(RootEntry, high), 8);

        let context_table = PhysAddr::new(0x1234_5000);
        let entry = RootEntry::new(context_table);
        assert!(entry.is_present());
        assert_eq!(entry.context_table(), context_table);
        assert_eq!(entry.low & 0xfff, RootEntry::PRESENT);
        assert_eq!(entry.high, 0);
        assert_eq!(RootEntry::decode(&entry.encode()), entry);
        assert!(!RootEntry::default().is_present());

        let raw = RootEntry::from_raw(0x1000, 0xaaaa);
        assert_eq!(RootEntry::decode(&raw.encode()), raw);
    }

    #[test]
    fn context_entry_layout() {
        assert_eq!(size_of::<ContextEntry>(), CONTEXT_ENTRY_SIZE);
        assert_eq!(align_of::<ContextEntry>(), 8);
        assert_eq!(offset_of!(ContextEntry, low), 0);
        assert_eq!(offset_of!(ContextEntry, high), 8);

        let asr = PhysAddr::new(0xfeed_f000);
        let domain = DomainId::new(0xabcd);
        let entry = ContextEntry::for_domain(domain, asr);
        assert!(entry.is_present());
        assert!(!entry.fault_processing_disabled());
        assert_eq!(entry.translation_type(), 0);
        assert_eq!(entry.address_width(), 2);
        assert_eq!(entry.low & 0x7 << 2, 0);
        assert_eq!(entry.address_space_root(), asr);
        assert_eq!(entry.domain_id(), domain);
        assert_eq!(entry.high, (0xabcd << 8) | 2);
        assert_eq!(ContextEntry::decode(&entry.encode()), entry);

        let fpd = ContextEntry::new(true, true, 0, 2, asr, domain);
        assert!(fpd.fault_processing_disabled());
        assert!(!ContextEntry::new(false, false, 0, 2, asr, domain).is_present());
    }

    #[test]
    fn slpt_entry_layout() {
        assert_eq!(size_of::<SlptEntry>(), SLPT_ENTRY_SIZE);
        assert_eq!(align_of::<SlptEntry>(), 8);

        let phys = PhysAddr::new(0x2_0000);
        let table = SlptEntry::table(phys);
        assert!(table.is_present());
        assert!(table.is_writable());
        assert!(!table.is_huge());
        assert_eq!(table.address(), phys);
        assert_eq!(table.0 & 0xfff, SlptEntry::READ | SlptEntry::WRITE);

        let huge = SlptEntry::huge(phys);
        assert!(huge.is_huge());
        assert_eq!(
            huge.0 & 0xfff,
            SlptEntry::READ | SlptEntry::WRITE | SlptEntry::HUGE
        );

        let page = SlptEntry::page(phys);
        assert!(page.is_present());
        assert!(!page.is_huge());
        assert_eq!(SlptEntry::decode(&page.encode()), page);
    }

    #[test]
    fn fault_record_layout() {
        assert_eq!(size_of::<FaultRecord>(), FAULT_RECORD_SIZE);
        assert_eq!(align_of::<FaultRecord>(), 8);
        assert_eq!(offset_of!(FaultRecord, low), 0);
        assert_eq!(offset_of!(FaultRecord, high), 8);

        let address = PhysAddr::new(0xdead_b000);
        let record = FaultRecord::new(0x1234, 0x2f, address);
        assert_eq!(record.low, 0x1234 << 48 | 0x2f << 24);
        assert_eq!(record.high, address.get());
        assert_eq!(record.source_id(), 0x1234);
        assert_eq!(record.reason(), 0x2f);
        assert_eq!(record.page_address(), address);
        assert_eq!(FaultRecord::decode(&record.encode()), record);
    }

    #[test]
    fn qinval_descriptor_layout() {
        assert_eq!(size_of::<QinvalDescriptor>(), QINVAL_DESCRIPTOR_SIZE);
        assert_eq!(align_of::<QinvalDescriptor>(), 8);
        assert_eq!(offset_of!(QinvalDescriptor, low), 0);
        assert_eq!(offset_of!(QinvalDescriptor, high), 8);

        let cc = QinvalDescriptor::context_cache_global();
        assert_eq!(cc.descriptor_type(), QI_TYPE_CONTEXT_CACHE);
        assert_eq!(cc.low & 0x30, 1 << 4);

        let global = QinvalDescriptor::iotlb_global();
        assert_eq!(global.descriptor_type(), QI_TYPE_IOTLB);
        assert_eq!(global.low & 0x30, 1 << 4);
        assert_eq!(global.high, 0);

        let domain = QinvalDescriptor::iotlb_domain(DomainId::new(0xbeef));
        assert_eq!(domain.descriptor_type(), QI_TYPE_IOTLB);
        assert_eq!((domain.low >> QI_DOMAIN_SHIFT) & 0xffff, 0xbeef);

        let page = QinvalDescriptor::iotlb_page(DomainId::new(7), PhysAddr::new(0x1234_5000), 9);
        assert_eq!(page.descriptor_type(), QI_TYPE_IOTLB);
        assert_eq!(page.low & 0x30, 3 << 4);
        assert_eq!(page.high, 0x1234_5000 | 9);

        let interrupt = QinvalDescriptor::interrupt_entry();
        assert_eq!(interrupt.descriptor_type(), QI_TYPE_INTERRUPT_ENTRY);

        let wait = QinvalDescriptor::wait(0xabcd, PhysAddr::new(0x4000));
        assert_eq!(wait.descriptor_type(), QI_TYPE_WAIT);
        assert_eq!((wait.low >> QI_WAIT_DATA_SHIFT) as u32, 0xabcd);
        assert_eq!(wait.high, 0x4000);
        assert_eq!(QinvalDescriptor::decode(&wait.encode()), wait);
    }

    #[test]
    fn identity_maps_four_kib_pages() {
        let (_regs, info) = configured_regs(TEST_CAP);
        let mut memory = TestMemory::new();
        let ranges = [PhysRange::new(0x3000, 0x2000)];
        let domain = IommuDomain::identity(&mut memory, DomainId::new(1), &ranges, &info).unwrap();

        assert_eq!(domain.domain_id(), DomainId::new(1));
        assert_eq!(memory.allocations, 6);

        let context_table = root_context(&memory, domain.root_table(), 0);
        for bus in 0..ROOT_ENTRIES {
            let entry = read_root_entry(&memory, domain.root_table(), bus).unwrap();
            assert!(entry.is_present());
            assert_eq!(entry.context_table(), context_table);
        }

        let context = read_context_entry(&memory, context_table, 0).unwrap();
        assert!(context.is_present());
        assert_eq!(context.domain_id(), DomainId::new(1));
        assert_eq!(context.address_width(), 2);
        assert_eq!(context.translation_type(), 0);
        assert_eq!(context.address_space_root(), domain.slpt_root());
        for index in 0..CONTEXT_ENTRIES {
            assert_eq!(
                read_context_entry(&memory, context_table, index).unwrap(),
                context
            );
        }

        let levels = walk_slpt(&memory, domain.slpt_root(), 0x3000);
        for level in &levels[..3] {
            assert!(level.is_present());
            assert!(level.is_writable());
            assert!(!level.is_huge());
        }
        assert!(levels[3].is_present());
        assert!(levels[3].is_writable());
        assert!(!levels[3].is_huge());
        assert_eq!(levels[3].address(), PhysAddr::new(0x3000));
        assert_eq!(
            read_slpt_entry(&memory, levels[2].address(), 4)
                .unwrap()
                .address(),
            PhysAddr::new(0x4000)
        );

        assert_eq!(domain.teardown(&mut memory), Ok(()));
        assert_eq!(memory.resident_pages(), 0);
        assert_eq!(memory.frees, memory.allocations);
    }

    #[test]
    fn identity_uses_two_mib_huge_pages() {
        let (_regs, info) = configured_regs(TEST_CAP);
        let mut memory = TestMemory::new();
        let ranges = [PhysRange::new(0x40_0000, 0x40_0000)];
        let domain = IommuDomain::identity(&mut memory, DomainId::new(2), &ranges, &info).unwrap();

        assert_eq!(memory.allocations, 5);
        let levels = walk_slpt(&memory, domain.slpt_root(), 0x40_0000);
        assert!(!levels[0].is_huge());
        assert!(!levels[1].is_huge());
        assert!(levels[2].is_present());
        assert!(levels[2].is_huge());
        assert_eq!(levels[2].address(), PhysAddr::new(0x40_0000));

        let pdpt = levels[0].address();
        let pd = read_slpt_entry(&memory, pdpt, 0).unwrap().address();
        assert_eq!(
            read_slpt_entry(&memory, pd, 2).unwrap(),
            SlptEntry::huge(PhysAddr::new(0x40_0000))
        );
        assert_eq!(
            read_slpt_entry(&memory, pd, 3).unwrap(),
            SlptEntry::huge(PhysAddr::new(0x60_0000))
        );
        assert_eq!(memory.allocations, memory.frees + memory.resident_pages());
    }

    #[test]
    fn identity_rejects_overlapping_and_unaligned_ranges() {
        let (_regs, info) = configured_regs(TEST_CAP);
        let mut memory = TestMemory::new();
        let overlapping = [
            PhysRange::new(0x1000, 0x2000),
            PhysRange::new(0x2000, 0x2000),
        ];
        assert_eq!(
            IommuDomain::identity(&mut memory, DomainId::new(0), &overlapping, &info),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(memory.allocations, 0);

        let unaligned = [PhysRange::new(0x1100, 0x1000)];
        assert_eq!(
            IommuDomain::identity(&mut memory, DomainId::new(0), &unaligned, &info),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(memory.allocations, 0);

        let adjacent = [
            PhysRange::new(0x1000, 0x1000),
            PhysRange::new(0x2000, 0x1000),
        ];
        assert!(IommuDomain::identity(&mut memory, DomainId::new(0), &adjacent, &info).is_ok());
    }

    #[test]
    fn identity_validates_domain_against_nd() {
        let (_regs, info) = configured_regs(cap_with_nd(1));
        assert_eq!(info.domain_count(), 4);
        let mut memory = TestMemory::new();
        let ranges = [PhysRange::new(0x20_0000, 0x20_0000)];
        assert_eq!(
            IommuDomain::identity(&mut memory, DomainId::new(4), &ranges, &info),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(memory.allocations, 0);
        assert!(IommuDomain::identity(&mut memory, DomainId::new(3), &ranges, &info).is_ok());
    }

    #[test]
    fn identity_rolls_back_on_out_of_memory() {
        let (_regs, info) = configured_regs(TEST_CAP);
        let mut memory = TestMemory::with_limit(4);
        let ranges = [PhysRange::new(0x20_0000, 0x20_0000)];
        assert_eq!(
            IommuDomain::identity(&mut memory, DomainId::new(0), &ranges, &info),
            Err(KernelError::NoMemory)
        );
        assert_eq!(memory.allocations, 4);
        assert_eq!(memory.frees, 4);
        assert_eq!(memory.resident_pages(), 0);
    }

    #[test]
    fn program_passthrough_end_to_end() {
        let mut regs = test_regs();
        program_info(&mut regs, TEST_CAP, TEST_ECAP);
        regs.write_u32(regs::GSTS, GSTS_TES).unwrap();
        let mut memory = TestMemory::new();
        let ranges = [PhysRange::new(0x20_0000, 0x20_0000)];

        let domain = program_passthrough(&mut regs, &mut memory, &ranges).unwrap();

        assert_eq!(domain.domain_id(), DomainId::new(0));
        assert_eq!(domain.root_table().get() & 0xfff, 0);
        assert_eq!(
            regs.read_u64(regs::RTADDR).unwrap(),
            domain.root_table().get()
        );
        let gcmd = regs.read_u32(regs::GCMD).unwrap();
        assert_eq!(gcmd & (GCMD_TE | GCMD_SRTP), GCMD_TE | GCMD_SRTP);
        assert_eq!(regs.read_u32(regs::GSTS).unwrap(), GSTS_TES);

        let context_table = domain.context_table();
        for bus in 0..ROOT_ENTRIES {
            let entry = read_root_entry(&memory, domain.root_table(), bus).unwrap();
            assert!(entry.is_present());
            assert_eq!(entry.context_table(), context_table);
        }
        for index in 0..CONTEXT_ENTRIES {
            let entry = read_context_entry(&memory, context_table, index).unwrap();
            assert!(entry.is_present());
            assert_eq!(entry.domain_id(), DomainId::new(0));
            assert_eq!(entry.address_space_root(), domain.slpt_root());
        }
        assert!(walk_slpt(&memory, domain.slpt_root(), 0x20_0000)[2].is_huge());
        assert_eq!(memory.allocations, 5);
    }

    #[test]
    fn enable_times_out_without_tes() {
        let (mut regs, info) = configured_regs(TEST_CAP);
        let root = PhysAddr::new(0x100_0000);
        assert_eq!(enable(&mut regs, root, &info), Err(KernelError::Timeout));
        assert_eq!(regs.read_u64(regs::RTADDR).unwrap(), root.get());
        let gcmd = regs.read_u32(regs::GCMD).unwrap();
        assert_eq!(gcmd & (GCMD_TE | GCMD_SRTP), GCMD_TE | GCMD_SRTP);
        assert_eq!(regs.read_u32(regs::GSTS).unwrap(), 0);
    }

    #[test]
    fn disable_clears_translation() {
        let (mut regs, info) = configured_regs(TEST_CAP);
        regs.write_u32(regs::GSTS, GSTS_TES).unwrap();
        let root = PhysAddr::new(0x100_0000);
        enable(&mut regs, root, &info).unwrap();
        regs.write_u32(regs::GCMD, regs.read_u32(regs::GCMD).unwrap() | GCMD_QIE)
            .unwrap();
        disable(&mut regs).unwrap();
        let gcmd = regs.read_u32(regs::GCMD).unwrap();
        assert_eq!(gcmd & GCMD_TE, 0);
        assert_eq!(gcmd & GCMD_QIE, 0);
        assert_ne!(gcmd & GCMD_SRTP, 0);
    }

    #[test]
    fn read_fault_decodes_record_and_clears() {
        let (mut regs, info) = configured_regs(TEST_CAP);
        assert_eq!(read_fault(&regs, &info), Ok(None));
        assert_eq!(fault_count(&regs), Ok(0));

        let record = FaultRecord::new(0x1234, 0x2f, PhysAddr::new(0xdead_b000));
        let offset = info.fault_record_offset() as usize + FAULT_RECORD_SIZE;
        regs.write_u64(offset, record.low).unwrap();
        regs.write_u64(offset + 8, record.high).unwrap();
        regs.write_u32(regs::FSTS, FSTS_FAULT | (1 << FSTS_FRI_SHIFT))
            .unwrap();

        assert_eq!(fault_count(&regs), Ok(2));
        let decoded = read_fault(&regs, &info).unwrap().expect("fault record");
        assert_eq!(decoded, record);
        assert_eq!(decoded.source_id(), 0x1234);
        assert_eq!(decoded.reason(), 0x2f);
        assert_eq!(decoded.page_address(), PhysAddr::new(0xdead_b000));

        clear_faults(&mut regs).unwrap();
        assert_eq!(regs.read_u32(regs::FSTS).unwrap() & FSTS_FAULT, FSTS_FAULT);
    }

    #[test]
    fn fault_index_out_of_range_is_corrupted() {
        let (mut regs, info) = configured_regs(TEST_CAP);
        regs.write_u32(regs::FSTS, FSTS_FAULT | (4 << FSTS_FRI_SHIFT))
            .unwrap();
        assert_eq!(read_fault(&regs, &info), Err(KernelError::Corrupted));
    }

    #[test]
    fn invalidate_iotlb_global_writes_descriptor_and_times_out() {
        let (mut regs, info) = configured_regs(TEST_CAP);
        let mut memory = TestMemory::new();
        assert_eq!(
            invalidate_iotlb_global(&mut regs, &mut memory, &info),
            Err(KernelError::Timeout)
        );

        let queue = regs.read_u64(regs::IQA).unwrap();
        assert_eq!(queue & 0xfff, 0);
        assert_eq!(regs.read_u32(regs::IQH).unwrap(), 0);
        assert_eq!(regs.read_u32(regs::IQT).unwrap(), 1);
        assert_ne!(regs.read_u32(regs::GCMD).unwrap() & GCMD_QIE, 0);
        assert_ne!(regs.read_u64(regs::CCMD).unwrap() & CCMD_ICC, 0);

        let mut bytes = [0u8; QINVAL_DESCRIPTOR_SIZE];
        memory
            .read(PhysAddr::new(queue), &mut bytes)
            .expect("queue page");
        let descriptor = QinvalDescriptor::decode(&bytes);
        assert_eq!(descriptor, QinvalDescriptor::iotlb_global());
        assert_eq!(descriptor.descriptor_type(), QI_TYPE_IOTLB);
        assert_eq!(memory.allocations, 1);
    }

    #[test]
    fn invalidate_iotlb_requires_qi() {
        let (mut regs, info) = configured_regs(TEST_CAP);
        let info = VtdInfo::new(info.version(), info.cap(), 0);
        let mut memory = TestMemory::new();
        assert_eq!(
            invalidate_iotlb_global(&mut regs, &mut memory, &info),
            Err(KernelError::NotSupported)
        );
        assert_eq!(memory.allocations, 0);
    }

    #[test]
    fn irt_entry_layout() {
        assert_eq!(size_of::<IrtEntry>(), IRTE_SIZE);
        assert_eq!(align_of::<IrtEntry>(), 8);
        assert_eq!(offset_of!(IrtEntry, low), 0);
        assert_eq!(offset_of!(IrtEntry, high), 8);

        let entry = IrtEntry::for_msi(0x0010, 0x50, 3);
        assert!(entry.is_present());
        assert!(!entry.fault_processing_disabled());
        assert_eq!(entry.vector(), 0x50);
        assert_eq!(entry.low & IrtEntry::VECTOR_MASK, 0x50 << 16);
        assert_eq!(entry.destination(), 3 << 8);
        assert_eq!(entry.destination_apic_id(), 3);
        assert_eq!(entry.source_id(), 0x0010);
        assert_eq!(entry.source_id_qualifier(), IrtEntry::SQ_FULL);
        assert_eq!(entry.source_id_validation(), IrtEntry::SVT_ALL);
        assert_eq!(entry.high, 0x0010 | (1 << 18));
        assert_eq!(entry.low & 0xff, IrtEntry::PRESENT);
        assert_eq!(entry.low & (0x3 << IrtEntry::DEST_MODE_SHIFT), 0);
        assert_eq!(entry.low & (0x7 << IrtEntry::DELIVERY_MODE_SHIFT), 0);
        assert_eq!(entry.low & (1 << IrtEntry::MODE_SHIFT), 0);
        assert_eq!(IrtEntry::decode(&entry.encode()), entry);

        let raw = IrtEntry::new(false, true, IrtEntry::SVT_BUS, 2, 0xbeef, 0xaa, 0x1234_5678);
        assert!(!raw.is_present());
        assert!(raw.fault_processing_disabled());
        assert_eq!(raw.vector(), 0xaa);
        assert_eq!(raw.destination(), 0x1234_5678);
        assert_eq!(raw.source_id(), 0xbeef);
        assert_eq!(raw.source_id_validation(), IrtEntry::SVT_BUS);
        assert_eq!(raw.source_id_qualifier(), 2);
        assert_eq!(raw.high & IrtEntry::SVT_MASK, 2 << IrtEntry::SVT_SHIFT);
        assert_eq!(raw.high & IrtEntry::SQ_MASK, 2 << IrtEntry::SQ_SHIFT);
        assert_eq!(IrtEntry::decode(&raw.encode()), raw);
    }

    #[test]
    fn msi_remap_message_layout() {
        assert_eq!(msi_address_for_handle(0), 0xfee0_0018);
        assert_eq!(msi_address_for_handle(1), 0xfee0_0038);
        assert_eq!(msi_address_for_handle(0x20), 0xfee0_0418);
        assert_eq!(msi_address_for_handle(0x8000), 0xfee0_001c);
        assert_eq!(
            msi_address_for_handle(0xffff),
            0xfee0_0018 | (0x7fff << 5) | 4
        );
        assert_eq!(msi_address_for_handle(0xffff), 0xfeef_fffc);
        assert_eq!(msi_data_for_handle(7), 0);
        assert_eq!(msi_data_for_subhandle(3), 3);
    }

    #[test]
    fn handle_table_allocates_and_frees() {
        let mut table: HandleTable<2> = HandleTable::new();
        assert_eq!(table.allocate_handle(), Some(1));
        assert_eq!(table.allocate_handle(), Some(2));
        assert_eq!(table.allocate_handle(), None);
        assert_eq!(table.allocated(), 2);
        assert!(table.is_allocated(1));
        assert!(!table.is_allocated(0));
        assert!(!table.is_allocated(3));

        assert_eq!(table.free_handle(1), Ok(()));
        assert!(!table.is_allocated(1));
        assert_eq!(table.free_handle(1), Err(KernelError::NotFound));
        assert_eq!(table.free_handle(0), Err(KernelError::InvalidArgument));
        assert_eq!(table.free_handle(3), Err(KernelError::InvalidArgument));
        assert_eq!(table.allocate_handle(), Some(1));
        assert_eq!(table.allocated(), 2);
        assert_eq!(HandleTable::<4>::default().allocated(), 0);
    }

    #[test]
    fn enable_interrupt_remapping_programs_irta_and_sirtp() {
        let (mut regs, info) = configured_regs(TEST_CAP);
        let irta = PhysAddr::new(0x40_0000);
        regs.write_u32(regs::GSTS, GSTS_IRTPS | GSTS_IRES).unwrap();
        regs.write_u32(regs::GCMD, GCMD_TE | GCMD_SRTP).unwrap();

        enable_interrupt_remapping(&mut regs, &info, irta, 32).unwrap();
        assert_eq!(regs.read_u64(regs::IRTA).unwrap(), irta.get() | 4);
        let gcmd = regs.read_u32(regs::GCMD).unwrap();
        assert_eq!(
            gcmd & (GCMD_SIRTP | GCMD_IRE | GCMD_TE | GCMD_SRTP),
            GCMD_SIRTP | GCMD_IRE | GCMD_TE | GCMD_SRTP
        );

        enable_interrupt_remapping(&mut regs, &info, irta, 2).unwrap();
        assert_eq!(regs.read_u64(regs::IRTA).unwrap(), irta.get());
        enable_interrupt_remapping(&mut regs, &info, irta, IRT_MAX_ENTRIES).unwrap();
        assert_eq!(regs.read_u64(regs::IRTA).unwrap(), irta.get() | 15);
    }

    #[test]
    fn enable_interrupt_remapping_times_out_without_status() {
        let (mut regs, info) = configured_regs(TEST_CAP);
        let irta = PhysAddr::new(0x40_0000);
        assert_eq!(
            enable_interrupt_remapping(&mut regs, &info, irta, 32),
            Err(KernelError::Timeout)
        );
        assert_eq!(regs.read_u64(regs::IRTA).unwrap(), irta.get() | 4);
        let gcmd = regs.read_u32(regs::GCMD).unwrap();
        assert_ne!(gcmd & GCMD_SIRTP, 0);
        assert_eq!(gcmd & GCMD_IRE, 0);

        let (mut regs, info) = configured_regs(TEST_CAP);
        regs.write_u32(regs::GSTS, GSTS_IRTPS).unwrap();
        assert_eq!(
            enable_interrupt_remapping(&mut regs, &info, irta, 32),
            Err(KernelError::Timeout)
        );
        let gcmd = regs.read_u32(regs::GCMD).unwrap();
        assert_ne!(gcmd & GCMD_SIRTP, 0);
        assert_ne!(gcmd & GCMD_IRE, 0);
    }

    #[test]
    fn enable_interrupt_remapping_rejects_bad_input() {
        let (mut regs, info) = configured_regs(TEST_CAP);
        let irta = PhysAddr::new(0x40_0000);
        for entries in [0, 1, 3, 48, IRT_MAX_ENTRIES + 1] {
            assert_eq!(
                enable_interrupt_remapping(&mut regs, &info, irta, entries),
                Err(KernelError::InvalidArgument)
            );
        }
        assert_eq!(
            enable_interrupt_remapping(&mut regs, &info, PhysAddr::new(0x40_0800), 32),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            enable_interrupt_remapping(&mut regs, &info, PhysAddr::new(1 << 52), 32),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(regs.read_u64(regs::IRTA).unwrap(), 0);
        assert_eq!(regs.read_u32(regs::GCMD).unwrap(), 0);

        let no_ir = VtdInfo::new(info.version(), info.cap(), info.ecap() & !ECAP_IR);
        assert_eq!(
            enable_interrupt_remapping(&mut regs, &no_ir, irta, 32),
            Err(KernelError::NotSupported)
        );
        assert_eq!(regs.read_u64(regs::IRTA).unwrap(), 0);
    }

    #[test]
    fn disable_interrupt_remapping_clears_ire() {
        let (mut regs, _info) = configured_regs(TEST_CAP);
        regs.write_u32(regs::GCMD, GCMD_TE | GCMD_SRTP | GCMD_IRE)
            .unwrap();
        disable_interrupt_remapping(&mut regs).unwrap();
        let gcmd = regs.read_u32(regs::GCMD).unwrap();
        assert_eq!(gcmd & GCMD_IRE, 0);
        assert_ne!(gcmd & GCMD_TE, 0);
        assert_ne!(gcmd & GCMD_SRTP, 0);
    }

    #[test]
    fn invalidate_context_cache_global_times_out_and_sets_ccmd() {
        let (mut regs, _info) = configured_regs(TEST_CAP);
        assert_eq!(
            invalidate_context_cache_global(&mut regs),
            Err(KernelError::Timeout)
        );
        assert_eq!(
            regs.read_u64(regs::CCMD).unwrap() & (CCMD_ICC | CCMD_GLOBAL),
            CCMD_ICC | CCMD_GLOBAL
        );
    }

    #[test]
    fn identity_for_sids_programs_only_listed_contexts() {
        let (_regs, info) = configured_regs(TEST_CAP);
        let mut memory = TestMemory::new();
        let ranges = [PhysRange::new(0x20_0000, 0x20_0000)];
        let sids = [0x0010, 0x0018];

        let domain =
            IommuDomain::identity_for_sids(&mut memory, DomainId::new(1), &ranges, &info, &sids)
                .unwrap();
        let table = domain.context_table();
        for sid in sids {
            let entry = read_context_entry(&memory, table, usize::from(sid & 0xff)).unwrap();
            assert!(entry.is_present());
            assert_eq!(entry.domain_id(), DomainId::new(1));
            assert_eq!(entry.address_space_root(), domain.slpt_root());
        }
        assert!(
            !read_context_entry(&memory, table, 0x11)
                .unwrap()
                .is_present()
        );
        assert!(
            !read_context_entry(&memory, table, 0x00)
                .unwrap()
                .is_present()
        );
        for bus in 0..ROOT_ENTRIES {
            assert_eq!(
                read_root_entry(&memory, domain.root_table(), bus)
                    .unwrap()
                    .context_table(),
                table
            );
        }

        let single =
            IommuDomain::identity_for_sid(&mut memory, DomainId::new(2), &ranges, &info, 0x00a0)
                .unwrap();
        assert!(
            read_context_entry(&memory, single.context_table(), 0xa0)
                .unwrap()
                .is_present()
        );
        assert!(
            !read_context_entry(&memory, single.context_table(), 0xa1)
                .unwrap()
                .is_present()
        );

        assert_eq!(domain.teardown(&mut memory), Ok(()));
        assert_eq!(single.teardown(&mut memory), Ok(()));
        assert_eq!(memory.resident_pages(), 0);
    }

    #[test]
    fn identity_for_sids_rejects_invalid_domains_and_empty_lists() {
        let (_regs, info) = configured_regs(cap_with_nd(1));
        let ranges = [PhysRange::new(0x20_0000, 0x20_0000)];
        let mut memory = TestMemory::new();
        assert_eq!(
            IommuDomain::identity_for_sids(
                &mut memory,
                DomainId::new(4),
                &ranges,
                &info,
                &[0x0010]
            ),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            IommuDomain::identity_for_sids(&mut memory, DomainId::new(0), &ranges, &info, &[]),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(memory.allocations, 0);
        assert!(
            IommuDomain::identity_for_sids(
                &mut memory,
                DomainId::new(3),
                &ranges,
                &info,
                &[0x0010]
            )
            .is_ok()
        );
    }

    #[test]
    fn identity_for_sids_rolls_back_on_out_of_memory() {
        let (_regs, info) = configured_regs(TEST_CAP);
        let mut memory = TestMemory::with_limit(4);
        let ranges = [PhysRange::new(0x20_0000, 0x20_0000)];
        assert_eq!(
            IommuDomain::identity_for_sids(
                &mut memory,
                DomainId::new(1),
                &ranges,
                &info,
                &[0x0010]
            ),
            Err(KernelError::NoMemory)
        );
        assert_eq!(memory.allocations, 4);
        assert_eq!(memory.frees, 4);
        assert_eq!(memory.resident_pages(), 0);
    }

    #[test]
    fn program_device_domain_switches_context_entries() {
        let (_regs, info) = configured_regs(TEST_CAP);
        let mut memory = TestMemory::new();
        let ranges = [PhysRange::new(0x20_0000, 0x20_0000)];

        let active = IommuDomain::identity(&mut memory, DomainId::new(0), &ranges, &info).unwrap();
        let device =
            IommuDomain::identity_for_sid(&mut memory, DomainId::new(1), &ranges, &info, 0x0010)
                .unwrap();

        program_device_domain(&mut memory, &active, &device, &[0x0010]).unwrap();
        let table = active.context_table();
        let entry = read_context_entry(&memory, table, 0x10).unwrap();
        assert_eq!(entry.domain_id(), DomainId::new(1));
        assert_eq!(entry.address_space_root(), device.slpt_root());
        assert_eq!(
            read_context_entry(&memory, table, 0x11)
                .unwrap()
                .domain_id(),
            DomainId::new(0)
        );

        assert_eq!(
            program_device_domain(&mut memory, &active, &device, &[0x0011]),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            read_context_entry(&memory, table, 0x11)
                .unwrap()
                .domain_id(),
            DomainId::new(0)
        );
        assert_eq!(
            program_device_domain(&mut memory, &active, &device, &[]),
            Err(KernelError::InvalidArgument)
        );

        assert_eq!(active.teardown(&mut memory), Ok(()));
        assert_eq!(device.teardown(&mut memory), Ok(()));
        assert_eq!(memory.resident_pages(), 0);
    }
}
