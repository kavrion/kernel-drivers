//! Virtio-gpu control-queue wire protocol (2D subset).
//!
//! Layouts mirror `linux/virtio_gpu.h` and the virtio 1.2 specification. All
//! multi-byte fields are little-endian on the wire; the `#[repr(C)]` structs
//! document the in-memory layout and are serialized field by field by the
//! codec, never by casting a byte slice.
//!
//! Only the 2D command set is modeled: display information, resource
//! management, scanout, flush, transfer and capsets. 3D/virgl, blobs, EDID and
//! cursor commands are intentionally absent.

use kernel_core::mem::PhysAddr;

/// Virtio-gpu control queue index (`controlq`).
pub const QUEUE_CONTROL: u16 = 0;
/// Virtio-gpu cursor queue index (`cursorq`), unused by this module.
pub const QUEUE_CURSOR: u16 = 1;

/// PCI vendor ID for virtio devices.
pub const PCI_VENDOR_ID: u16 = 0x1af4;
/// Legacy PCI device ID for virtio-gpu (`0x1000 + type - 1`).
pub const PCI_DEVICE_ID_LEGACY: u16 = 0x100f;
/// Modern PCI device ID for virtio-gpu (`0x1040 + type`).
pub const PCI_DEVICE_ID_MODERN: u16 = 0x1050;
/// PCI subsystem device ID for virtio-gpu (`device_type::GPU`).
pub const PCI_SUBSYSTEM_ID: u16 = 16;

/// Request carries a fence and the device must echo it.
pub const FLAG_FENCE: u32 = 1 << 0;
/// `ring_idx` selects the command ring for the fence.
pub const FLAG_INFO_RING_IDX: u32 = 1 << 1;

/// No fence requested or no context selected.
pub const NONE: u32 = 0;

/// Maximum scanouts described by `GET_DISPLAY_INFO`.
pub const MAX_SCANOUTS: usize = 16;

/// Size of [`CtrlHeader`] in bytes.
pub const CTRL_HDR_SIZE: usize = 24;
/// Size of [`Rect`] in bytes.
pub const RECT_SIZE: usize = 16;
/// Size of [`DisplayOne`] in bytes.
pub const DISPLAY_ONE_SIZE: usize = 24;
/// Size of [`MemEntry`] in bytes.
pub const MEM_ENTRY_SIZE: usize = 16;
/// Size of the `GET_DISPLAY_INFO` response.
pub const RESP_DISPLAY_INFO_SIZE: usize = CTRL_HDR_SIZE + MAX_SCANOUTS * DISPLAY_ONE_SIZE;

/// Size of a `RESOURCE_CREATE_2D` request.
pub const RESOURCE_CREATE_2D_SIZE: usize = CTRL_HDR_SIZE + 16;
/// Size of a `RESOURCE_UNREF` request.
pub const RESOURCE_UNREF_SIZE: usize = CTRL_HDR_SIZE + 8;
/// Size of a `SET_SCANOUT` request.
pub const SET_SCANOUT_SIZE: usize = CTRL_HDR_SIZE + RECT_SIZE + 8;
/// Size of a `RESOURCE_FLUSH` request.
pub const RESOURCE_FLUSH_SIZE: usize = CTRL_HDR_SIZE + RECT_SIZE + 8;
/// Size of a `TRANSFER_TO_HOST_2D` request.
pub const TRANSFER_TO_HOST_2D_SIZE: usize = CTRL_HDR_SIZE + RECT_SIZE + 8 + 8;
/// Size of an `ATTACH_BACKING` request before its memory entries.
pub const ATTACH_BACKING_SIZE: usize = CTRL_HDR_SIZE + 8;
/// Size of a `DETACH_BACKING` request.
pub const DETACH_BACKING_SIZE: usize = CTRL_HDR_SIZE + 8;
/// Size of a `GET_CAPSET_INFO` request.
pub const GET_CAPSET_INFO_SIZE: usize = CTRL_HDR_SIZE + 8;
/// Size of a `GET_CAPSET` request.
pub const GET_CAPSET_SIZE: usize = CTRL_HDR_SIZE + 8;
/// Size of a `RESP_OK_CAPSET_INFO` response payload after the header.
pub const CAPSET_INFO_PAYLOAD_SIZE: usize = 16;
/// Size of the virtio-gpu device configuration (including `blob_alignment`).
pub const GPU_CONFIG_SIZE: usize = 20;

/// Control commands used by the 2D driver.
pub mod cmd {
    pub const GET_DISPLAY_INFO: u32 = 0x0100;
    pub const RESOURCE_CREATE_2D: u32 = 0x0101;
    pub const RESOURCE_UNREF: u32 = 0x0102;
    pub const SET_SCANOUT: u32 = 0x0103;
    pub const RESOURCE_FLUSH: u32 = 0x0104;
    pub const TRANSFER_TO_HOST_2D: u32 = 0x0105;
    pub const RESOURCE_ATTACH_BACKING: u32 = 0x0106;
    pub const RESOURCE_DETACH_BACKING: u32 = 0x0107;
    pub const GET_CAPSET_INFO: u32 = 0x0108;
    pub const GET_CAPSET: u32 = 0x0109;
}

