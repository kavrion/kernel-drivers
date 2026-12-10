//! Virtio split-ring layout and device contract.
//!
//! Only the modern (virtio 1.0+) split ring is modeled here. Packed rings,
//! transports and feature negotiation policies are left to the transport
//! implementations; this module owns the ring geometry, the queue validation
//! and the safe device interface.

use core::fmt;

use kernel_core::mem::PhysAddr;
use kernel_core::{KernelError, KernelResult};

/// Maximum number of descriptors in a split virtqueue.
pub const VIRTQ_MAX_SIZE: u16 = 32_768;

/// Descriptor alignment in bytes.
pub const VIRTQ_DESC_ALIGN: usize = 16;
/// Available-ring alignment in bytes.
pub const VIRTQ_AVAIL_ALIGN: usize = 2;
/// Used-ring alignment in bytes.
pub const VIRTQ_USED_ALIGN: usize = 4;

/// Descriptor continues with `next`.
pub const VIRTQ_DESC_F_NEXT: u16 = 1 << 0;
/// Buffer is device-writeable.
pub const VIRTQ_DESC_F_WRITE: u16 = 1 << 1;
/// Buffer contains an indirect descriptor table.
pub const VIRTQ_DESC_F_INDIRECT: u16 = 1 << 2;

/// Split-ring descriptor (`struct virtq_desc`).
///
/// Fields are stored as little-endian values by the transport before the
/// descriptor is published to the device.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VirtqDesc {
    pub addr: u64,
    pub len: u32,
    pub flags: u16,
    pub next: u16,
}

impl VirtqDesc {
    pub const fn new(addr: u64, len: u32, flags: u16, next: u16) -> Self {
        Self {
            addr,
            len,
            flags,
            next,
        }
    }

    pub const fn has_next(self) -> bool {
        (self.flags & VIRTQ_DESC_F_NEXT) != 0
    }

    pub const fn is_write(self) -> bool {
        (self.flags & VIRTQ_DESC_F_WRITE) != 0
    }

    pub const fn is_indirect(self) -> bool {
        (self.flags & VIRTQ_DESC_F_INDIRECT) != 0
    }
}

/// Available ring (`struct virtq_avail`) with the optional `used_event`
/// field included.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AvailRing<const N: usize> {
    pub flags: u16,
    pub idx: u16,
    pub ring: [u16; N],
    pub used_event: u16,
}

impl<const N: usize> Default for AvailRing<N> {
    fn default() -> Self {
        Self {
            flags: 0,
            idx: 0,
            ring: [0; N],
            used_event: 0,
        }
    }
}

/// One used-ring element (`struct virtq_used_elem`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsedElem {
    pub id: u32,
    pub len: u32,
}

/// Used ring (`struct virtq_used`) with the optional `avail_event` field
/// included.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsedRing<const N: usize> {
    pub flags: u16,
    pub idx: u16,
    pub ring: [UsedElem; N],
    pub avail_event: u16,
}

impl<const N: usize> Default for UsedRing<N> {
    fn default() -> Self {
        Self {
            flags: 0,
            idx: 0,
            ring: [UsedElem { id: 0, len: 0 }; N],
            avail_event: 0,
        }
    }
}

/// Virtio status bits (`device_status`).
pub mod status {
    pub const ACKNOWLEDGE: u8 = 1 << 0;
    pub const DRIVER: u8 = 1 << 1;
    pub const DRIVER_OK: u8 = 1 << 2;
    pub const FEATURES_OK: u8 = 1 << 3;
    pub const NEEDS_RESET: u8 = 1 << 6;
    pub const FAILED: u8 = 1 << 7;
}

/// Selected virtio feature bits.
pub mod feature {
    pub const INDIRECT_DESC: u64 = 1 << 28;
    pub const EVENT_IDX: u64 = 1 << 29;
    pub const VERSION_1: u64 = 1 << 32;
    pub const ACCESS_PLATFORM: u64 = 1 << 33;
}

/// Virtio device type identifiers (`device_id`).
pub mod device_type {
    pub const NET: u32 = 1;
    pub const BLOCK: u32 = 2;
    pub const CONSOLE: u32 = 3;
    pub const RNG: u32 = 4;
    /// Virtio-9p (`VIRTIO_ID_9P`).
    pub const NINEP: u32 = 9;
    pub const GPU: u32 = 16;
    pub const INPUT: u32 = 18;
    pub const FILESYSTEM: u32 = 26;
}

