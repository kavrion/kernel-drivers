//! TPM 2.0 CRB (Command Response Buffer) polling driver.
//!
//! The driver drives one 4 KiB MMIO window through [`TpmTransport`]. The ACPI
//! TPM2 `control_address` points at `CRB_CTRL_REQ` (base + `0x40`), so the
//! window base is `control_address - 0x40`. Command and response buffer
//! locations and capacities are probed once from the CRB layout registers after
//! the TPM acknowledges `cmdReady`, bounded to the mapped window and cached for
//! later transactions; malformed addresses fall back to the data buffer at
//! base + `0x80`.
//!
//! Every wait is bounded by a caller-supplied monotonic-nanosecond deadline and
//! a hard poll budget, so an unresponsive or broken TPM cannot hang the boot.
//! Locality 0 is relinquished on both success and error paths.

use super::commands::{TPM2_HEADER_SIZE, TPM2_ST_NO_SESSIONS, TPM2_ST_SESSIONS};
use super::transport::{MMIO_WINDOW_SIZE, TpmError, TpmResult, TpmTransport, check_window};

/// Offset from the ACPI control address back to the CRB window base.
pub const CRB_CONTROL_OFFSET: u64 = 0x40;
/// Offset of the CRB data buffer inside the window.
pub const CRB_DATA_BUFFER_OFFSET: usize = 0x80;

/// CRB register offsets relative to the window base.
pub const CRB_LOC_STATE: usize = 0x00;
pub const CRB_LOC_CTRL: usize = 0x08;
pub const CRB_LOC_STS: usize = 0x0C;
pub const CRB_INTF_ID: usize = 0x30;
pub const CRB_INTF_ID2: usize = 0x34;
pub const CRB_CTRL_REQ: usize = 0x40;
pub const CRB_CTRL_STS: usize = 0x44;
pub const CRB_CTRL_CANCEL: usize = 0x48;
pub const CRB_CTRL_START: usize = 0x4C;
pub const CRB_CTRL_INT_ENABLE: usize = 0x50;
pub const CRB_CTRL_INT_STS: usize = 0x54;
pub const CRB_CTRL_CMD_SIZE: usize = 0x58;
pub const CRB_CTRL_CMD_LADDR: usize = 0x5C;
pub const CRB_CTRL_CMD_HADDR: usize = 0x60;
pub const CRB_CTRL_RSP_SIZE: usize = 0x64;
pub const CRB_CTRL_RSP_ADDR_LO: usize = 0x68;
pub const CRB_CTRL_RSP_ADDR_HI: usize = 0x6C;

/// `CRB_LOC_STATE`: locality has been assigned.
pub const CRB_LOC_STATE_LOC_ASSIGNED: u32 = 1 << 1;
/// `CRB_LOC_STATE`: TPM register interface is valid.
pub const CRB_LOC_STATE_TPM_REG_VALID_STS: u32 = 1 << 7;
/// `CRB_LOC_CTRL`: request access to locality 0.
pub const CRB_LOC_CTRL_REQUEST_ACCESS: u32 = 1 << 0;
/// `CRB_LOC_CTRL`: relinquish the active locality.
pub const CRB_LOC_CTRL_RELINQUISH: u32 = 1 << 1;
/// `CRB_LOC_STS`: access has been granted.
pub const CRB_LOC_STS_GRANTED: u32 = 1 << 0;
/// `CRB_CTRL_REQ`: request the TPM to become ready.
pub const CRB_CTRL_REQ_CMD_READY: u32 = 1 << 0;
/// `CRB_CTRL_REQ`: request the TPM to go idle.
pub const CRB_CTRL_REQ_GO_IDLE: u32 = 1 << 1;
/// `CRB_CTRL_STS`: fatal TPM error (`tpmSts`).
pub const CRB_CTRL_STS_ERROR: u32 = 1 << 0;
/// `CRB_CTRL_STS`: TPM idle flag (`tpmIdle`).
pub const CRB_CTRL_STS_TPM_IDLE: u32 = 1 << 1;
/// `CRB_CTRL_START`: start command processing.
pub const CRB_CTRL_START_INVOKE: u32 = 1 << 0;
/// `CRB_CTRL_CANCEL`: cancel the running command.
pub const CRB_CANCEL_INVOKE: u32 = 1 << 0;
/// Hard cap on polling iterations in addition to the time deadline.
pub const CRB_DEFAULT_MAX_POLLS: u32 = 1_000_000;

