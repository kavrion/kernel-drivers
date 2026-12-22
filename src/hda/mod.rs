//! Intel High Definition Audio (HDA) controller, codec enumeration and
//! playback stream setup.
//!
//! [`HdaController`] resets the controller, programs CORB/RIRB rings over a
//! contiguous DMA window, sends codec verbs, enumerates the codec audio
//! function group widgets (DACs and pin complexes), and configures the first
//! output stream (BDL, stream format, converter/pin verbs, amplifier unmute
//! and RUN). Registers go through [`kernel_core::mmio::MmioAccess`] and memory
//! through [`HdaDma`], mirroring the NVMe/e1000e/AHCI contracts so the same
//! code runs on QEMU `intel-hda`, real HDA controllers and host mocks.
//!
//! Scope: polling CORB/RIRB verb transport, one 16-bit PCM output stream,
//! 48/44.1/96/192 kHz and 16/20/24/32-bit formats, linear buffer descriptor
//! list, no input capture streams, no HDMI ELD/DP verbs, no unsolicited
//! responses, no jack detection interrupts and no suspend/resume. `/dev/snd`
//! device nodes and ALSA ioctl plumbing are composed in `kernel`.

use kernel_core::dma::DmaBuffer;
use kernel_core::mem::PhysAddr;
use kernel_core::{KernelError, KernelResult};

pub mod codec;
pub mod controller;
pub mod regs;

pub use codec::{
    HdaCodecInfo, HdaError, HdaPinConfig, HdaWidget, StreamFormat, WidgetType, amp_param,
    decode_pin_config, encode_stream_format, parse_audio_widget_cap,
};
pub use controller::{
    BDL_OFFSET, CORB_OFFSET, DATA_OFFSET, HDA_DMA_FRAMES, HdaController, HdaDma, HdaInfo,
    HdaStreamInfo, MAX_PLAYBACK_BYTES, PIN_CTRL_OUT_EN, RIRB_OFFSET,
};
pub use regs::{Acquired, HdaVerb, codec_param, encode_verb, encode_verb_long, hda_verb};

/// Implement [`HdaDma`] for the kernel's contiguous DMA buffer.
impl HdaDma for DmaBuffer {
    fn phys(&self) -> PhysAddr {
        DmaBuffer::phys(self)
    }

    fn len(&self) -> usize {
        DmaBuffer::len(self)
    }

    fn read(&self, offset: usize, out: &mut [u8]) -> KernelResult<()> {
        self.copy_out(offset, out).ok_or(KernelError::Corrupted)
    }

    fn write(&mut self, offset: usize, data: &[u8]) -> KernelResult<()> {
        self.copy_in(offset, data).ok_or(KernelError::Corrupted)
    }
}

#[cfg(test)]
mod tests;