/// Virtio block device protocol (`virtio_blk`).
pub mod blk {
    /// PCI vendor ID for virtio devices.
    pub const PCI_VENDOR_ID: u16 = 0x1af4;
    /// Legacy PCI device ID for virtio-blk (`0x1000 + type - 1`).
    pub const PCI_DEVICE_ID_LEGACY: u16 = 0x1001;
    /// Modern PCI device ID for virtio-blk (`0x1040 + type`).
    pub const PCI_DEVICE_ID_MODERN: u16 = 0x1042;
    /// PCI subsystem device ID for virtio block devices (`device_type::BLOCK`).
    pub const PCI_SUBSYSTEM_ID: u16 = 2;

    /// Offset of the capacity low dword in the block device config.
    pub const CAPACITY_LOW: u16 = 0x00;
    /// Offset of the capacity high dword in the block device config.
    pub const CAPACITY_HIGH: u16 = 0x04;

    /// Read request (`VIRTIO_BLK_T_IN`).
    pub const REQ_IN: u32 = 0;
    /// Write request (`VIRTIO_BLK_T_OUT`).
    pub const REQ_OUT: u32 = 1;
    /// Flush request (`VIRTIO_BLK_T_FLUSH`).
    pub const REQ_FLUSH: u32 = 4;
    /// Device ID request (`VIRTIO_BLK_T_GET_ID`).
    pub const REQ_GET_ID: u32 = 8;

    /// Request completed successfully.
    pub const STATUS_OK: u8 = 0;
    /// Request failed with an I/O error.
    pub const STATUS_IOERR: u8 = 1;
    /// Request type is not supported by the device.
    pub const STATUS_UNSUPP: u8 = 2;

    /// Legacy barrier support (`VIRTIO_BLK_F_BARRIER`, legacy only).
    pub const F_BARRIER: u32 = 1 << 0;
    /// Maximum segment size is available (`VIRTIO_BLK_F_SIZE_MAX`).
    pub const F_SIZE_MAX: u32 = 1 << 1;
    /// Maximum number of segments is available (`VIRTIO_BLK_F_SEG_MAX`).
    pub const F_SEG_MAX: u32 = 1 << 2;
    /// Geometry is available (`VIRTIO_BLK_F_GEOMETRY`).
    pub const F_GEOMETRY: u32 = 1 << 4;
    /// Device is read-only (`VIRTIO_BLK_F_RO`).
    pub const F_RO: u32 = 1 << 5;
    /// Logical block size is available (`VIRTIO_BLK_F_BLK_SIZE`).
    pub const F_BLK_SIZE: u32 = 1 << 6;
    /// Flush command is supported (`VIRTIO_BLK_F_FLUSH`).
    pub const F_FLUSH: u32 = 1 << 9;
    /// Topology is available (`VIRTIO_BLK_F_TOPOLOGY`).
    pub const F_TOPOLOGY: u32 = 1 << 10;
    /// Write cache can be configured (`VIRTIO_BLK_F_CONFIG_WCE`).
    pub const F_CONFIG_WCE: u32 = 1 << 11;
    /// Multiple queues are supported (`VIRTIO_BLK_F_MQ`).
    pub const F_MQ: u32 = 1 << 12;

    /// Fixed 16-byte header that starts every virtio-blk request.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct VirtioBlkReqHeader {
        /// Request type (`REQ_IN`, `REQ_OUT`, `REQ_FLUSH`, `REQ_GET_ID`).
        pub type_: u32,
        /// Reserved, must be zero.
        pub reserved: u32,
        /// First 512-byte sector for read and write requests.
        pub sector: u64,
    }
}

/// Protocolo del dispositivo virtio-9p (`virtio_9p`).
pub mod ninep {
    /// Vendor ID PCI de los dispositivos virtio.
    pub const PCI_VENDOR_ID: u16 = 0x1af4;
    /// Device ID PCI legacy de virtio-9p.
    pub const PCI_DEVICE_ID_LEGACY: u16 = 0x1009;
    /// Device ID PCI moderno de virtio-9p (`0x1040 + type`).
    pub const PCI_DEVICE_ID_MODERN: u16 = 0x1049;
    /// Device ID PCI de subsistema para virtio-9p (`device_type::NINEP`).
    pub const PCI_SUBSYSTEM_ID: u16 = 9;

    /// Offset del campo `tag_len` en la configuración del dispositivo.
    pub const CONFIG_TAG_LEN: u16 = 0;
    /// Offset del primer byte del mount tag en la configuración.
    pub const CONFIG_TAG: u16 = 2;
    /// Longitud máxima del mount tag aceptada por el driver.
    pub const MAX_TAG_BYTES: usize = 256;

