use crate::virtio_gpu::codec::wire::Writer;
use crate::virtio_gpu::error::GpuError;
use crate::virtio_gpu::protocol::GpuFormat;
use crate::virtio_gpu::protocol::{
    self, ATTACH_BACKING_SIZE, CTRL_HDR_SIZE, FLAG_FENCE, GET_CAPSET_INFO_SIZE, GET_CAPSET_SIZE,
    MEM_ENTRY_SIZE, MemEntry, NONE, RESOURCE_CREATE_2D_SIZE, RESOURCE_FLUSH_SIZE,
    RESOURCE_UNREF_SIZE, SET_SCANOUT_SIZE, TRANSFER_TO_HOST_2D_SIZE, cmd, resp,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuCommand<'a> {
    GetDisplayInfo,
    ResourceCreate2d {
        resource_id: u32,
        format: GpuFormat,
        width: u32,
        height: u32,
    },
    ResourceUnref {
        resource_id: u32,
    },
    SetScanout {
        scanout_id: u32,
        resource_id: u32,
        rect: protocol::Rect,
    },
    ResourceFlush {
        resource_id: u32,
        rect: protocol::Rect,
    },
    TransferToHost2d {
        resource_id: u32,
        rect: protocol::Rect,
        offset: u64,
    },
    ResourceAttachBacking {
        resource_id: u32,
        entries: &'a [MemEntry],
    },
    ResourceDetachBacking {
        resource_id: u32,
    },
    GetCapsetInfo {
        capset_index: u32,
    },
    GetCapset {
        capset_id: u32,
        capset_version: u32,
    },
}

impl GpuCommand<'_> {
    /// Wire command type.
    pub fn command_type(&self) -> u32 {
        match self {
            Self::GetDisplayInfo => cmd::GET_DISPLAY_INFO,
            Self::ResourceCreate2d { .. } => cmd::RESOURCE_CREATE_2D,
            Self::ResourceUnref { .. } => cmd::RESOURCE_UNREF,
            Self::SetScanout { .. } => cmd::SET_SCANOUT,
            Self::ResourceFlush { .. } => cmd::RESOURCE_FLUSH,
            Self::TransferToHost2d { .. } => cmd::TRANSFER_TO_HOST_2D,
            Self::ResourceAttachBacking { .. } => cmd::RESOURCE_ATTACH_BACKING,
            Self::ResourceDetachBacking { .. } => cmd::RESOURCE_DETACH_BACKING,
            Self::GetCapsetInfo { .. } => cmd::GET_CAPSET_INFO,
            Self::GetCapset { .. } => cmd::GET_CAPSET,
        }
    }

    /// Success response type expected for this command.
    pub fn response_type(&self) -> u32 {
        match self {
            Self::GetDisplayInfo => resp::OK_DISPLAY_INFO,
            Self::GetCapsetInfo { .. } => resp::OK_CAPSET_INFO,
            Self::GetCapset { .. } => resp::OK_CAPSET,
            _ => resp::OK_NODATA,
        }
    }

    /// Number of bytes [`Self::encode`] writes.
    pub fn encoded_len(&self) -> usize {
        match self {
            Self::GetDisplayInfo => CTRL_HDR_SIZE,
            Self::ResourceCreate2d { .. } => RESOURCE_CREATE_2D_SIZE,
            Self::ResourceUnref { .. } => RESOURCE_UNREF_SIZE,
            Self::SetScanout { .. } => SET_SCANOUT_SIZE,
            Self::ResourceFlush { .. } => RESOURCE_FLUSH_SIZE,
            Self::TransferToHost2d { .. } => TRANSFER_TO_HOST_2D_SIZE,
            Self::ResourceAttachBacking { entries, .. } => {
                ATTACH_BACKING_SIZE.saturating_add(entries.len().saturating_mul(MEM_ENTRY_SIZE))
            }
            Self::ResourceDetachBacking { .. } => protocol::DETACH_BACKING_SIZE,
            Self::GetCapsetInfo { .. } => GET_CAPSET_INFO_SIZE,
            Self::GetCapset { .. } => GET_CAPSET_SIZE,
        }
    }

    /// Encode the command, including the control header, into `buffer`.
    ///
    /// The command requests a fence when `fence_id` is non-zero. `ctx_id` and
    /// `ring_idx` are always zero for 2D commands.
    pub fn encode(&self, fence_id: u64, buffer: &mut [u8]) -> Result<usize, GpuError> {
        let needed = self.encoded_len();
        if buffer.len() < needed {
            return Err(GpuError::BufferTooSmall {
                needed,
                provided: buffer.len(),
            });
        }
        let mut writer = Writer::new(buffer);
        write_header(&mut writer, self.command_type(), fence_id)?;
        match self {
            Self::GetDisplayInfo => {}
            Self::ResourceCreate2d {
                resource_id,
                format,
                width,
                height,
            } => {
                writer.u32(*resource_id)?;
                writer.u32(format.raw())?;
                writer.u32(*width)?;
                writer.u32(*height)?;
            }
            Self::ResourceUnref { resource_id } => {
                writer.u32(*resource_id)?;
                writer.u32(0)?;
            }
            Self::SetScanout {
                scanout_id,
                resource_id,
                rect,
            } => {
                write_rect(&mut writer, *rect)?;
                writer.u32(*scanout_id)?;
                writer.u32(*resource_id)?;
            }
            Self::ResourceFlush { resource_id, rect } => {
                write_rect(&mut writer, *rect)?;
                writer.u32(*resource_id)?;
                writer.u32(0)?;
            }
            Self::TransferToHost2d {
                resource_id,
                rect,
                offset,
            } => {
                write_rect(&mut writer, *rect)?;
                writer.u64(*offset)?;
                writer.u32(*resource_id)?;
                writer.u32(0)?;
            }
            Self::ResourceAttachBacking {
                resource_id,
                entries,
            } => {
                let count = u32::try_from(entries.len()).map_err(|_| GpuError::TooManyEntries {
                    count: entries.len(),
                    max: u32::MAX as usize,
                })?;
                writer.u32(*resource_id)?;
                writer.u32(count)?;
                for entry in *entries {
                    writer.u64(entry.addr)?;
                    writer.u32(entry.length)?;
                    writer.u32(0)?;
                }
            }
            Self::ResourceDetachBacking { resource_id } => {
                writer.u32(*resource_id)?;
                writer.u32(0)?;
            }
            Self::GetCapsetInfo { capset_index } => {
                writer.u32(*capset_index)?;
                writer.u32(0)?;
            }
            Self::GetCapset {
                capset_id,
                capset_version,
            } => {
                writer.u32(*capset_id)?;
                writer.u32(*capset_version)?;
            }
        }
        Ok(writer.position())
    }
}

fn write_header(writer: &mut Writer<'_>, type_: u32, fence_id: u64) -> Result<(), GpuError> {
    writer.u32(type_)?;
    writer.u32(if fence_id == NONE as u64 {
        0
    } else {
        FLAG_FENCE
    })?;
    writer.u64(fence_id)?;
    writer.u32(NONE)?;
    writer.u8(0)?;
    writer.bytes(&[0, 0, 0])?;
    Ok(())
}

fn write_rect(writer: &mut Writer<'_>, rect: protocol::Rect) -> Result<(), GpuError> {
    writer.u32(rect.x)?;
    writer.u32(rect.y)?;
    writer.u32(rect.width)?;
    writer.u32(rect.height)?;
    Ok(())
}