/// Bounded command/response buffer layout inside the 4 KiB CRB window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrbLayout {
    pub command_offset: usize,
    pub command_capacity: usize,
    pub response_offset: usize,
    pub response_capacity: usize,
}

impl CrbLayout {
    /// Fallback layout using the data buffer at offset `0x80`.
    pub const fn fallback() -> Self {
        let capacity = MMIO_WINDOW_SIZE - CRB_DATA_BUFFER_OFFSET;
        Self {
            command_offset: CRB_DATA_BUFFER_OFFSET,
            command_capacity: capacity,
            response_offset: CRB_DATA_BUFFER_OFFSET,
            response_capacity: capacity,
        }
    }
}

/// Polling CRB driver over a generic [`TpmTransport`].
pub struct CrbDriver<T: TpmTransport> {
    transport: T,
    control_address: u64,
    base_address: u64,
    layout: Option<CrbLayout>,
    max_polls: u32,
}

impl<T: TpmTransport> CrbDriver<T> {
    /// Validate the ACPI control address and build a driver.
    ///
    /// The CRB layout registers are probed once during the first `execute`,
    /// after `cmdReady` wakes the TPM, and cached for later transactions.
    pub fn new(transport: T, control_address: u64) -> TpmResult<Self> {
        if control_address == 0 || !control_address.is_multiple_of(4) {
            return Err(TpmError::InvalidArgument);
        }
        let base_address = control_address
            .checked_sub(CRB_CONTROL_OFFSET)
            .filter(|base| *base != 0)
            .ok_or(TpmError::InvalidArgument)?;
        Ok(Self {
            transport,
            control_address,
            base_address,
            layout: None,
            max_polls: CRB_DEFAULT_MAX_POLLS,
        })
    }

    /// ACPI control address used to construct the driver.
    pub const fn control_address(&self) -> u64 {
        self.control_address
    }

    /// Physical base of the mapped 4 KiB CRB window.
    pub const fn base_address(&self) -> u64 {
        self.base_address
    }

    /// Probed command/response buffer layout, or `None` before the first
    /// transaction.
    pub const fn layout(&self) -> Option<CrbLayout> {
        self.layout
    }

    /// Current hard poll budget.
    pub const fn max_polls(&self) -> u32 {
        self.max_polls
    }

    /// Override the hard poll budget (values below one are clamped to one).
    pub fn set_max_polls(&mut self, max_polls: u32) {
        self.max_polls = max_polls.max(1);
    }

    /// Borrow the underlying transport.
    pub const fn transport(&self) -> &T {
        &self.transport
    }

    /// Mutably borrow the underlying transport.
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Execute one TPM2 command through the CRB polling sequence.
    ///
    /// `deadline_ns` is an absolute monotonic timestamp in nanoseconds; the
    /// caller obtains it from its clock and passes `now_ns` to read the same
    /// clock. `response` receives the complete TPM2 response and the number of
    /// bytes written is returned. Locality 0 is relinquished on all outcomes.
    pub fn execute(
        &mut self,
        command: &[u8],
        response: &mut [u8],
        deadline_ns: u64,
        now_ns: &mut dyn FnMut() -> u64,
    ) -> TpmResult<usize> {
        validate_command(command)?;

        let loc_state = self.read32_reg(CRB_LOC_STATE)?;
        if loc_state & CRB_LOC_STATE_TPM_REG_VALID_STS == 0 {
            return Err(TpmError::RegisterInvalid);
        }

        self.write32_reg(CRB_LOC_CTRL, CRB_LOC_CTRL_REQUEST_ACCESS)?;
        let result = self.run_transaction(command, response, deadline_ns, now_ns);
        let relinquish = self.write32_reg(CRB_LOC_CTRL, CRB_LOC_CTRL_RELINQUISH);
        match result {
            Ok(length) => {
                relinquish?;
                Ok(length)
            }
            Err(error) => {
                let _ = relinquish;
                Err(error)
            }
        }
    }