    /// El dispositivo expone un mount tag (`VIRTIO_9P_MOUNT_TAG`).
    pub const F_MOUNT_TAG: u32 = 1 << 0;
}

/// Protocolo del dispositivo de red virtio (`virtio_net`).
pub mod net {
    /// Vendor ID PCI de los dispositivos virtio.
    pub const PCI_VENDOR_ID: u16 = 0x1af4;
    /// Device ID PCI legacy de virtio-net (`0x1000 + type - 1`).
    pub const PCI_DEVICE_ID_LEGACY: u16 = 0x1000;
    /// Device ID PCI moderno de virtio-net (`0x1040 + type`).
    pub const PCI_DEVICE_ID_MODERN: u16 = 0x1041;
    /// Device ID PCI de subsistema para dispositivos de red virtio
    /// (`device_type::NET`).
    pub const PCI_SUBSYSTEM_ID: u16 = 1;

    /// Tamaño de `virtio_net_hdr` legacy sin buffers RX fusionables.
    pub const VIRTIO_NET_HDR_SIZE: usize = 10;
    /// MTU anunciada por el driver legacy virtio-net.
    pub const MTU: usize = 1500;
    /// Tamaño de la cabecera Ethernet II.
    pub const ETHERNET_HEADER_SIZE: usize = 14;
    /// Trama L2 máxima aceptada para transmisión: MTU más cabecera Ethernet.
    pub const MAX_FRAME_SIZE: usize = MTU + ETHERNET_HEADER_SIZE;

    /// Offset de la MAC en la configuración del dispositivo virtio-net.
    pub const MAC_OFFSET: u16 = 0;
    /// Longitud de la dirección MAC en bytes.
    pub const MAC_SIZE: usize = 6;

    /// El dispositivo ofrece una MAC en su configuración (`VIRTIO_NET_F_MAC`).
    pub const F_MAC: u32 = 1 << 5;
    /// El dispositivo ofrece el estado de enlace (`VIRTIO_NET_F_STATUS`).
    pub const F_STATUS: u32 = 1 << 16;
    /// El dispositivo soporta buffers RX fusionables
    /// (`VIRTIO_NET_F_MRG_RXBUF`).
    pub const F_MRG_RXBUF: u32 = 1 << 15;
}

/// Errors produced by queue geometry validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VirtioError {
    /// Queue size is zero, not a power of two or above `VIRTQ_MAX_SIZE`.
    InvalidQueueSize(u16),
    /// A ring address is zero, which is never a valid DMA address.
    InvalidAddress,
    /// A ring address does not satisfy its architectural alignment.
    Misaligned { address: u64, alignment: usize },
    /// A ring length overflowed the physical address space.
    LayoutOverflow,
    /// Two rings of the same queue overlap.
    OverlappingRings,
}

impl fmt::Display for VirtioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidQueueSize(size) => write!(f, "invalid virtqueue size {size}"),
            Self::InvalidAddress => write!(f, "virtqueue ring has a null DMA address"),
            Self::Misaligned { address, alignment } => {
                write!(f, "address {address:#x} is not {alignment}-byte aligned")
            }
            Self::LayoutOverflow => write!(f, "virtqueue layout overflows the address space"),
            Self::OverlappingRings => write!(f, "virtqueue rings overlap"),
        }
    }
}

impl From<VirtioError> for KernelError {
    fn from(_value: VirtioError) -> Self {
        KernelError::InvalidArgument
    }
}

/// Check the virtio queue-size invariant: power of two in `1..=32768`.
pub const fn valid_queue_size(size: u16) -> bool {
    size != 0 && size <= VIRTQ_MAX_SIZE && size.is_power_of_two()
}

/// Byte layout of one split virtqueue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueLayout {
    pub size: u16,
    /// Descriptor table bytes (`size * 16`).
    pub descriptor_bytes: usize,
    /// Available ring bytes including `used_event` (`6 + 2 * size`).
    pub avail_bytes: usize,
    /// Used ring bytes including `avail_event` (`6 + 8 * size`).
    pub used_bytes: usize,
}

impl QueueLayout {
    /// Build and validate the layout for `size` descriptors.
    pub const fn for_size(size: u16) -> Result<Self, VirtioError> {
        if !valid_queue_size(size) {
            return Err(VirtioError::InvalidQueueSize(size));
        }
        let count = size as usize;
        Ok(Self {
            size,
            descriptor_bytes: count * VIRTQ_DESC_ALIGN,
            avail_bytes: 6 + 2 * count,
            used_bytes: 6 + 8 * count,
        })
    }
}

