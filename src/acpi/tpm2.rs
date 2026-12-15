//! TPM2 ACPI table parsing.
//!
//! The TPM2 table (ACPI 6.x, TCG PC Client Platform TPM Profile) tells the OS
//! where the TPM control area lives and which start method the platform uses.
//! Revision 4 adds the firmware event log trailer: method parameters, minimum
//! log length and log area address.
//!
//! This parser validates the common ACPI header, the minimum table size, the
//! control address and the revision-4 trailer length. It reports unknown start
//! methods and platform classes verbatim instead of guessing a transport.

use alloc::format;
use alloc::string::String;

use kernel_core::{KernelError, KernelResult};

use super::{TABLE_HEADER_SIZE, TableHeader, read_u16, read_u32, read_u64};

/// TPM2 table signature.
pub const TPM2_SIGNATURE: [u8; 4] = *b"TPM2";
/// Minimum table size: header plus platform class, control address and start method.
pub const TPM2_MIN_SIZE: usize = TABLE_HEADER_SIZE + 16;
/// Table revision that adds the event log trailer.
pub const TPM2_REVISION_LOG_AREA: u8 = 4;
/// Size of the revision-4 trailer (method parameters, log length, log address).
pub const TPM2_TRAILER_SIZE: usize = 24;
/// Minimum size of a revision-4 table including the event log trailer.
pub const TPM2_REV4_SIZE: usize = TPM2_MIN_SIZE + TPM2_TRAILER_SIZE;
/// Largest TPM2 table image accepted by the parser.
pub const TPM2_MAX_SIZE: usize = 4096;
/// Size of the revision-4 `method_parameters` array.
pub const TPM2_METHOD_PARAMETERS_SIZE: usize = 12;

/// Offset of `platform_class`.
pub const TPM2_PLATFORM_CLASS_OFFSET: usize = TABLE_HEADER_SIZE;
/// Offset of the reserved halfword.
pub const TPM2_RESERVED_OFFSET: usize = TABLE_HEADER_SIZE + 2;
/// Offset of `control_address`.
pub const TPM2_CONTROL_ADDRESS_OFFSET: usize = TABLE_HEADER_SIZE + 4;
/// Offset of `start_method`.
pub const TPM2_START_METHOD_OFFSET: usize = TABLE_HEADER_SIZE + 12;
/// Offset of `method_parameters[12]`.
pub const TPM2_METHOD_PARAMETERS_OFFSET: usize = TABLE_HEADER_SIZE + 16;
/// Offset of `minimum_log_length`.
pub const TPM2_MIN_LOG_LENGTH_OFFSET: usize = TPM2_METHOD_PARAMETERS_OFFSET + 12;
/// Offset of `log_area_address`.
pub const TPM2_LOG_AREA_ADDRESS_OFFSET: usize = TPM2_MIN_LOG_LENGTH_OFFSET + 4;

/// Platform class: client platform.
pub const TPM2_PLATFORM_CLASS_CLIENT: u16 = 0;
/// Platform class: server platform.
pub const TPM2_PLATFORM_CLASS_SERVER: u16 = 1;

/// Start method: ACPI start method.
pub const TPM2_START_METHOD_ACPI: u32 = 2;
/// Start method: memory mapped (TIS/FIFO).
pub const TPM2_START_METHOD_TIS: u32 = 6;
/// Start method: command response buffer (CRB) polling.
pub const TPM2_START_METHOD_CRB: u32 = 7;
/// Start method: CRB with ACPI start method.
pub const TPM2_START_METHOD_CRB_ACPI: u32 = 8;
/// Start method: ARM SMC.
pub const TPM2_START_METHOD_ARM_SMC: u32 = 11;
/// Start method: Pluton.
pub const TPM2_START_METHOD_PLUTON: u32 = 13;
/// Start method: CRB with ARM FF-A.
pub const TPM2_START_METHOD_CRB_FFA: u32 = 15;

/// Event log area advertised by a revision-4 TPM2 table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tpm2LogArea {
    pub address: u64,
    pub minimum_length: u32,
}

/// Decoded TPM2 ACPI table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tpm2 {
    pub header: TableHeader,
    pub platform_class: u16,
    pub control_address: u64,
    pub start_method: u32,
    /// Revision-4 method parameters; zero when the table has no trailer.
    pub method_parameters: [u8; TPM2_METHOD_PARAMETERS_SIZE],
    /// Revision-4 minimum event log length; zero when absent.
    pub minimum_log_length: u32,
    /// Revision-4 event log physical address; zero when absent.
    pub log_area_address: u64,
}

