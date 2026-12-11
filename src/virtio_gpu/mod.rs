//! Virtio-gpu 2D protocol layer and polling driver.
//!
//! This module is transport-agnostic: it defines the control-queue wire
//! protocol ([`protocol`]), an allocation-free command encoder and validated
//! response decoder ([`codec`]), fixed-size resource/scanout bookkeeping
//! ([`resource`]) and a synchronous driver state machine ([`device`]) over the
//! small [`GpuQueue`] adapter.
//!
//! Scope and limits:
//! - 2D commands only; no 3D/virgl, blobs, EDID or cursor queue.
//! - one command in flight, fenced and validated against the echoed fence;
//! - used-ring polling with a configurable budget (no interrupts);
//! - 32bpp formats with `pitch == width * 4`;
//! - no MMIO, DMA mapping or `unsafe` in this module.
//!
//! The modern virtio-pci transport owns BAR mapping, feature negotiation and
//! the split-ring buffers; [`mock`] provides a deterministic host backend for
//! tests and examples.

pub mod codec;
pub mod device;
pub mod error;
pub mod mock;
pub mod protocol;
pub mod resource;

pub use codec::{CapsetInfo, DisplayInfo, GpuCommand, Response};
pub use device::{
    DEFAULT_POLL_LIMIT, GpuQueue, MAX_COMMAND_BYTES, MAX_RESPONSE_BYTES, VirtioGpu2D,
};
pub use error::{GpuError, ResponseError};
pub use mock::{MockFault, MockGpu};
pub use protocol::{
    CtrlHeader, DisplayOne, GpuConfig, GpuFormat, MAX_SCANOUTS, MemEntry, QUEUE_CONTROL,
    QUEUE_CURSOR, Rect, cmd, resp,
};
pub use resource::{
    Backing, MAX_BACKING_ENTRIES, MAX_RESOURCES, Resource, ResourceSpec, ResourceTable,
};