/// A validated split virtqueue.
///
/// The queue only owns geometry and metadata. Descriptor contents are written
/// by the transport through the DMA mapping obtained from the device model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VirtioQueue {
    index: u16,
    layout: QueueLayout,
    descriptor_table: PhysAddr,
    avail_ring: PhysAddr,
    used_ring: PhysAddr,
}

impl VirtioQueue {
    /// Validate and register a split queue.
    ///
    /// The descriptor table must be 16-byte aligned, the available ring
    /// 2-byte aligned and the used ring 4-byte aligned. All three ranges must
    /// be non-empty, must not overflow the address space and must not overlap.
    pub fn new(
        index: u16,
        size: u16,
        descriptor_table: PhysAddr,
        avail_ring: PhysAddr,
        used_ring: PhysAddr,
    ) -> Result<Self, VirtioError> {
        let layout = QueueLayout::for_size(size)?;
        check_alignment(descriptor_table, VIRTQ_DESC_ALIGN)?;
        check_alignment(avail_ring, VIRTQ_AVAIL_ALIGN)?;
        check_alignment(used_ring, VIRTQ_USED_ALIGN)?;

        let desc = region(descriptor_table, layout.descriptor_bytes)?;
        let avail = region(avail_ring, layout.avail_bytes)?;
        let used = region(used_ring, layout.used_bytes)?;
        if overlaps(desc, avail) || overlaps(desc, used) || overlaps(avail, used) {
            return Err(VirtioError::OverlappingRings);
        }

        Ok(Self {
            index,
            layout,
            descriptor_table,
            avail_ring,
            used_ring,
        })
    }

    pub const fn index(&self) -> u16 {
        self.index
    }

    pub const fn size(&self) -> u16 {
        self.layout.size
    }

    pub const fn layout(&self) -> QueueLayout {
        self.layout
    }

    pub const fn descriptor_table(&self) -> PhysAddr {
        self.descriptor_table
    }

    pub const fn avail_ring(&self) -> PhysAddr {
        self.avail_ring
    }

    pub const fn used_ring(&self) -> PhysAddr {
        self.used_ring
    }
}

fn check_alignment(address: PhysAddr, alignment: usize) -> Result<(), VirtioError> {
    let mask = alignment as u64 - 1;
    if address.get() & mask != 0 {
        return Err(VirtioError::Misaligned {
            address: address.get(),
            alignment,
        });
    }
    Ok(())
}

fn region(start: PhysAddr, len: usize) -> Result<(u64, u64), VirtioError> {
    if start.get() == 0 {
        return Err(VirtioError::InvalidAddress);
    }
    let len = u64::try_from(len).map_err(|_| VirtioError::LayoutOverflow)?;
    let end = start
        .get()
        .checked_add(len)
        .ok_or(VirtioError::LayoutOverflow)?;
    Ok((start.get(), end))
}

fn overlaps(left: (u64, u64), right: (u64, u64)) -> bool {
    left.0 < right.1 && right.0 < left.1
}

/// Device side of a virtio transport.
///
/// Implemented per transport (MMIO or PCI) and per device type. The trait is
/// kept side-effect free from the point of view of the queue layout: all
/// addresses are physical addresses owned by the caller.
pub trait VirtioDevice {
    fn device_id(&self) -> u32;

    fn device_features(&self) -> u64;

    fn driver_features(&self) -> u64;

    fn set_driver_features(&mut self, features: u64) -> KernelResult<()>;

    /// Maximum queue size advertised for `queue_index`.
    fn queue_max_size(&self, queue_index: u16) -> KernelResult<u16>;

    /// Publish a validated queue to the device.
    fn setup_queue(&mut self, queue: &VirtioQueue) -> KernelResult<()>;

    /// Notify the device that a queue has new buffers.
    fn notify(&mut self, queue_index: u16) -> KernelResult<()>;

    fn status(&self) -> u8;

    fn set_status(&mut self, status: u8) -> KernelResult<()>;

