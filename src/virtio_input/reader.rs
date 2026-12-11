//! Device-configuration select/subsel accessors and bitmap helpers.

use super::*;

/// Transport-side device configuration accessor.
pub trait ConfigReader {
    /// Select `select`/`subsel`, copy up to `out.len()` bytes and return the
    /// device-reported size (zero for an unset selection).
    fn read_config(
        &mut self,
        select: u8,
        subsel: u8,
        out: &mut [u8],
    ) -> Result<u8, VirtioInputError>;
}

fn read_checked<R: ConfigReader + ?Sized>(
    reader: &mut R,
    select: u8,
    subsel: u8,
    out: &mut [u8],
) -> Result<usize, VirtioInputError> {
    let size = usize::from(reader.read_config(select, subsel, out)?);
    if size > out.len() {
        return Err(VirtioInputError::ConfigBufferTooSmall {
            needed: size,
            provided: out.len(),
        });
    }
    Ok(size)
}

/// Read `VIRTIO_INPUT_CFG_ID_NAME`.
pub fn read_id_name<R: ConfigReader + ?Sized>(
    reader: &mut R,
    out: &mut [u8],
) -> Result<usize, VirtioInputError> {
    read_checked(reader, config::ID_NAME, 0, out)
}

/// Read `VIRTIO_INPUT_CFG_ID_SERIAL`.
pub fn read_id_serial<R: ConfigReader + ?Sized>(
    reader: &mut R,
    out: &mut [u8],
) -> Result<usize, VirtioInputError> {
    read_checked(reader, config::ID_SERIAL, 0, out)
}

/// Read the `EV_BITS` bitmap for one evdev type.
pub fn read_ev_bits<R: ConfigReader + ?Sized>(
    reader: &mut R,
    event_type: u16,
    out: &mut [u8],
) -> Result<usize, VirtioInputError> {
    let subsel = u8::try_from(event_type)
        .map_err(|_| VirtioInputError::InvalidConfigSubsel { event_type })?;
    read_checked(reader, config::EV_BITS, subsel, out)
}

/// Read `VIRTIO_INPUT_CFG_PROP_BITS`.
pub fn read_prop_bits<R: ConfigReader + ?Sized>(
    reader: &mut R,
    out: &mut [u8],
) -> Result<usize, VirtioInputError> {
    read_checked(reader, config::PROP_BITS, 0, out)
}

/// Read and decode `VIRTIO_INPUT_CFG_ID_DEVIDS`.
pub fn read_devids<R: ConfigReader + ?Sized>(
    reader: &mut R,
) -> Result<VirtioInputDevIds, VirtioInputError> {
    let mut bytes = [0u8; config::DEVIDS_BYTES];
    let size = read_checked(reader, config::ID_DEVIDS, 0, &mut bytes)?;
    if size < config::DEVIDS_BYTES {
        return Err(VirtioInputError::ConfigBufferTooSmall {
            needed: config::DEVIDS_BYTES,
            provided: size,
        });
    }
    VirtioInputDevIds::decode(&bytes)
}

/// Read and decode `VIRTIO_INPUT_CFG_ABS_INFO` for one axis.
pub fn read_abs_info<R: ConfigReader + ?Sized>(
    reader: &mut R,
    axis: u8,
) -> Result<VirtioInputAbsInfo, VirtioInputError> {
    let mut bytes = [0u8; config::ABS_INFO_BYTES];
    let size = read_checked(reader, config::ABS_INFO, axis, &mut bytes)?;
    if size < config::ABS_INFO_BYTES {
        return Err(VirtioInputError::ConfigBufferTooSmall {
            needed: config::ABS_INFO_BYTES,
            provided: size,
        });
    }
    VirtioInputAbsInfo::decode(&bytes)
}

/// Test one bit in an evdev bitmap.
pub fn bitmap_supports(bitmap: &[u8], bit: u16) -> bool {
    let index = usize::from(bit / 8);
    let mask = 1u8 << (bit % 8);
    bitmap.get(index).is_some_and(|byte| byte & mask != 0)
}

/// Trim a NUL-terminated configuration name.
pub fn trim_name(bytes: &[u8]) -> &[u8] {
    match bytes.iter().position(|byte| *byte == 0) {
        Some(end) => &bytes[..end],
        None => bytes,
    }
}
