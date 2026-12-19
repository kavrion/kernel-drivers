//! ACPI Embedded Controller (EC) port protocol.
//!
//! The EC is reached through the status/command port (`0x66`) and data port
//! (`0x62`). [`EcController`] implements bounded waits for input-buffer-full and
//! output-buffer-full, the basic read/write/query commands and status flags.
//! Port I/O lives behind [`PortIo`] so the protocol is host-testable with a
//! recording fake and the kernel plugs in [`crate::X86PortIo`].
//!
//! Burst mode and the ACPI `_REG`/GPE handshake are deliberately not performed
//! here; callers must have evaluated `_REG` and enabled EC GPEs first.

use crate::driver::PortIo;

/// EC data port (also ACPI PM1/EC data register).
pub const EC_DATA_PORT: u16 = 0x62;
/// EC status/command port.
pub const EC_STATUS_PORT: u16 = 0x66;
/// Maximum status polls for one byte transfer.
pub const EC_TIMEOUT_POLLS: u32 = 100_000;

/// EC status register bits.
pub mod status {
    pub const OBF: u8 = 1 << 0;
    pub const IBF: u8 = 1 << 1;
    pub const CMD: u8 = 1 << 3;
    pub const BURST: u8 = 1 << 4;
    pub const SCI_EVT: u8 = 1 << 5;
    pub const SMI_EVT: u8 = 1 << 6;
}

/// EC commands written to [`EC_STATUS_PORT`].
pub mod command {
    pub const READ: u8 = 0x80;
    pub const WRITE: u8 = 0x81;
    pub const BURST_ENABLE: u8 = 0x82;
    pub const BURST_DISABLE: u8 = 0x83;
    pub const QUERY: u8 = 0x84;
}

/// Errors reported by the EC protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EcError {
    /// A status poll exceeded [`EC_TIMEOUT_POLLS`].
    Timeout,
    /// The status flags indicated an invalid handshake.
    Protocol,
    /// The requested EC RAM offset is outside the 8-bit address space.
    InvalidOffset,
}

impl From<EcError> for kernel_core::KernelError {
    fn from(error: EcError) -> Self {
        match error {
            EcError::Timeout => kernel_core::KernelError::Timeout,
            EcError::Protocol => kernel_core::KernelError::Io,
            EcError::InvalidOffset => kernel_core::KernelError::InvalidArgument,
        }
    }
}

/// Status snapshot of the Embedded Controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EcStatus {
    pub raw: u8,
}

impl EcStatus {
    pub const fn input_full(self) -> bool {
        self.raw & status::IBF != 0
    }

    pub const fn output_full(self) -> bool {
        self.raw & status::OBF != 0
    }

    pub const fn command_pending(self) -> bool {
        self.raw & status::CMD != 0
    }

    pub const fn burst_mode(self) -> bool {
        self.raw & status::BURST != 0
    }

    pub const fn sci_pending(self) -> bool {
        self.raw & status::SCI_EVT != 0
    }

    pub const fn smi_pending(self) -> bool {
        self.raw & status::SMI_EVT != 0
    }
}

/// Port-driven Embedded Controller protocol helper.
pub struct EcController<P: PortIo> {
    io: P,
}

impl<P: PortIo> EcController<P> {
    /// Bind the EC protocol to a port backend.
    pub const fn new(io: P) -> Self {
        Self { io }
    }

    /// Borrow the port backend.
    pub const fn io(&self) -> &P {
        &self.io
    }

    /// Mutably borrow the port backend.
    pub const fn io_mut(&mut self) -> &mut P {
        &mut self.io
    }

    /// Release the backend.
    pub fn into_io(self) -> P {
        self.io
    }

    /// Read the raw status register.
    pub fn status(&mut self) -> EcStatus {
        EcStatus {
            raw: self.io.inb(EC_STATUS_PORT),
        }
    }

    fn wait_input_clear(&mut self) -> Result<(), EcError> {
        for _ in 0..EC_TIMEOUT_POLLS {
            if self.status().raw & status::IBF == 0 {
                return Ok(());
            }
        }
        Err(EcError::Timeout)
    }

    fn wait_output_full(&mut self) -> Result<u8, EcError> {
        for _ in 0..EC_TIMEOUT_POLLS {
            let status = self.status();
            if status.raw & status::OBF != 0 {
                return Ok(self.io.inb(EC_DATA_PORT));
            }
        }
        Err(EcError::Timeout)
    }

    fn write_command(&mut self, byte: u8) -> Result<(), EcError> {
        self.wait_input_clear()?;
        self.io.outb(EC_STATUS_PORT, byte);
        Ok(())
    }

    fn write_data(&mut self, byte: u8) -> Result<(), EcError> {
        self.wait_input_clear()?;
        self.io.outb(EC_DATA_PORT, byte);
        Ok(())
    }

    /// Read one byte of EC RAM at `offset` (command `0x80`).
    pub fn read(&mut self, offset: u8) -> Result<u8, EcError> {
        self.write_command(command::READ)?;
        self.write_data(offset)?;
        self.wait_output_full()
    }

    /// Write one byte to EC RAM at `offset` (command `0x81`).
    pub fn write(&mut self, offset: u8, value: u8) -> Result<(), EcError> {
        self.write_command(command::WRITE)?;
        self.write_data(offset)?;
        self.write_data(value)
    }

    /// Read multiple consecutive EC RAM bytes.
    pub fn read_block(&mut self, offset: u8, out: &mut [u8]) -> Result<usize, EcError> {
        let mut count = 0usize;
        for (index, slot) in out.iter_mut().enumerate() {
            let address = usize::from(offset) + index;
            let Ok(address) = u8::try_from(address) else {
                break;
            };
            *slot = self.read(address)?;
            count += 1;
        }
        Ok(count)
    }