    fn run_transaction(
        &mut self,
        command: &[u8],
        response: &mut [u8],
        deadline_ns: u64,
        now_ns: &mut dyn FnMut() -> u64,
    ) -> TpmResult<usize> {
        match self.wait_until(deadline_ns, now_ns, || {
            let sts = self.read32_reg(CRB_LOC_STS)?;
            Ok(sts & CRB_LOC_STS_GRANTED != 0)
        }) {
            Ok(()) => {}
            Err(TpmError::Timeout) => return Err(TpmError::LocalityDenied),
            Err(error) => return Err(error),
        }

        self.write32_reg(CRB_CTRL_REQ, CRB_CTRL_REQ_CMD_READY)?;
        self.wait_until(deadline_ns, now_ns, || {
            let req = self.read32_reg(CRB_CTRL_REQ)?;
            Ok(req & CRB_CTRL_REQ_CMD_READY == 0)
        })?;
        let ctrl_sts = self.read32_reg(CRB_CTRL_STS)?;
        if ctrl_sts & CRB_CTRL_STS_ERROR != 0 {
            return Err(TpmError::DeviceError);
        }
        if ctrl_sts & CRB_CTRL_STS_TPM_IDLE != 0 {
            return Err(TpmError::TpmNotReady);
        }

        let layout = match self.layout {
            Some(layout) => layout,
            None => {
                let layout = probe_layout(&self.transport, self.base_address)?;
                self.layout = Some(layout);
                layout
            }
        };
        if command.len() > layout.command_capacity {
            return Err(TpmError::CommandTooLarge);
        }
        if layout.response_capacity < TPM2_HEADER_SIZE {
            return Err(TpmError::ResponseSizeInvalid);
        }

        self.write_bytes_at(layout.command_offset, command)?;
        let command_size = u32::try_from(command.len()).map_err(|_| TpmError::CommandTooLarge)?;
        self.write32_reg(CRB_CTRL_CMD_SIZE, command_size)?;
        self.write32_reg(CRB_CTRL_START, CRB_CTRL_START_INVOKE)?;

        self.wait_until(deadline_ns, now_ns, || {
            let start = self.read32_reg(CRB_CTRL_START)?;
            if start & CRB_CTRL_START_INVOKE != 0 {
                return Ok(false);
            }
            let sts = self.read32_reg(CRB_CTRL_STS)?;
            if sts & CRB_CTRL_STS_ERROR != 0 {
                return Err(TpmError::DeviceError);
            }
            Ok(true)
        })?;

        let mut header = [0u8; TPM2_HEADER_SIZE];
        self.read_bytes_at(layout.response_offset, &mut header)?;
        let response_size = usize::try_from(u32::from_be_bytes([
            header[2], header[3], header[4], header[5],
        ]))
        .map_err(|_| TpmError::ResponseSizeInvalid)?;
        if response_size < TPM2_HEADER_SIZE || response_size > layout.response_capacity {
            return Err(TpmError::ResponseSizeInvalid);
        }
        if response_size > response.len() {
            return Err(TpmError::ResponseBufferTooSmall);
        }
        self.read_bytes_at(layout.response_offset, &mut response[..response_size])?;
        Ok(response_size)
    }

    fn wait_until(
        &self,
        deadline_ns: u64,
        now_ns: &mut dyn FnMut() -> u64,
        mut ready: impl FnMut() -> TpmResult<bool>,
    ) -> TpmResult<()> {
        let mut polls = 0u32;
        loop {
            if ready()? {
                return Ok(());
            }
            if polls >= self.max_polls || now_ns() >= deadline_ns {
                return Err(TpmError::Timeout);
            }
            polls = polls.saturating_add(1);
        }
    }

