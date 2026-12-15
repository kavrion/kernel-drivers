//! Host tests for the CRB state machine, mock transport and TPM2 codecs.

use alloc::vec;
use alloc::vec::Vec;

use kernel_core::KernelError;

use super::*;

const BASE: u64 = 0xFED4_0000;
const CONTROL: u64 = BASE + CRB_CONTROL_OFFSET;
const DEFAULT_CAPACITY: u32 = (MMIO_WINDOW_SIZE - CRB_DATA_BUFFER_OFFSET) as u32;

struct MockCrb {
    base: u64,
    mem: [u8; MMIO_WINDOW_SIZE],
    response: Vec<u8>,
    grant_locality: bool,
    cmd_ready_stuck: bool,
    start_stuck: bool,
    stay_idle: bool,
    commands: Vec<Vec<u8>>,
    locality_requests: u32,
    locality_relinquishes: u32,
    started: u32,
}

fn read_word(mem: &[u8], offset: usize) -> u32 {
    let mut bytes = [0u8; 4];
    bytes.copy_from_slice(&mem[offset..offset + 4]);
    u32::from_le_bytes(bytes)
}

fn write_word(mem: &mut [u8], offset: usize, value: u32) {
    mem[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn offset_from_base(base: u64, address: u64) -> Option<usize> {
    let offset = usize::try_from(address.checked_sub(base)?).ok()?;
    (offset < MMIO_WINDOW_SIZE).then_some(offset)
}

impl MockCrb {
    fn new(base: u64) -> Self {
        let mut mock = Self {
            base,
            mem: [0u8; MMIO_WINDOW_SIZE],
            response: Vec::new(),
            grant_locality: true,
            cmd_ready_stuck: false,
            start_stuck: false,
            stay_idle: false,
            commands: Vec::new(),
            locality_requests: 0,
            locality_relinquishes: 0,
            started: 0,
        };
        mock.write_reg(CRB_LOC_STATE, CRB_LOC_STATE_TPM_REG_VALID_STS);
        mock.write_reg(CRB_CTRL_STS, CRB_CTRL_STS_TPM_IDLE);
        mock.write_reg(CRB_CTRL_CMD_SIZE, DEFAULT_CAPACITY);
        mock.write_reg(CRB_CTRL_RSP_SIZE, DEFAULT_CAPACITY);
        mock.set_command_address(base + CRB_DATA_BUFFER_OFFSET as u64);
        mock.set_response_address(base + CRB_DATA_BUFFER_OFFSET as u64);
        mock
    }

    fn reg(&self, offset: usize) -> u32 {
        read_word(&self.mem, offset)
    }

    fn write_reg(&mut self, offset: usize, value: u32) {
        write_word(&mut self.mem, offset, value);
    }

    fn set_command_address(&mut self, address: u64) {
        self.write_reg(CRB_CTRL_CMD_LADDR, address as u32);
        self.write_reg(CRB_CTRL_CMD_HADDR, (address >> 32) as u32);
    }

    fn set_response_address(&mut self, address: u64) {
        self.write_reg(CRB_CTRL_RSP_ADDR_LO, address as u32);
        self.write_reg(CRB_CTRL_RSP_ADDR_HI, (address >> 32) as u32);
    }

    fn clear_valid_status(&mut self) {
        let value = self.reg(CRB_LOC_STATE) & !CRB_LOC_STATE_TPM_REG_VALID_STS;
        self.write_reg(CRB_LOC_STATE, value);
    }

    fn capture_command(&mut self) -> Vec<u8> {
        let size = usize::try_from(self.reg(CRB_CTRL_CMD_SIZE)).unwrap_or(0);
        let low = u64::from(self.reg(CRB_CTRL_CMD_LADDR));
        let high = u64::from(self.reg(CRB_CTRL_CMD_HADDR));
        let address = (high << 32) | low;
        let offset = offset_from_base(self.base, address).unwrap_or(CRB_DATA_BUFFER_OFFSET);
        let size = size.min(MMIO_WINDOW_SIZE.saturating_sub(offset));
        self.mem[offset..offset + size].to_vec()
    }

    fn write_response_buffer(&mut self) {
        let low = u64::from(self.reg(CRB_CTRL_RSP_ADDR_LO));
        let high = u64::from(self.reg(CRB_CTRL_RSP_ADDR_HI));
        let address = (high << 32) | low;
        let offset = offset_from_base(self.base, address).unwrap_or(CRB_DATA_BUFFER_OFFSET);
        if !self.response.is_empty() && offset + self.response.len() <= MMIO_WINDOW_SIZE {
            self.mem[offset..offset + self.response.len()].copy_from_slice(&self.response);
        }
    }
}

impl TpmTransport for MockCrb {
    fn read32(&self, offset: usize) -> TpmResult<u32> {
        if !offset.is_multiple_of(4) {
            return Err(TpmError::InvalidArgument);
        }
        let end = offset.checked_add(4).ok_or(TpmError::Bounds)?;
        if end > MMIO_WINDOW_SIZE {
            return Err(TpmError::Bounds);
        }
        Ok(read_word(&self.mem, offset))
    }

    fn write32(&mut self, offset: usize, value: u32) -> TpmResult<()> {
        if !offset.is_multiple_of(4) {
            return Err(TpmError::InvalidArgument);
        }
        let end = offset.checked_add(4).ok_or(TpmError::Bounds)?;
        if end > MMIO_WINDOW_SIZE {
            return Err(TpmError::Bounds);
        }
        write_word(&mut self.mem, offset, value);
        match offset {
            CRB_LOC_CTRL => {
                if value & CRB_LOC_CTRL_REQUEST_ACCESS != 0 {
                    self.locality_requests = self.locality_requests.saturating_add(1);
                    if self.grant_locality {
                        let sts = self.reg(CRB_LOC_STS) | CRB_LOC_STS_GRANTED;
                        self.write_reg(CRB_LOC_STS, sts);
                        let state = self.reg(CRB_LOC_STATE) | CRB_LOC_STATE_LOC_ASSIGNED;
                        self.write_reg(CRB_LOC_STATE, state);
                    }
                }
                if value & CRB_LOC_CTRL_RELINQUISH != 0 {
                    self.locality_relinquishes = self.locality_relinquishes.saturating_add(1);
                    let sts = self.reg(CRB_LOC_STS) & !CRB_LOC_STS_GRANTED;
                    self.write_reg(CRB_LOC_STS, sts);
                    let state = self.reg(CRB_LOC_STATE) & !CRB_LOC_STATE_LOC_ASSIGNED;
                    self.write_reg(CRB_LOC_STATE, state);
                }
            }
            CRB_CTRL_REQ => {
                if value & CRB_CTRL_REQ_CMD_READY != 0 && !self.cmd_ready_stuck {
                    self.write_reg(CRB_CTRL_REQ, 0);
                    if !self.stay_idle {
                        let sts = self.reg(CRB_CTRL_STS) & !CRB_CTRL_STS_TPM_IDLE;
                        self.write_reg(CRB_CTRL_STS, sts);
                    }
                }
            }
            CRB_CTRL_START if value & CRB_CTRL_START_INVOKE != 0 => {
                self.started = self.started.saturating_add(1);
                if !self.start_stuck {
                    let command = self.capture_command();
                    self.commands.push(command);
                    self.write_response_buffer();
                    self.write_reg(CRB_CTRL_START, 0);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn read_bytes(&self, offset: usize, out: &mut [u8]) -> TpmResult<()> {
        let end = offset.checked_add(out.len()).ok_or(TpmError::Bounds)?;
        if end > MMIO_WINDOW_SIZE {
            return Err(TpmError::Bounds);
        }
        out.copy_from_slice(&self.mem[offset..end]);
        Ok(())
    }

    fn write_bytes(&mut self, offset: usize, data: &[u8]) -> TpmResult<()> {
        let end = offset.checked_add(data.len()).ok_or(TpmError::Bounds)?;
        if end > MMIO_WINDOW_SIZE {
            return Err(TpmError::Bounds);
        }
        self.mem[offset..end].copy_from_slice(data);
        Ok(())
    }
}

fn stepping_clock() -> impl FnMut() -> u64 {
    let mut now = 0u64;
    move || {
        now = now.saturating_add(10);
        now
    }
}

fn response(tag: u16, code: u32, payload: &[u8]) -> Vec<u8> {
    let size = TPM2_HEADER_SIZE + payload.len();
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(&tag.to_be_bytes());
    out.extend_from_slice(&(size as u32).to_be_bytes());
    out.extend_from_slice(&code.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn pcr_extend_ok_response() -> Vec<u8> {
    vec![
        0x80, 0x02, 0x00, 0x00, 0x00, 0x13, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00,
    ]
}

fn pcr_read_response(update_counter: u32, bitmap: &[u8], digest: &[u8]) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&update_counter.to_be_bytes());
    payload.extend_from_slice(&1u32.to_be_bytes());
    payload.extend_from_slice(&TPM_ALG_SHA256.to_be_bytes());
    payload.push(bitmap.len() as u8);
    payload.extend_from_slice(bitmap);
    payload.extend_from_slice(&1u32.to_be_bytes());
    payload.extend_from_slice(&(digest.len() as u16).to_be_bytes());
    payload.extend_from_slice(digest);
    response(TPM2_ST_NO_SESSIONS, 0, &payload)
}

#[test]
fn crb_happy_path_executes_pcr_extend_and_relinquishes_locality() {
    let mut mock = MockCrb::new(BASE);
    mock.response = pcr_extend_ok_response();
    let digest = [0xA5u8; SHA256_DIGEST_SIZE];
    let command = pcr_extend_sha256_command(16, &digest);

    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    assert_eq!(driver.control_address(), CONTROL);
    assert_eq!(driver.base_address(), BASE);
    assert_eq!(driver.layout(), None);

    let mut response_buffer = [0u8; 64];
    let mut clock = stepping_clock();
    let written = driver
        .execute(&command, &mut response_buffer, 1_000, &mut clock)
        .unwrap();
    assert_eq!(written, 19);
    assert_eq!(
        &response_buffer[..written],
        pcr_extend_ok_response().as_slice()
    );
    parse_pcr_extend_response(&response_buffer[..written]).unwrap();

    let mock = driver.transport();
    assert_eq!(mock.commands.len(), 1);
    assert_eq!(mock.commands[0], command);
    assert_eq!(mock.started, 1);
    assert_eq!(mock.locality_requests, 1);
    assert_eq!(mock.locality_relinquishes, 1);
    assert_eq!(mock.reg(CRB_LOC_STS) & CRB_LOC_STS_GRANTED, 0);
    assert_eq!(mock.reg(CRB_CTRL_CMD_SIZE), command.len() as u32);
}

#[test]
fn crb_pcr_read_round_trip_through_mock() {
    let mut mock = MockCrb::new(BASE);
    let digest = [0x3Cu8; SHA256_DIGEST_SIZE];
    let bitmap = [0x00, 0x02, 0x00];
    mock.response = pcr_read_response(9, &bitmap, &digest);

    let mut selection = PcrSelection::sha256();
    selection.set_pcr(9).unwrap();
    let command = pcr_read_command(&selection);
    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    let mut response_buffer = [0u8; 128];
    let mut clock = stepping_clock();
    let written = driver
        .execute(&command, &mut response_buffer, 1_000, &mut clock)
        .unwrap();
    assert_eq!(written, 62);
    assert_eq!(driver.transport().commands[0], command);

    let parsed = parse_pcr_read_response(&response_buffer[..written]).unwrap();
    assert_eq!(parsed.update_counter, 9);
    assert_eq!(parsed.selections, vec![selection]);
    assert_eq!(parsed.digests.len(), 1);
    assert_eq!(parsed.digests[0].as_bytes(), digest);

    // The probed capacity is cached: a larger follow-up command must still fit
    // even though CRB_CTRL_CMD_SIZE now carries the previous request length.
    let extend_digest = [0x11u8; SHA256_DIGEST_SIZE];
    let extend = pcr_extend_sha256_command(16, &extend_digest);
    driver.transport_mut().response = pcr_extend_ok_response();
    let mut extend_response = [0u8; 32];
    let extend_written = driver
        .execute(&extend, &mut extend_response, 1_000, &mut clock)
        .unwrap();
    assert_eq!(extend_written, 19);
    parse_pcr_extend_response(&extend_response[..extend_written]).unwrap();
    assert_eq!(driver.transport().commands[1], extend);
}

#[test]
fn crb_polls_timeout_and_still_relinquishes_locality() {
    let command = startup_command(TPM_SU_CLEAR);

    let mut mock = MockCrb::new(BASE);
    mock.start_stuck = true;
    mock.response = response(TPM2_ST_NO_SESSIONS, 0, &[]);
    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    let mut response_buffer = [0u8; 32];
    let mut clock = stepping_clock();
    assert_eq!(
        driver.execute(&command, &mut response_buffer, 25, &mut clock),
        Err(TpmError::Timeout)
    );
    assert_eq!(driver.transport().locality_relinquishes, 1);
    assert_eq!(driver.transport().started, 1);
    assert_eq!(driver.transport().reg(CRB_LOC_STS) & CRB_LOC_STS_GRANTED, 0);

    let mut mock = MockCrb::new(BASE);
    mock.cmd_ready_stuck = true;
    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    let mut clock = stepping_clock();
    assert_eq!(
        driver.execute(&command, &mut response_buffer, 25, &mut clock),
        Err(TpmError::Timeout)
    );
    assert_eq!(driver.transport().locality_relinquishes, 1);

    // The hard poll budget terminates even if the caller's clock is frozen.
    let mut mock = MockCrb::new(BASE);
    mock.start_stuck = true;
    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    driver.set_max_polls(4);
    let mut frozen = || 0u64;
    assert_eq!(
        driver.execute(&command, &mut response_buffer, u64::MAX, &mut frozen),
        Err(TpmError::Timeout)
    );
}

#[test]
fn crb_locality_denial_and_register_checks() {
    let command = startup_command(TPM_SU_CLEAR);
    let mut response_buffer = [0u8; 32];

    let mut mock = MockCrb::new(BASE);
    mock.grant_locality = false;
    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    let mut clock = stepping_clock();
    assert_eq!(
        driver.execute(&command, &mut response_buffer, 25, &mut clock),
        Err(TpmError::LocalityDenied)
    );
    assert_eq!(driver.transport().locality_requests, 1);
    assert_eq!(driver.transport().locality_relinquishes, 1);

    let mut mock = MockCrb::new(BASE);
    mock.clear_valid_status();
    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    let mut clock = stepping_clock();
    assert_eq!(
        driver.execute(&command, &mut response_buffer, 1_000, &mut clock),
        Err(TpmError::RegisterInvalid)
    );
    assert_eq!(driver.transport().locality_requests, 0);

    let mut mock = MockCrb::new(BASE);
    mock.stay_idle = true;
    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    let mut clock = stepping_clock();
    assert_eq!(
        driver.execute(&command, &mut response_buffer, 1_000, &mut clock),
        Err(TpmError::TpmNotReady)
    );
    assert_eq!(driver.transport().locality_relinquishes, 1);
}

#[test]
fn crb_validates_response_size_and_caller_buffer() {
    let command = startup_command(TPM_SU_CLEAR);
    let mut response_buffer = [0u8; 32];

    // Declared response size larger than the probed buffer capacity.
    let mut mock = MockCrb::new(BASE);
    mock.response = vec![0x80, 0x01, 0x00, 0x00, 0x20, 0x00, 0, 0, 0, 0];
    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    let mut clock = stepping_clock();
    assert_eq!(
        driver.execute(&command, &mut response_buffer, 1_000, &mut clock),
        Err(TpmError::ResponseSizeInvalid)
    );
    assert_eq!(driver.transport().locality_relinquishes, 1);

    // Declared response size smaller than the TPM2 header.
    let mut mock = MockCrb::new(BASE);
    mock.response = vec![0x80, 0x01, 0x00, 0x00, 0x00, 0x05, 0, 0, 0, 0];
    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    let mut clock = stepping_clock();
    assert_eq!(
        driver.execute(&command, &mut response_buffer, 1_000, &mut clock),
        Err(TpmError::ResponseSizeInvalid)
    );

    // Valid response that does not fit the caller's buffer.
    let mut mock = MockCrb::new(BASE);
    mock.response = response(TPM2_ST_NO_SESSIONS, 0, &[0u8; 20]);
    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    let mut small = [0u8; 8];
    let mut clock = stepping_clock();
    assert_eq!(
        driver.execute(&command, &mut small, 1_000, &mut clock),
        Err(TpmError::ResponseBufferTooSmall)
    );
}

#[test]
fn crb_falls_back_to_data_buffer_and_enforces_bounds() {
    let mut mock = MockCrb::new(BASE);
    mock.set_command_address(u64::MAX);
    mock.set_response_address(BASE + 0x2000);
    mock.write_reg(CRB_CTRL_CMD_SIZE, 0);
    mock.write_reg(CRB_CTRL_RSP_SIZE, 0);
    mock.response = response(TPM2_ST_NO_SESSIONS, 0, &[]);
    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    assert_eq!(driver.layout(), None);

    let command = startup_command(TPM_SU_STATE);
    let mut response_buffer = [0u8; 16];
    let mut clock = stepping_clock();
    let written = driver
        .execute(&command, &mut response_buffer, 1_000, &mut clock)
        .unwrap();
    assert_eq!(written, 10);
    parse_startup_response(&response_buffer[..written]).unwrap();
    assert_eq!(
        driver.layout(),
        Some(CrbLayout {
            command_offset: CRB_DATA_BUFFER_OFFSET,
            command_capacity: DEFAULT_CAPACITY as usize,
            response_offset: CRB_DATA_BUFFER_OFFSET,
            response_capacity: DEFAULT_CAPACITY as usize,
        })
    );

    // 4 KiB window bounds are enforced by the mock transport too.
    let mock = MockCrb::new(BASE);
    assert_eq!(mock.read32(MMIO_WINDOW_SIZE - 4), Ok(0));
    assert_eq!(mock.read32(MMIO_WINDOW_SIZE), Err(TpmError::Bounds));
    assert_eq!(mock.read32(2), Err(TpmError::InvalidArgument));
    let mut mock = mock;
    assert_eq!(
        mock.write_bytes(MMIO_WINDOW_SIZE - 1, &[0, 0]),
        Err(TpmError::Bounds)
    );
    assert_eq!(
        mock.read_bytes(0, &mut [0u8; MMIO_WINDOW_SIZE + 1]),
        Err(TpmError::Bounds)
    );
    assert_eq!(
        CrbDriver::new(MockCrb::new(BASE), 0).err(),
        Some(TpmError::InvalidArgument)
    );
    assert_eq!(
        CrbDriver::new(MockCrb::new(BASE), CRB_CONTROL_OFFSET).err(),
        Some(TpmError::InvalidArgument)
    );

    // Command larger than the probed CRB command capacity.
    let mut mock = MockCrb::new(BASE);
    mock.write_reg(CRB_CTRL_CMD_SIZE, 16);
    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    let oversized = get_capability_command(TPM_CAP_TPM_PROPERTIES, TPM_PT_MANUFACTURER, 1);
    let mut clock = stepping_clock();
    assert_eq!(
        driver.execute(&oversized, &mut response_buffer, 1_000, &mut clock),
        Err(TpmError::CommandTooLarge)
    );

    // Malformed TPM2 command header is rejected before touching locality.
    let mock = MockCrb::new(BASE);
    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    let mut bad = startup_command(TPM_SU_CLEAR);
    bad[0] = 0x00;
    assert_eq!(
        driver.execute(&bad, &mut response_buffer, 1_000, &mut clock),
        Err(TpmError::MalformedCommand)
    );
    assert_eq!(driver.transport().locality_requests, 0);
}

#[test]
fn crb_reports_tpm_rc_errors_through_parsers() {
    let rc = 0x0000_012F;
    let mut mock = MockCrb::new(BASE);
    mock.response = response(TPM2_ST_NO_SESSIONS, rc, &[]);
    let mut driver = CrbDriver::new(mock, CONTROL).unwrap();
    let command = startup_command(TPM_SU_CLEAR);
    let mut response_buffer = [0u8; 16];
    let mut clock = stepping_clock();
    let written = driver
        .execute(&command, &mut response_buffer, 1_000, &mut clock)
        .unwrap();
    assert_eq!(written, 10);
    assert_eq!(
        parse_startup_response(&response_buffer[..written]),
        Err(TpmError::ResponseCode(rc))
    );
    assert_eq!(
        parse_response_header(&response_buffer[..written])
            .unwrap()
            .code,
        rc
    );
}

#[test]
fn tis_stub_is_honestly_not_supported() {
    let mut tis = TisTransport::new(0xFED4_0000);
    let mut response = [0u8; 16];
    let mut clock = stepping_clock();
    assert_eq!(tis.control_address(), 0xFED4_0000);
    assert_eq!(
        tis.execute(&[], &mut response, 100, &mut clock),
        Err(TpmError::NotSupported)
    );
    assert_eq!(
        KernelError::from(TpmError::NotSupported),
        KernelError::NotSupported
    );
    assert_eq!(
        KernelError::from(TpmError::ResponseCode(1)),
        KernelError::Io
    );
}

#[test]
fn startup_and_get_capability_wire_bytes_and_parsers() {
    let startup = startup_command(TPM_SU_CLEAR);
    assert_eq!(
        startup,
        [
            0x80, 0x01, 0x00, 0x00, 0x00, 0x0C, 0x00, 0x00, 0x01, 0x44, 0x00, 0x00
        ]
    );
    let startup_response = response(TPM2_ST_NO_SESSIONS, 0, &[]);
    parse_startup_response(&startup_response).unwrap();

    let get_cap = get_capability_command(TPM_CAP_TPM_PROPERTIES, TPM_PT_MANUFACTURER, 1);
    assert_eq!(
        get_cap,
        [
            0x80, 0x01, 0x00, 0x00, 0x00, 0x16, 0x00, 0x00, 0x01, 0x7A, 0x00, 0x00, 0x00, 0x06,
            0x00, 0x00, 0x01, 0x05, 0x00, 0x00, 0x00, 0x01,
        ]
    );

    let mut payload = Vec::new();
    payload.push(0);
    payload.extend_from_slice(&TPM_CAP_TPM_PROPERTIES.to_be_bytes());
    payload.extend_from_slice(&2u32.to_be_bytes());
    payload.extend_from_slice(&TPM_PT_MANUFACTURER.to_be_bytes());
    payload.extend_from_slice(&0x4942_4D00u32.to_be_bytes());
    payload.extend_from_slice(&TPM_PT_PCR_COUNT.to_be_bytes());
    payload.extend_from_slice(&24u32.to_be_bytes());
    let bytes = response(TPM2_ST_NO_SESSIONS, 0, &payload);
    let parsed = parse_get_capability_response(&bytes).unwrap();
    assert!(!parsed.more_data);
    assert_eq!(parsed.capability, TPM_CAP_TPM_PROPERTIES);
    assert_eq!(parsed.property(TPM_PT_MANUFACTURER), Some(0x4942_4D00));
    assert_eq!(parsed.property(TPM_PT_PCR_COUNT), Some(24));
    assert_eq!(parsed.property(TPM_PT_PCR_SELECT_MIN), None);
}

#[test]
fn pcr_extend_wire_bytes_and_response_parser() {
    let digest = [0x5Au8; SHA256_DIGEST_SIZE];
    let command = pcr_extend_sha256_command(16, &digest);
    let mut expected = Vec::new();
    expected.extend_from_slice(&[0x80, 0x02, 0x00, 0x00, 0x00, 0x41, 0x00, 0x00, 0x01, 0x82]);
    expected.extend_from_slice(&16u32.to_be_bytes());
    expected.extend_from_slice(&[0x00, 0x00, 0x00, 0x09]);
    expected.extend_from_slice(&[0x40, 0x00, 0x00, 0x09]);
    expected.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00]);
    expected.extend_from_slice(&1u32.to_be_bytes());
    expected.extend_from_slice(&TPM_ALG_SHA256.to_be_bytes());
    expected.extend_from_slice(&digest);
    assert_eq!(command.len(), 65);
    assert_eq!(command.as_slice(), expected.as_slice());

    let ok = response(TPM2_ST_SESSIONS, 0, &[0, 0, 0, 0, 0, 0, 1, 0, 0]);
    parse_pcr_extend_response(&ok).unwrap();
    assert_eq!(
        parse_pcr_extend_response(&response(TPM2_ST_SESSIONS, 0, &[])),
        Err(TpmError::MalformedResponse)
    );
    assert_eq!(
        parse_pcr_extend_response(&response(TPM2_ST_SESSIONS, 0, &[0, 0, 0, 1])),
        Err(TpmError::MalformedResponse)
    );
    assert_eq!(
        parse_pcr_extend_response(&response(TPM2_ST_SESSIONS, 0, &[0, 0, 0, 1, 0, 0, 0, 0, 0])),
        Err(TpmError::MalformedResponse)
    );
    assert_eq!(
        parse_pcr_extend_response(&response(
            TPM2_ST_NO_SESSIONS,
            0,
            &[0, 0, 0, 0, 0, 0, 1, 0, 0]
        )),
        Err(TpmError::UnexpectedTag)
    );
}

#[test]
fn pcr_read_wire_bytes_and_response_parser() {
    let mut selection = PcrSelection::sha256();
    selection.set_pcr(9).unwrap();
    assert!(selection.contains(9));
    assert!(!selection.contains(8));
    assert_eq!(selection.bitmap(), &[0x00, 0x02, 0x00]);
    assert_eq!(selection.set_pcr(24), Err(TpmError::InvalidArgument));
    assert_eq!(
        PcrSelection::from_bitmap(TPM_ALG_SHA256, &[]),
        Err(TpmError::InvalidArgument)
    );

    let command = pcr_read_command(&selection);
    assert_eq!(
        command,
        vec![
            0x80, 0x01, 0x00, 0x00, 0x00, 0x14, 0x00, 0x00, 0x01, 0x7E, 0x00, 0x00, 0x00, 0x01,
            0x00, 0x0B, 0x03, 0x00, 0x02, 0x00,
        ]
    );

    let digest = [0x77u8; SHA256_DIGEST_SIZE];
    let bytes = pcr_read_response(7, &[0x00, 0x02, 0x00], &digest);
    let parsed = parse_pcr_read_response(&bytes).unwrap();
    assert_eq!(parsed.update_counter, 7);
    assert_eq!(parsed.selections, vec![selection]);
    assert_eq!(parsed.digests.len(), 1);
    assert_eq!(parsed.digests[0].as_bytes(), digest);
    assert_eq!(TpmDigest::from_bytes(&[]), Err(TpmError::InvalidArgument));
}

#[test]
fn rejects_malformed_responses_without_panicking() {
    assert_eq!(
        parse_response_header(&[0x80, 0x01]),
        Err(TpmError::MalformedResponse)
    );
    let wrong_tag = response(0x1234, 0, &[]);
    assert_eq!(
        parse_response_header(&wrong_tag),
        Err(TpmError::UnexpectedTag)
    );

    let mut short_size = response(TPM2_ST_NO_SESSIONS, 0, &[]);
    short_size[5] = 0x09;
    assert_eq!(
        parse_response_header(&short_size),
        Err(TpmError::ResponseSizeInvalid)
    );

    let mut long_size = response(TPM2_ST_NO_SESSIONS, 0, &[]);
    long_size[3] = 0x01;
    assert_eq!(
        parse_response_header(&long_size),
        Err(TpmError::ResponseSizeInvalid)
    );

    let rc = 0x0000_0014;
    assert_eq!(
        parse_get_capability_response(&response(TPM2_ST_NO_SESSIONS, rc, &[])),
        Err(TpmError::ResponseCode(rc))
    );
    assert_eq!(
        parse_pcr_read_response(&response(TPM2_ST_NO_SESSIONS, rc, &[])),
        Err(TpmError::ResponseCode(rc))
    );

    let mut wrong_capability = Vec::new();
    wrong_capability.push(0);
    wrong_capability.extend_from_slice(&0u32.to_be_bytes());
    wrong_capability.extend_from_slice(&0u32.to_be_bytes());
    let bytes = response(TPM2_ST_NO_SESSIONS, 0, &wrong_capability);
    assert_eq!(
        parse_get_capability_response(&bytes),
        Err(TpmError::MalformedResponse)
    );

    let mut truncated = pcr_read_response(1, &[0, 2, 0], &[0x11; 32]);
    let last = truncated.pop().unwrap();
    assert_eq!(last, 0x11);
    let declared = truncated.len() as u32;
    truncated[2..6].copy_from_slice(&declared.to_be_bytes());
    assert_eq!(
        parse_pcr_read_response(&truncated),
        Err(TpmError::MalformedResponse)
    );
}