    /// Issue the `QR_EC` query command and return the pending event byte.
    ///
    /// Returns `Ok(None)` when the status register does not advertise a
    /// pending SCI event.
    pub fn query(&mut self) -> Result<Option<u8>, EcError> {
        if !self.status().sci_pending() {
            return Ok(None);
        }
        self.write_command(command::QUERY)?;
        Ok(Some(self.wait_output_full()?))
    }

    /// Enter burst mode (`0x82`) and verify the burst bit is reported.
    pub fn burst_enable(&mut self) -> Result<(), EcError> {
        self.write_command(command::BURST_ENABLE)?;
        if self.status().burst_mode() {
            Ok(())
        } else {
            Err(EcError::Protocol)
        }
    }

    /// Leave burst mode (`0x83`).
    pub fn burst_disable(&mut self) -> Result<(), EcError> {
        self.write_command(command::BURST_DISABLE)
    }

    /// Enable ACPI `_REG` style event delivery by leaving the kernel's IBF
    /// state idle; callers still have to clear EC GPE status separately.
    pub fn drain_output(&mut self) -> u8 {
        if self.status().output_full() {
            self.io.inb(EC_DATA_PORT)
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct FakeEc {
        log: Vec<(u8, u8)>,
        status_reads: VecDeque<u8>,
        data_reads: VecDeque<u8>,
        default_status: u8,
    }

    impl FakeEc {
        fn new(default_status: u8) -> Self {
            Self {
                log: Vec::new(),
                status_reads: VecDeque::new(),
                data_reads: VecDeque::new(),
                default_status,
            }
        }
    }

    impl PortIo for FakeEc {
        fn inb(&mut self, port: u16) -> u8 {
            if port == EC_STATUS_PORT {
                self.status_reads.pop_front().unwrap_or(self.default_status)
            } else if port == EC_DATA_PORT {
                self.data_reads.pop_front().unwrap_or(0)
            } else {
                0xff
            }
        }
        fn inw(&mut self, _: u16) -> u16 {
            0xffff
        }
        fn inl(&mut self, _: u16) -> u32 {
            0xffff_ffff
        }
        fn outb(&mut self, port: u16, value: u8) {
            self.log.push((port as u8, value));
        }
        fn outw(&mut self, _: u16, _: u16) {}
        fn outl(&mut self, _: u16, _: u32) {}
    }

    #[test]
    fn read_issues_command_offset_and_returns_data() {
        let mut ec = FakeEc::new(0);
        // Command write: 2 status polls (IBF set then clear), offset write
        // poll, then data read status poll with OBF set.
        ec.status_reads.extend([status::IBF, 0, 0, status::OBF]);
        ec.data_reads.push_back(0x5a);
        let mut controller = EcController::new(ec);
        assert_eq!(controller.read(0x40).unwrap(), 0x5a);
        let log = &controller.io().log;
        assert_eq!(log[0], (EC_STATUS_PORT as u8, command::READ));
        assert_eq!(log[1], (EC_DATA_PORT as u8, 0x40));
    }

    #[test]
    fn write_issues_command_offset_and_value() {
        let ec = FakeEc::new(0);
        let mut controller = EcController::new(ec);
        controller.write(0x22, 0xab).unwrap();
        let log = &controller.io().log;
        assert_eq!(log[0], (EC_STATUS_PORT as u8, command::WRITE));
        assert_eq!(log[1], (EC_DATA_PORT as u8, 0x22));
        assert_eq!(log[2], (EC_DATA_PORT as u8, 0xab));
    }

    #[test]
    fn timeout_is_bounded_when_ibf_sticks() {
        let ec = FakeEc::new(status::IBF);
        let mut controller = EcController::new(ec);
        assert_eq!(controller.write(0, 1), Err(EcError::Timeout));
    }

    #[test]
    fn query_returns_none_without_sci_and_event_when_pending() {
        let idle = FakeEc::new(0);
        let mut controller = EcController::new(idle);
        assert_eq!(controller.query().unwrap(), None);

        let mut pending = FakeEc::new(status::SCI_EVT);
        pending
            .status_reads
            .extend([status::SCI_EVT, 0, 0, status::OBF]);
        pending.data_reads.push_back(0x07);
        let mut controller = EcController::new(pending);
        assert_eq!(controller.query().unwrap(), Some(0x07));
        assert_eq!(
            controller.io().log[0],
            (EC_STATUS_PORT as u8, command::QUERY)
        );
    }

    #[test]
    fn block_read_stops_at_address_overflow() {
        let mut ec = FakeEc::new(0);
        ec.status_reads
            .extend([0, 0, status::OBF, 0, 0, status::OBF]);
        ec.data_reads.extend([0x11, 0x22]);
        let mut controller = EcController::new(ec);
        let mut out = [0u8; 4];
        assert_eq!(controller.read_block(0xfe, &mut out).unwrap(), 2);
        assert_eq!(&out[..2], &[0x11, 0x22]);
    }

    #[test]
    fn burst_requires_status_bit() {
        let mut ec = FakeEc::new(status::BURST);
        let mut controller = EcController::new(ec);
        assert_eq!(controller.burst_enable(), Ok(()));
        assert_eq!(controller.burst_disable(), Ok(()));
        ec = controller.into_io();
        ec.default_status = 0;
        let mut controller = EcController::new(ec);
        assert_eq!(controller.burst_enable(), Err(EcError::Protocol));
    }

    #[test]
    fn status_flags_decode() {
        let status = EcStatus {
            raw: status::OBF | status::SCI_EVT | status::BURST,
        };
        assert!(status.output_full());
        assert!(!status.input_full());
        assert!(status.sci_pending());
        assert!(status.burst_mode());
    }
}
