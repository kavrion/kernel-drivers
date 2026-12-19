//! HDA controller reset, CORB/RIRB verb transport, codec enumeration and
//! playback stream programming.

use kernel_core::KernelResult;
use kernel_core::mem::{PAGE_SIZE, PhysAddr};
use kernel_core::mmio::MmioAccess;

use super::codec::{
    HdaCodecInfo, HdaError, HdaWidget, StreamFormat, WidgetType, amp_param, decode_pin_config,
    parse_audio_widget_cap,
};
use super::regs::{
    CORBSIZE_256, RING_ENTRIES, RIRBSIZE_256, bits, codec_param, encode_verb, reg, stream, verb,
};

/// Frame offset of the CORB ring (256 entries, 1 KiB).
pub const CORB_OFFSET: usize = 0x0000;
/// Frame offset of the RIRB ring (256 entries, 2 KiB).
pub const RIRB_OFFSET: usize = 0x0400;
/// Frame offset of the playback BDL (16 entries, 256 bytes).
pub const BDL_OFFSET: usize = 0x0c00;
/// Frame offset of the PCM data window.
pub const DATA_OFFSET: usize = 0x1000;
/// PCM data window pages (64 KiB).
pub const DATA_PAGES: usize = 16;
/// Total contiguous frames required by one controller.
pub const HDA_DMA_FRAMES: usize = (DATA_OFFSET / PAGE_SIZE) + DATA_PAGES;
/// Default verb completion poll budget.
pub const MAX_POLL_ITERATIONS: u32 = 200_000_000;
/// Maximum bytes in the playback buffer.
pub const MAX_PLAYBACK_BYTES: usize = DATA_PAGES * PAGE_SIZE;
/// Pin widget control bit enabling output.
pub const PIN_CTRL_OUT_EN: u16 = 1 << 6;
/// Pin widget control bit enabling input.
pub const PIN_CTRL_IN_EN: u16 = 1 << 7;

/// DMA contract used by the HDA controller.
pub trait HdaDma {
    fn phys(&self) -> PhysAddr;
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn read(&self, offset: usize, out: &mut [u8]) -> KernelResult<()>;
    fn write(&mut self, offset: usize, data: &[u8]) -> KernelResult<()>;
}

/// Controller register summary and active playback stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HdaInfo {
    pub gcap: u16,
    pub version_major: u8,
    pub version_minor: u8,
    pub codec_mask: u16,
}

/// Active playback stream description.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HdaStreamInfo {
    pub stream_index: u8,
    pub stream_base: usize,
    pub format: StreamFormat,
    pub buffer_phys: u64,
    pub buffer_bytes: usize,
    pub codec: u8,
    pub dac: u8,
    pub pin: u8,
    pub running: bool,
}

/// Initialized HDA controller.
pub struct HdaController<A: MmioAccess, D: HdaDma> {
    regs: A,
    dma: D,
    info: HdaInfo,
    codec: Option<HdaCodecInfo>,
    corb_wp: u8,
    rirb_wp: u8,
    poll_limit: u32,
    stream: Option<HdaStreamInfo>,
}

impl<A: MmioAccess, D: HdaDma> HdaController<A, D> {
    /// Reset the controller, program CORB/RIRB and stop after transport setup.
    pub fn start(regs: A, dma: D) -> Result<Self, HdaError> {
        Self::start_inner(regs, dma, MAX_POLL_ITERATIONS)
    }

    #[cfg(test)]
    pub(crate) fn start_with_poll_limit(
        regs: A,
        dma: D,
        poll_limit: u32,
    ) -> Result<Self, HdaError> {
        Self::start_inner(regs, dma, poll_limit)
    }