/// Device response types.
pub mod resp {
    pub const OK_NODATA: u32 = 0x1100;
    pub const OK_DISPLAY_INFO: u32 = 0x1101;
    pub const OK_CAPSET_INFO: u32 = 0x1102;
    pub const OK_CAPSET: u32 = 0x1103;

    pub const ERR_UNSPEC: u32 = 0x1200;
    pub const ERR_OUT_OF_MEMORY: u32 = 0x1201;
    pub const ERR_INVALID_SCANOUT_ID: u32 = 0x1202;
    pub const ERR_INVALID_RESOURCE_ID: u32 = 0x1203;
    pub const ERR_INVALID_CONTEXT_ID: u32 = 0x1204;
    pub const ERR_INVALID_PARAMETER: u32 = 0x1205;
}

/// Selected virtio-gpu feature bits.
pub mod feature {
    pub const VIRGL: u64 = 1 << 0;
    pub const EDID: u64 = 1 << 1;
    pub const RESOURCE_UUID: u64 = 1 << 2;
    pub const RESOURCE_BLOB: u64 = 1 << 3;
    pub const CONTEXT_INIT: u64 = 1 << 4;
    pub const BLOB_ALIGNMENT: u64 = 1 << 5;
}

/// Offsets inside the virtio-gpu device configuration.
pub mod config {
    /// Pending events; write back to acknowledge.
    pub const EVENTS_READ: u16 = 0x00;
    /// Events to clear.
    pub const EVENTS_CLEAR: u16 = 0x04;
    /// Number of scanouts exposed by the device.
    pub const NUM_SCANOUTS: u16 = 0x08;
    /// Number of capsets exposed by the device.
    pub const NUM_CAPSETS: u16 = 0x0c;
    /// Required blob alignment (only valid with the BLOB_ALIGNMENT feature).
    pub const BLOB_ALIGNMENT: u16 = 0x10;
}

/// Display-change event bit in `events_read`.
pub const EVENT_DISPLAY: u32 = 1 << 0;

/// `struct virtio_gpu_ctrl_hdr`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CtrlHeader {
    /// Command or response type (`cmd::*` / `resp::*`).
    pub type_: u32,
    /// `FLAG_*` bits.
    pub flags: u32,
    /// Fence identifier echoed by the device.
    pub fence_id: u64,
    /// 3D context identifier; zero for 2D.
    pub ctx_id: u32,
    /// Command ring index for the fence.
    pub ring_idx: u8,
    /// Reserved, must be zero.
    pub padding: [u8; 3],
}

impl CtrlHeader {
    /// Build a header for a 2D command.
    pub const fn new(type_: u32, fence_id: u64) -> Self {
        let flags = if fence_id == NONE as u64 {
            0
        } else {
            FLAG_FENCE
        };
        Self {
            type_,
            flags,
            fence_id,
            ctx_id: NONE,
            ring_idx: 0,
            padding: [0; 3],
        }
    }

    /// Whether this response carries a fence acknowledgement.
    pub const fn has_fence(self) -> bool {
        (self.flags & FLAG_FENCE) != 0
    }
}

/// `struct virtio_gpu_rect`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Non-empty rectangle fully contained in `width` x `height`.
    pub const fn fits_within(self, width: u32, height: u32) -> bool {
        if self.width == 0 || self.height == 0 {
            return false;
        }
        let right = match self.x.checked_add(self.width) {
            Some(right) => right,
            None => return false,
        };
        let bottom = match self.y.checked_add(self.height) {
            Some(bottom) => bottom,
            None => return false,
        };
        right <= width && bottom <= height
    }
}

/// `struct virtio_gpu_display_one` (one `pmodes` entry).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayOne {
    /// Current mode rectangle.
    pub rect: Rect,
    /// Non-zero when the scanout is enabled.
    pub enabled: u32,
    /// Reserved flags.
    pub flags: u32,
}

impl DisplayOne {
    pub const fn new(rect: Rect, enabled: bool) -> Self {
        Self {
            rect,
            enabled: if enabled { 1 } else { 0 },
            flags: 0,
        }
    }

    pub const fn is_enabled(self) -> bool {
        self.enabled != 0
    }
}

/// `struct virtio_gpu_resp_display_info`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RespDisplayInfo {
    pub hdr: CtrlHeader,
    pub pmodes: [DisplayOne; MAX_SCANOUTS],
}

impl Default for RespDisplayInfo {
    fn default() -> Self {
        Self {
            hdr: CtrlHeader::default(),
            pmodes: [DisplayOne::default(); MAX_SCANOUTS],
        }
    }
}

/// `struct virtio_gpu_resource_create_2d`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResourceCreate2d {
    pub hdr: CtrlHeader,
    pub resource_id: u32,
    pub format: u32,
    pub width: u32,
    pub height: u32,
}

/// `struct virtio_gpu_resource_unref`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResourceUnref {
    pub hdr: CtrlHeader,
    pub resource_id: u32,
    pub padding: u32,
}

