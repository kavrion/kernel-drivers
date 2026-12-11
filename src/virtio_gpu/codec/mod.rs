//! Command encoding and response decoding for virtio-gpu 2D.
//!
//! [`GpuCommand`] is a borrowed, allocation-free description of one control
//! command; [`GpuCommand::encode`] serializes it into a caller-provided
//! little-endian buffer. [`Response::parse`] validates the used length, checks
//! the response type and error range, and only then exposes the payload.
//! [`DisplayInfo`] and [`CapsetInfo`] are the decoded success payloads.

mod decode;
mod encode;
#[cfg(test)]
mod tests;
mod wire;

pub use decode::{CapsetInfo, DisplayInfo, Response};
pub use encode::GpuCommand;
pub(crate) use wire::{Reader, Writer};