    /// Full device reset. Defaults to writing status zero.
    fn reset(&mut self) -> KernelResult<()> {
        self.set_status(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{offset_of, size_of};

    #[test]
    fn descriptor_layout_is_sixteen_bytes() {
        assert_eq!(size_of::<VirtqDesc>(), 16);
        assert_eq!(offset_of!(VirtqDesc, addr), 0);
        assert_eq!(offset_of!(VirtqDesc, len), 8);
        assert_eq!(offset_of!(VirtqDesc, flags), 12);
        assert_eq!(offset_of!(VirtqDesc, next), 14);

        let descriptor = VirtqDesc::new(0x1000, 512, VIRTQ_DESC_F_NEXT, 1);
        assert!(descriptor.has_next());
        assert!(!descriptor.is_write());
    }

    #[test]
    fn ring_layout_matches_the_split_ring_contract() {
        assert_eq!(size_of::<AvailRing<8>>(), 22);
        assert_eq!(offset_of!(AvailRing<8>, flags), 0);
        assert_eq!(offset_of!(AvailRing<8>, idx), 2);
        assert_eq!(offset_of!(AvailRing<8>, ring), 4);
        assert_eq!(offset_of!(AvailRing<8>, used_event), 20);

        assert_eq!(size_of::<UsedRing<8>>(), 72);
        assert_eq!(offset_of!(UsedRing<8>, flags), 0);
        assert_eq!(offset_of!(UsedRing<8>, idx), 2);
        assert_eq!(offset_of!(UsedRing<8>, ring), 4);
        assert_eq!(offset_of!(UsedRing<8>, avail_event), 68);
    }

    #[test]
    fn queue_layout_and_validation() {
        let layout = QueueLayout::for_size(8).unwrap();
        assert_eq!(layout.descriptor_bytes, 128);
        assert_eq!(layout.avail_bytes, 22);
        assert_eq!(layout.used_bytes, 70);

        let queue = VirtioQueue::new(
            0,
            8,
            PhysAddr::new(0x1000),
            PhysAddr::new(0x2000),
            PhysAddr::new(0x3000),
        )
        .unwrap();
        assert_eq!(queue.index(), 0);
        assert_eq!(queue.size(), 8);
        assert_eq!(queue.descriptor_table().get(), 0x1000);
        assert_eq!(queue.avail_ring().get(), 0x2000);
        assert_eq!(queue.used_ring().get(), 0x3000);

        assert!(
            VirtioQueue::new(
                0,
                3,
                PhysAddr::new(0x1000),
                PhysAddr::new(0x2000),
                PhysAddr::new(0x3000)
            )
            .is_err()
        );
        assert!(
            VirtioQueue::new(
                0,
                0,
                PhysAddr::new(0x1000),
                PhysAddr::new(0x2000),
                PhysAddr::new(0x3000)
            )
            .is_err()
        );
        assert!(
            VirtioQueue::new(
                0,
                8,
                PhysAddr::new(0x1001),
                PhysAddr::new(0x2000),
                PhysAddr::new(0x3000)
            )
            .is_err()
        );
        assert!(
            VirtioQueue::new(
                0,
                8,
                PhysAddr::new(0x1000),
                PhysAddr::new(0x1000),
                PhysAddr::new(0x3000)
            )
            .is_err()
        );
    }

    #[test]
    fn ninep_ids_match_the_legacy_contract() {
        assert_eq!(device_type::NINEP, 9);
        assert_eq!(ninep::PCI_VENDOR_ID, 0x1af4);
        assert_eq!(ninep::PCI_DEVICE_ID_LEGACY, 0x1009);
        assert_eq!(ninep::PCI_DEVICE_ID_MODERN, 0x1049);
        assert_eq!(ninep::PCI_SUBSYSTEM_ID, device_type::NINEP as u16);
        assert_eq!(ninep::CONFIG_TAG_LEN, 0);
        assert_eq!(ninep::CONFIG_TAG, 2);
        assert_eq!(ninep::MAX_TAG_BYTES, 256);
        assert_eq!(ninep::F_MOUNT_TAG, 1);
    }

    #[test]
    fn blk_request_header_is_sixteen_bytes() {
        use blk::VirtioBlkReqHeader;

        assert_eq!(size_of::<VirtioBlkReqHeader>(), 16);
        assert_eq!(offset_of!(VirtioBlkReqHeader, type_), 0);
        assert_eq!(offset_of!(VirtioBlkReqHeader, reserved), 4);
        assert_eq!(offset_of!(VirtioBlkReqHeader, sector), 8);

        assert_eq!(blk::REQ_IN, 0);
        assert_eq!(blk::REQ_OUT, 1);
        assert_eq!(blk::REQ_FLUSH, 4);
        assert_eq!(blk::REQ_GET_ID, 8);
        assert_eq!(blk::STATUS_OK, 0);
        assert_eq!(blk::STATUS_IOERR, 1);
        assert_eq!(blk::STATUS_UNSUPP, 2);
    }
}