/// `struct virtio_gpu_set_scanout`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SetScanout {
    pub hdr: CtrlHeader,
    pub r: Rect,
    pub scanout_id: u32,
    pub resource_id: u32,
}

/// `struct virtio_gpu_resource_flush`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResourceFlush {
    pub hdr: CtrlHeader,
    pub r: Rect,
    pub resource_id: u32,
    pub padding: u32,
}

/// `struct virtio_gpu_transfer_to_host_2d`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransferToHost2d {
    pub hdr: CtrlHeader,
    pub r: Rect,
    pub offset: u64,
    pub resource_id: u32,
    pub padding: u32,
}

/// `struct virtio_gpu_mem_entry`, one backing segment.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemEntry {
    /// Guest physical (DMA) address of the segment.
    pub addr: u64,
    /// Segment length in bytes.
    pub length: u32,
    /// Reserved, must be zero.
    pub padding: u32,
}

impl MemEntry {
    /// A zeroed entry, useful as an array initializer.
    pub const ZERO: Self = Self {
        addr: 0,
        length: 0,
        padding: 0,
    };

    pub const fn new(addr: u64, length: u32) -> Self {
        Self {
            addr,
            length,
            padding: 0,
        }
    }

    /// Build an entry from a physical DMA address.
    pub const fn from_phys(addr: PhysAddr, length: u32) -> Self {
        Self::new(addr.get(), length)
    }

    /// Physical address of this segment.
    pub const fn phys_addr(&self) -> PhysAddr {
        PhysAddr::new(self.addr)
    }
}

/// `struct virtio_gpu_resource_attach_backing` (entries follow in the buffer).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AttachBacking {
    pub hdr: CtrlHeader,
    pub resource_id: u32,
    pub nr_entries: u32,
}

/// `struct virtio_gpu_resource_detach_backing`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DetachBacking {
    pub hdr: CtrlHeader,
    pub resource_id: u32,
    pub padding: u32,
}

/// `struct virtio_gpu_get_capset_info`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GetCapsetInfo {
    pub hdr: CtrlHeader,
    pub capset_index: u32,
    pub padding: u32,
}

/// `struct virtio_gpu_resp_capset_info`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RespCapsetInfo {
    pub hdr: CtrlHeader,
    pub capset_id: u32,
    pub capset_max_version: u32,
    pub capset_max_size: u32,
    pub padding: u32,
}

/// `struct virtio_gpu_get_capset`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GetCapset {
    pub hdr: CtrlHeader,
    pub capset_id: u32,
    pub capset_version: u32,
}

/// `struct virtio_gpu_config`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuConfig {
    /// Pending events; write back to acknowledge.
    pub events_read: u32,
    /// Events to clear.
    pub events_clear: u32,
    /// Number of scanouts.
    pub num_scanouts: u32,
    /// Number of capsets.
    pub num_capsets: u32,
    /// Blob alignment (only meaningful with the BLOB_ALIGNMENT feature).
    pub blob_alignment: u32,
}

/// Formats supported by the 2D driver. All are 32 bits per pixel.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuFormat {
    /// `VIRTIO_GPU_FORMAT_B8G8R8A8_UNORM`.
    B8G8R8A8Unorm = 1,
    /// `VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM`.
    B8G8R8X8Unorm = 2,
    /// `VIRTIO_GPU_FORMAT_A8R8G8B8_UNORM`.
    A8R8G8B8Unorm = 3,
    /// `VIRTIO_GPU_FORMAT_X8R8G8B8_UNORM`.
    X8R8G8B8Unorm = 4,
    /// `VIRTIO_GPU_FORMAT_R8G8B8A8_UNORM`.
    R8G8B8A8Unorm = 67,
    /// `VIRTIO_GPU_FORMAT_X8B8G8R8_UNORM`.
    X8B8G8R8Unorm = 68,
    /// `VIRTIO_GPU_FORMAT_A8B8G8R8_UNORM`.
    A8B8G8R8Unorm = 121,
    /// `VIRTIO_GPU_FORMAT_R8G8B8X8_UNORM`.
    R8G8B8X8Unorm = 134,
}

impl GpuFormat {
    /// Bytes per pixel for every supported format.
    pub const BYTES_PER_PIXEL: u32 = 4;

    /// Raw wire value.
    pub const fn raw(self) -> u32 {
        self as u32
    }

    /// Decode a wire value, rejecting 3D-only or vendor formats.
    pub const fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::B8G8R8A8Unorm),
            2 => Some(Self::B8G8R8X8Unorm),
            3 => Some(Self::A8R8G8B8Unorm),
            4 => Some(Self::X8R8G8B8Unorm),
            67 => Some(Self::R8G8B8A8Unorm),
            68 => Some(Self::X8B8G8R8Unorm),
            121 => Some(Self::A8B8G8R8Unorm),
            134 => Some(Self::R8G8B8X8Unorm),
            _ => None,
        }
    }
}

/// Whether `type_` is in the device error response range.
pub const fn is_error_type(type_: u32) -> bool {
    (type_ & 0xff00) == resp::ERR_UNSPEC
}

#[cfg(test)]
mod tests;
