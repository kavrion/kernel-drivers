//! TPM 2.0 foundation: CRB polling transport and TPM2 command codecs.
//!
//! This module is deliberately hardware-agnostic and `unsafe`-free. It splits
//! into:
//! - [`transport`]: the 4 KiB MMIO access trait, typed [`TpmError`] and the
//!   deferred TIS stub;
//! - [`crb`]: the CRB register layout and deadline-bounded polling state
//!   machine;
//! - [`commands`]: big-endian TPM2 command builders and response parsers for
//!   Startup, GetCapability, PCR_Read and SHA-256 PCR_Extend.
//!
//! It does not perform PCI/ACPI discovery, map memory, mutate boot state or
//! expose `/dev/tpm0` I/O. The kernel crate wires discovery, the TCB MMIO
//! adapter, measurement policy and device nodes in the next integration wave.

pub mod commands;
pub mod crb;
pub mod transport;

pub use commands::{
    MAX_DIGEST_SIZE, PcrSelection, SHA256_DIGEST_SIZE, TPM_ALG_SHA256, TPM_CAP_TPM_PROPERTIES,
    TPM_CC_GET_CAPABILITY, TPM_CC_PCR_EXTEND, TPM_CC_PCR_READ, TPM_CC_STARTUP, TPM_PT_MANUFACTURER,
    TPM_PT_PCR_COUNT, TPM_PT_PCR_SELECT_MIN, TPM_RS_PW, TPM_SU_CLEAR, TPM_SU_STATE,
    TPM2_HEADER_SIZE, TPM2_ST_NO_SESSIONS, TPM2_ST_SESSIONS, TpmCapabilityResponse, TpmDigest,
    TpmPcrReadResponse, TpmProperty, TpmResponseHeader, get_capability_command,
    parse_get_capability_response, parse_pcr_extend_response, parse_pcr_read_response,
    parse_response_header, parse_startup_response, pcr_extend_sha256_command, pcr_read_command,
    startup_command,
};
pub use crb::{
    CRB_CANCEL_INVOKE, CRB_CONTROL_OFFSET, CRB_CTRL_CANCEL, CRB_CTRL_CMD_HADDR, CRB_CTRL_CMD_LADDR,
    CRB_CTRL_CMD_SIZE, CRB_CTRL_INT_ENABLE, CRB_CTRL_INT_STS, CRB_CTRL_REQ, CRB_CTRL_REQ_CMD_READY,
    CRB_CTRL_REQ_GO_IDLE, CRB_CTRL_RSP_ADDR_HI, CRB_CTRL_RSP_ADDR_LO, CRB_CTRL_RSP_SIZE,
    CRB_CTRL_START, CRB_CTRL_START_INVOKE, CRB_CTRL_STS, CRB_CTRL_STS_ERROR, CRB_CTRL_STS_TPM_IDLE,
    CRB_DATA_BUFFER_OFFSET, CRB_DEFAULT_MAX_POLLS, CRB_INTF_ID, CRB_INTF_ID2, CRB_LOC_CTRL,
    CRB_LOC_CTRL_RELINQUISH, CRB_LOC_CTRL_REQUEST_ACCESS, CRB_LOC_STATE,
    CRB_LOC_STATE_LOC_ASSIGNED, CRB_LOC_STATE_TPM_REG_VALID_STS, CRB_LOC_STS, CRB_LOC_STS_GRANTED,
    CrbDriver, CrbLayout,
};
pub use transport::{MMIO_WINDOW_SIZE, TisTransport, TpmError, TpmResult, TpmTransport};

#[cfg(test)]
mod tests;