impl Tpm2 {
    /// Parse and validate a TPM2 table image.
    ///
    /// The common header (signature, length and checksum) is validated by
    /// [`TableHeader::parse`]. A zero or misaligned control address is
    /// rejected. Revisions before 4 ignore any trailer; revision 4 and later
    /// must carry the complete 24-byte trailer.
    pub fn parse(bytes: &[u8]) -> KernelResult<Self> {
        let header = TableHeader::parse(bytes)?;
        if !header.has_signature(&TPM2_SIGNATURE) {
            return Err(KernelError::Corrupted);
        }

        let length = header.length as usize;
        if !(TPM2_MIN_SIZE..=TPM2_MAX_SIZE).contains(&length) {
            return Err(KernelError::Corrupted);
        }
        let table = bytes.get(..length).ok_or(KernelError::Corrupted)?;

        let platform_class = read_u16(table, TPM2_PLATFORM_CLASS_OFFSET)?;
        let _reserved = read_u16(table, TPM2_RESERVED_OFFSET)?;
        let control_address = read_u64(table, TPM2_CONTROL_ADDRESS_OFFSET)?;
        if control_address == 0 || !control_address.is_multiple_of(4) {
            return Err(KernelError::Corrupted);
        }
        let start_method = read_u32(table, TPM2_START_METHOD_OFFSET)?;

        let mut method_parameters = [0u8; TPM2_METHOD_PARAMETERS_SIZE];
        let mut minimum_log_length = 0u32;
        let mut log_area_address = 0u64;
        if header.revision >= TPM2_REVISION_LOG_AREA {
            if length < TPM2_REV4_SIZE {
                return Err(KernelError::Corrupted);
            }
            let parameters = table
                .get(TPM2_METHOD_PARAMETERS_OFFSET..TPM2_MIN_LOG_LENGTH_OFFSET)
                .ok_or(KernelError::Corrupted)?;
            method_parameters.copy_from_slice(parameters);
            minimum_log_length = read_u32(table, TPM2_MIN_LOG_LENGTH_OFFSET)?;
            log_area_address = read_u64(table, TPM2_LOG_AREA_ADDRESS_OFFSET)?;
        }

        Ok(Self {
            header,
            platform_class,
            control_address,
            start_method,
            method_parameters,
            minimum_log_length,
            log_area_address,
        })
    }

    /// Table revision from the common ACPI header.
    pub const fn revision(&self) -> u8 {
        self.header.revision
    }

    /// True when the start method uses the CRB interface.
    ///
    /// Start methods 7, 8 and 15 select CRB; this crate only implements the
    /// polling CRB path (start method 7).
    pub const fn is_crb(&self) -> bool {
        matches!(
            self.start_method,
            TPM2_START_METHOD_CRB | TPM2_START_METHOD_CRB_ACPI | TPM2_START_METHOD_CRB_FFA
        )
    }

    /// True when the start method is the polling CRB path implemented here.
    pub const fn is_crb_polling(&self) -> bool {
        self.start_method == TPM2_START_METHOD_CRB
    }

    /// Human-readable name for known start methods, or `None` when unknown.
    pub const fn start_method_name(&self) -> Option<&'static str> {
        match self.start_method {
            TPM2_START_METHOD_ACPI => Some("acpi-start"),
            TPM2_START_METHOD_TIS => Some("memory-mapped-tis"),
            TPM2_START_METHOD_CRB => Some("crb"),
            TPM2_START_METHOD_CRB_ACPI => Some("crb-acpi-start"),
            TPM2_START_METHOD_ARM_SMC => Some("arm-smc"),
            TPM2_START_METHOD_PLUTON => Some("pluton"),
            TPM2_START_METHOD_CRB_FFA => Some("crb-arm-ffa"),
            _ => None,
        }
    }

    /// Event log area advertised by the revision-4 trailer, when present.
    pub const fn log_area(&self) -> Option<Tpm2LogArea> {
        if self.log_area_address == 0 && self.minimum_log_length == 0 {
            None
        } else {
            Some(Tpm2LogArea {
                address: self.log_area_address,
                minimum_length: self.minimum_log_length,
            })
        }
    }

    /// Stable one-line summary for the kernel boot log.
    pub fn summary_line(&self) -> String {
        format!(
            "acpi tpm2 rev={} crb=0x{:x} sm={} log=0x{:x} len={}",
            self.header.revision,
            self.control_address,
            self.start_method,
            self.log_area_address,
            self.minimum_log_length
        )
    }
}

#[cfg(test)]
#[path = "tpm2_tests.rs"]
mod tests;