    fn read32_reg(&self, offset: usize) -> TpmResult<u32> {
        read32_checked(&self.transport, offset)
    }

    fn write32_reg(&mut self, offset: usize, value: u32) -> TpmResult<()> {
        write32_checked(&mut self.transport, offset, value)
    }

    fn read_bytes_at(&self, offset: usize, out: &mut [u8]) -> TpmResult<()> {
        check_window(offset, out.len())?;
        self.transport.read_bytes(offset, out)
    }

    fn write_bytes_at(&mut self, offset: usize, data: &[u8]) -> TpmResult<()> {
        check_window(offset, data.len())?;
        self.transport.write_bytes(offset, data)
    }
}

fn validate_command(command: &[u8]) -> TpmResult<()> {
    if command.len() < TPM2_HEADER_SIZE {
        return Err(TpmError::MalformedCommand);
    }
    let tag = u16::from_be_bytes([command[0], command[1]]);
    if tag != TPM2_ST_NO_SESSIONS && tag != TPM2_ST_SESSIONS {
        return Err(TpmError::MalformedCommand);
    }
    let declared = usize::try_from(u32::from_be_bytes([
        command[2], command[3], command[4], command[5],
    ]))
    .map_err(|_| TpmError::MalformedCommand)?;
    if declared != command.len() {
        return Err(TpmError::MalformedCommand);
    }
    Ok(())
}

fn probe_layout<T: TpmTransport>(transport: &T, base_address: u64) -> TpmResult<CrbLayout> {
    let command_low = read32_checked(transport, CRB_CTRL_CMD_LADDR)?;
    let command_high = read32_checked(transport, CRB_CTRL_CMD_HADDR)?;
    let command_address = (u64::from(command_high) << 32) | u64::from(command_low);
    let command_size = read32_checked(transport, CRB_CTRL_CMD_SIZE)?;

    let response_low = read32_checked(transport, CRB_CTRL_RSP_ADDR_LO)?;
    let response_high = read32_checked(transport, CRB_CTRL_RSP_ADDR_HI)?;
    let response_address = (u64::from(response_high) << 32) | u64::from(response_low);
    let response_size = read32_checked(transport, CRB_CTRL_RSP_SIZE)?;

    let command_offset =
        buffer_offset(base_address, command_address).unwrap_or(CRB_DATA_BUFFER_OFFSET);
    let response_offset =
        buffer_offset(base_address, response_address).unwrap_or(CRB_DATA_BUFFER_OFFSET);
    Ok(CrbLayout {
        command_offset,
        command_capacity: buffer_capacity(command_size, command_offset),
        response_offset,
        response_capacity: buffer_capacity(response_size, response_offset),
    })
}

fn buffer_offset(base_address: u64, address: u64) -> Option<usize> {
    let offset = address.checked_sub(base_address)?;
    let offset = usize::try_from(offset).ok()?;
    if !(CRB_DATA_BUFFER_OFFSET..MMIO_WINDOW_SIZE).contains(&offset) {
        return None;
    }
    Some(offset)
}

fn buffer_capacity(size: u32, offset: usize) -> usize {
    let remaining = MMIO_WINDOW_SIZE.saturating_sub(offset);
    match usize::try_from(size) {
        Ok(value) if value > 0 => value.min(remaining),
        _ => remaining,
    }
}

fn read32_checked<T: TpmTransport>(transport: &T, offset: usize) -> TpmResult<u32> {
    if !offset.is_multiple_of(4) {
        return Err(TpmError::InvalidArgument);
    }
    check_window(offset, 4)?;
    transport.read32(offset)
}

fn write32_checked<T: TpmTransport>(transport: &mut T, offset: usize, value: u32) -> TpmResult<()> {
    if !offset.is_multiple_of(4) {
        return Err(TpmError::InvalidArgument);
    }
    check_window(offset, 4)?;
    transport.write32(offset, value)
}