    fn start_inner(mut regs: A, mut dma: D, poll_limit: u32) -> Result<Self, HdaError> {
        if regs.len() < 0x100 {
            return Err(HdaError::Unsupported);
        }
        if dma.len() < HDA_DMA_FRAMES * PAGE_SIZE {
            return Err(HdaError::InvalidArgument);
        }
        let phys = dma.phys().get();
        if phys == 0 || !phys.is_multiple_of(PAGE_SIZE as u64) {
            return Err(HdaError::InvalidArgument);
        }

        let gctl = regs.read_u32(reg::GCTL)?;
        regs.write_u32(reg::GCTL, gctl & !bits::GCTL_CRST)?;
        let mut reset_ok = false;
        for _ in 0..poll_limit {
            if regs.read_u32(reg::GCTL)? & bits::GCTL_CRST == 0 {
                reset_ok = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !reset_ok {
            return Err(HdaError::Timeout);
        }
        regs.write_u32(reg::GCTL, gctl | bits::GCTL_CRST)?;
        let mut ready = false;
        for _ in 0..poll_limit {
            if regs.read_u32(reg::GCTL)? & bits::GCTL_CRST != 0 {
                ready = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !ready {
            return Err(HdaError::Timeout);
        }

        let gcap = regs.read_u16(reg::GCAP)?;
        let version_minor = regs.read_u8(reg::VMIN)?;
        let version_major = regs.read_u8(reg::VMAJ)?;
        let codec_mask = regs.read_u16(reg::STATESTS)? & 0x7fff;
        if codec_mask == 0 {
            return Err(HdaError::NoCodec);
        }

        let zeros = [0u8; 256];
        let mut offset = 0usize;
        while offset < DATA_OFFSET {
            let chunk = (DATA_OFFSET - offset).min(zeros.len());
            dma.write(offset, &zeros[..chunk])?;
            offset += chunk;
        }

        // CORB setup: 256-entry ring, 64-bit base, reset pointers, DMA enable.
        regs.write_u8(reg::CORBSIZE, CORBSIZE_256)?;
        let corb_phys = phys + CORB_OFFSET as u64;
        regs.write_u32(reg::CORBLBASE, corb_phys as u32)?;
        regs.write_u32(reg::CORBUBASE, (corb_phys >> 32) as u32)?;
        regs.write_u16(reg::CORBRP, bits::CORBRP_RESET)?;
        regs.write_u16(reg::CORBRP, 0)?;
        regs.write_u16(reg::CORBWP, 0)?;
        regs.write_u8(reg::CORBCTL, bits::CORBCTL_DMA as u8)?;

        // RIRB setup.
        regs.write_u8(reg::RIRBSIZE, RIRBSIZE_256)?;
        let rirb_phys = phys + RIRB_OFFSET as u64;
        regs.write_u32(reg::RIRBLBASE, rirb_phys as u32)?;
        regs.write_u32(reg::RIRBUBASE, (rirb_phys >> 32) as u32)?;
        regs.write_u16(reg::RIRBWP, bits::RIRBWP_RESET)?;
        regs.write_u16(reg::RINTCNT, 1)?;
        regs.write_u8(reg::RIRBCTL, bits::RIRBCTL_DMA as u8)?;

        Ok(Self {
            regs,
            dma,
            info: HdaInfo {
                gcap,
                version_major,
                version_minor,
                codec_mask,
            },
            codec: None,
            corb_wp: 0,
            rirb_wp: 0,
            poll_limit,
            stream: None,
        })
    }

    /// Controller register summary.
    pub const fn info(&self) -> &HdaInfo {
        &self.info
    }

    /// Enumerated codec topology, when [`Self::enumerate_codec`] ran.
    pub const fn codec(&self) -> Option<&HdaCodecInfo> {
        self.codec.as_ref()
    }

    /// Active playback stream description.
    pub const fn stream(&self) -> Option<&HdaStreamInfo> {
        self.stream.as_ref()
    }

    /// Borrow the MMIO window.
    pub const fn regs(&self) -> &A {
        &self.regs
    }

    /// Borrow the DMA window.
    pub const fn dma(&self) -> &D {
        &self.dma
    }

    /// Send one verb and wait for its RIRB response.
    pub fn send_verb(
        &mut self,
        codec: u8,
        node: u8,
        verb_id: u16,
        payload: u16,
    ) -> Result<u32, HdaError> {
        if codec > 14 {
            return Err(HdaError::InvalidArgument);
        }
        let slot = (self.corb_wp.wrapping_add(1)) & ((RING_ENTRIES - 1) as u8);
        let word = encode_verb(codec, node, verb_id, payload);
        let corb_offset = CORB_OFFSET + usize::from(slot) * 4;
        self.dma.write(corb_offset, &word.to_le_bytes())?;
        self.corb_wp = slot;
        // The CORB write pointer register is 16-bit; only the low byte counts.
        self.regs.write_u16(reg::CORBWP, u16::from(slot))?;

        let mut completed = None;
        for _ in 0..self.poll_limit {
            let value = self.regs.read_u16(reg::RIRBWP)? & 0xff;
            if value as u8 != self.rirb_wp {
                completed = Some(value as u8);
                break;
            }
            core::hint::spin_loop();
        }
        let new_wp = completed.ok_or(HdaError::Timeout)?;
        let entry_offset = RIRB_OFFSET + usize::from(new_wp) * 8;
        let mut entry = [0u8; 8];
        self.dma.read(entry_offset, &mut entry)?;
        self.rirb_wp = new_wp;
        let response = u32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]);
        // Clear RIRB interrupt status bits (write-one-to-clear).
        self.regs.write_u8(reg::RIRBSTS, 0x05)?;
        Ok(response)
    }

    /// Issue `GET_PARAMETER` for a node parameter.
    pub fn get_parameter(&mut self, codec: u8, node: u8, parameter: u8) -> Result<u32, HdaError> {
        self.send_verb(codec, node, verb::GET_PARAMETER, u16::from(parameter))
    }

    /// Enumerate the first responding audio codec and its widgets.
    pub fn enumerate_codec(&mut self) -> Result<&HdaCodecInfo, HdaError> {
        let mask = self.info.codec_mask;
        if mask == 0 {
            return Err(HdaError::NoCodec);
        }
        for address in 0..=14u8 {
            if mask & (1 << address) == 0 {
                continue;
            }
            let vendor_id = self.get_parameter(address, 0, codec_param::VENDOR_ID)?;
            if vendor_id == 0xffff_ffff || vendor_id == 0 {
                continue;
            }
            let revision_id = self.get_parameter(address, 0, codec_param::REVISION_ID)?;
            let fg_type = self.get_parameter(address, 1, codec_param::FUNCTION_TYPE)? & 0xff;
            if fg_type != u32::from(super::regs::FUNCTION_TYPE_AUDIO) {
                continue;
            }
            let node_info = self.get_parameter(address, 1, codec_param::NODE_COUNT)?;
            let first_node = (node_info & 0xff) as u8;
            let node_count = ((node_info >> 8) & 0xff) as u8;
            if node_count > 64 {
                return Err(HdaError::Unsupported);
            }
            let mut widgets = alloc::vec::Vec::new();
            let start = if first_node == 0 { 2 } else { first_node };
            for node in start..start.saturating_add(node_count) {
                let cap = self.get_parameter(address, node, codec_param::AUDIO_WIDGET_CAP)?;
                if cap == 0 || cap == 0xffff_ffff {
                    continue;
                }
                let (kind, channels) = parse_audio_widget_cap(cap);
                let mut pin_config = None;
                let mut pin_capabilities = 0u32;
                let mut amp_capabilities = 0u32;
                let mut connection_count = 0u8;
                if kind == WidgetType::PinComplex {
                    let config = self.send_verb(address, node, verb::GET_CONFIG_DEFAULT, 0)?;
                    pin_config = Some(decode_pin_config(config));
                    pin_capabilities =
                        self.get_parameter(address, node, codec_param::PIN_CAPABILITIES)?;
                }
                if matches!(kind, WidgetType::Dac | WidgetType::PinComplex) {
                    amp_capabilities = self
                        .get_parameter(address, node, codec_param::AMP_CAPABILITIES)
                        .unwrap_or(0);
                }
                if matches!(kind, WidgetType::Mixer | WidgetType::Selector) {
                    let connections = self
                        .get_parameter(address, node, codec_param::CONN_LIST_LEN)
                        .unwrap_or(0);
                    connection_count = (connections & 0x7f) as u8;
                }
                widgets.push(HdaWidget {
                    node,
                    kind,
                    channels,
                    pin_config,
                    pin_capabilities,
                    amp_capabilities,
                    connection_count,
                });
            }
            let info = HdaCodecInfo {
                address,
                vendor_id,
                revision_id,
                node_count,
                widgets,
            };
            self.codec = Some(info);
            return self.codec.as_ref().ok_or(HdaError::NoCodec);
        }
        Err(HdaError::NoCodec)
    }

    /// Program the first output stream for the enumerated codec.
    pub fn program_output_stream(
        &mut self,
        format: StreamFormat,
    ) -> Result<HdaStreamInfo, HdaError> {
        if !format.is_supported() {
            return Err(HdaError::Unsupported);
        }
        if self.codec.is_none() {
            self.enumerate_codec()?;
        }
        let (address, dac, pin) = {
            let codec = self.codec.as_ref().ok_or(HdaError::NoCodec)?;
            let address = codec.address;
            let dac = codec.first_dac().ok_or(HdaError::NoOutput)?.node;
            let pin = codec.first_output_pin().ok_or(HdaError::NoOutput)?.node;
            (address, dac, pin)
        };

        let encoded_format = format.encode();
        self.send_verb(address, dac, verb::SET_STREAM_FORMAT, encoded_format)?;
        self.send_verb(
            address,
            dac,
            verb::SET_CONVERTER_STREAM_CHANNEL,
            u16::from(format.stream_id) & 0x0f,
        )?;
        self.send_verb(
            address,
            dac,
            verb::SET_AMP_GAIN_MUTE,
            amp_param(true, 0, false, 0),
        )?;
        self.send_verb(address, pin, verb::SET_PIN_WIDGET_CONTROL, PIN_CTRL_OUT_EN)?;

        let stream_index = 0u8;
        let stream_base = reg::STREAM_BASE + usize::from(stream_index) * reg::STREAM_STRIDE;
        // Reset the stream descriptor.
        let control = self.regs.read_u32(stream_base + stream::CTL)?;
        self.regs
            .write_u32(stream_base + stream::CTL, control | bits::SD_CTL_SRST)?;
        let mut reset_done = false;
        for _ in 0..self.poll_limit {
            if self.regs.read_u32(stream_base + stream::CTL)? & bits::SD_CTL_SRST == 0 {
                reset_done = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !reset_done {
            return Err(HdaError::Timeout);
        }
        let buffer_bytes = MAX_PLAYBACK_BYTES;
        self.regs
            .write_u32(stream_base + stream::CBL, buffer_bytes as u32)?;
        self.regs.write_u16(stream_base + stream::LVI, 0)?;
        self.regs
            .write_u16(stream_base + stream::FMT, encoded_format)?;
        let bdl_phys = self.dma.phys().get() + BDL_OFFSET as u64;
        self.regs
            .write_u32(stream_base + stream::BDPL, bdl_phys as u32)?;
        self.regs
            .write_u32(stream_base + stream::BDPU, (bdl_phys >> 32) as u32)?;
        let buffer_phys = self.dma.phys().get() + DATA_OFFSET as u64;
        let mut bdl = [0u8; 16];
        bdl[0..4].copy_from_slice(&(buffer_phys as u32).to_le_bytes());
        bdl[4..8].copy_from_slice(&((buffer_phys >> 32) as u32).to_le_bytes());
        bdl[8..12].copy_from_slice(&(buffer_bytes as u32).to_le_bytes());
        bdl[12..16].copy_from_slice(&bits::BDL_IOC.to_le_bytes());
        self.dma.write(BDL_OFFSET, &bdl)?;
        let control = (control & !(bits::SD_CTL_SRST | bits::SD_CTL_RUN))
            | bits::SD_CTL_IOCE
            | bits::SD_CTL_RUN;
        self.regs.write_u32(stream_base + stream::CTL, control)?;
        let info = HdaStreamInfo {
            stream_index,
            stream_base,
            format,
            buffer_phys,
            buffer_bytes,
            codec: address,
            dac,
            pin,
            running: true,
        };
        self.stream = Some(info);
        Ok(info)
    }

    /// Stop the active playback stream (clears `SD_CTL.RUN`).
    pub fn stop_stream(&mut self) -> Result<(), HdaError> {
        let Some(mut info) = self.stream else {
            return Ok(());
        };
        let control = self.regs.read_u32(info.stream_base + stream::CTL)?;
        self.regs
            .write_u32(info.stream_base + stream::CTL, control & !bits::SD_CTL_RUN)?;
        info.running = false;
        self.stream = Some(info);
        Ok(())
    }

    /// Read the stream position in link frames (`LPIB`).
    pub fn stream_position(&self) -> Result<u32, HdaError> {
        let info = self.stream.ok_or(HdaError::NoOutput)?;
        Ok(self.regs.read_u32(info.stream_base + stream::LPIB)?)
    }

    /// Clear pending stream status bits (`BCIS`) for the active stream.
    pub fn clear_stream_status(&mut self) -> Result<(), HdaError> {
        let info = self.stream.ok_or(HdaError::NoOutput)?;
        self.regs
            .write_u16(info.stream_base + stream::STS, bits::SD_STS_BCIS)?;
        Ok(())
    }
}
