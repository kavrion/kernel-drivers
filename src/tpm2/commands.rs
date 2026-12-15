//! TPM 2.0 command builders and response parsers.
//!
//! TPM2 wire structures use big-endian integers. The builders cover the
//! minimum boot-time set: `TPM2_Startup`, `TPM2_GetCapability`,
//! `TPM2_PCR_Read` and `TPM2_PCR_Extend` with SHA-256 and a password session.
//! Every parser validates tags, declared lengths, bounds and the response code
//! before exposing typed values.

use alloc::vec;
use alloc::vec::Vec;

use super::transport::{TpmError, TpmResult};

/// Size of the common TPM2 command/response header.
pub const TPM2_HEADER_SIZE: usize = 10;
/// Command/response tag: no sessions.
pub const TPM2_ST_NO_SESSIONS: u16 = 0x8001;
/// Command/response tag: sessions present.
pub const TPM2_ST_SESSIONS: u16 = 0x8002;
/// `TPM2_Startup` command code.
pub const TPM_CC_STARTUP: u32 = 0x0000_0144;
/// `TPM2_GetCapability` command code.
pub const TPM_CC_GET_CAPABILITY: u32 = 0x0000_017A;
/// `TPM2_PCR_Read` command code.
pub const TPM_CC_PCR_READ: u32 = 0x0000_017E;
/// `TPM2_PCR_Extend` command code.
pub const TPM_CC_PCR_EXTEND: u32 = 0x0000_0182;
/// SHA-256 algorithm identifier.
pub const TPM_ALG_SHA256: u16 = 0x000B;
/// Capability selector for TPM properties.
pub const TPM_CAP_TPM_PROPERTIES: u32 = 0x0000_0006;
/// Property: vendor manufacturer identifier.
pub const TPM_PT_MANUFACTURER: u32 = 0x0000_0105;
/// Property: number of implemented PCRs.
pub const TPM_PT_PCR_COUNT: u32 = 0x0000_0112;
/// Property: minimum PCR selection size in bytes.
pub const TPM_PT_PCR_SELECT_MIN: u32 = 0x0000_0113;
/// Password authorization session handle (`TPM_RS_PW`).
pub const TPM_RS_PW: u32 = 0x4000_0009;
/// Startup type: clear state.
pub const TPM_SU_CLEAR: u16 = 0x0000;
/// Startup type: restore state.
pub const TPM_SU_STATE: u16 = 0x0001;
/// SHA-256 digest length.
pub const SHA256_DIGEST_SIZE: usize = 32;
/// Maximum `TPM2B_DIGEST` length accepted by the parsers.
pub const MAX_DIGEST_SIZE: usize = 64;
/// Maximum PCR selection bitmap width handled by [`PcrSelection`].
pub const MAX_PCR_SELECTION_BYTES: usize = 4;
/// Default PCR selection bitmap width (24 PCRs).
pub const DEFAULT_PCR_SELECTION_BYTES: u8 = 3;
/// Upper bound on selections in one `TPML_PCR_SELECTION`.
pub const MAX_PCR_SELECTIONS: usize = 16;
/// Upper bound on digests in one `TPML_DIGEST`.
pub const MAX_PCR_DIGESTS: usize = 16;
/// Upper bound on properties in one `TPML_TAGGED_TPM_PROPERTY`.
pub const MAX_CAPABILITY_PROPERTIES: usize = 64;
/// Upper bound on response authorization sessions parsed.
pub const MAX_AUTH_SESSIONS: usize = 8;

const PASSWORD_SESSION_SIZE: usize = 9;
const PCR_EXTEND_COMMAND_SIZE: usize =
    TPM2_HEADER_SIZE + 4 + PASSWORD_SESSION_SIZE + 4 + 4 + 2 + SHA256_DIGEST_SIZE;
const GET_CAPABILITY_COMMAND_SIZE: usize = TPM2_HEADER_SIZE + 12;
const STARTUP_COMMAND_SIZE: usize = TPM2_HEADER_SIZE + 2;

/// PCR selection bitmap for one hash bank.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcrSelection {
    hash_alg: u16,
    bitmap: [u8; MAX_PCR_SELECTION_BYTES],
    size: u8,
}

impl PcrSelection {
    /// Empty selection for `hash_alg` with the default 3-byte bitmap.
    pub const fn new(hash_alg: u16) -> Self {
        Self {
            hash_alg,
            bitmap: [0; MAX_PCR_SELECTION_BYTES],
            size: DEFAULT_PCR_SELECTION_BYTES,
        }
    }

    /// Empty SHA-256 selection.
    pub const fn sha256() -> Self {
        Self::new(TPM_ALG_SHA256)
    }

    /// Build a selection from a bitmap of 1 to 4 bytes.
    pub fn from_bitmap(hash_alg: u16, bitmap: &[u8]) -> TpmResult<Self> {
        if bitmap.is_empty() || bitmap.len() > MAX_PCR_SELECTION_BYTES {
            return Err(TpmError::InvalidArgument);
        }
        let mut bytes = [0u8; MAX_PCR_SELECTION_BYTES];
        bytes[..bitmap.len()].copy_from_slice(bitmap);
        Ok(Self {
            hash_alg,
            bitmap: bytes,
            size: bitmap.len() as u8,
        })
    }

    pub const fn hash_alg(&self) -> u16 {
        self.hash_alg
    }

    pub fn bitmap(&self) -> &[u8] {
        &self.bitmap[..usize::from(self.size)]
    }

    pub const fn size(&self) -> u8 {
        self.size
    }

    /// Set the bit for PCR `pcr`, or fail when it does not fit the bitmap.
    pub fn set_pcr(&mut self, pcr: u32) -> TpmResult<()> {
        let index = usize::try_from(pcr / 8).map_err(|_| TpmError::InvalidArgument)?;
        if index >= usize::from(self.size) {
            return Err(TpmError::InvalidArgument);
        }
        self.bitmap[index] |= 1u8 << (pcr % 8);
        Ok(())
    }

    /// True when the bit for PCR `pcr` is set.
    pub fn contains(&self, pcr: u32) -> bool {
        let Ok(index) = usize::try_from(pcr / 8) else {
            return false;
        };
        index < usize::from(self.size) && self.bitmap[index] & (1u8 << (pcr % 8)) != 0
    }
}

impl Default for PcrSelection {
    fn default() -> Self {
        Self::sha256()
    }
}

/// Bounded digest returned by `TPM2_PCR_Read`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TpmDigest {
    bytes: [u8; MAX_DIGEST_SIZE],
    len: u8,
}

impl TpmDigest {
    /// Copy a non-empty digest of at most [`MAX_DIGEST_SIZE`] bytes.
    pub fn from_bytes(bytes: &[u8]) -> TpmResult<Self> {
        if bytes.is_empty() || bytes.len() > MAX_DIGEST_SIZE {
            return Err(TpmError::InvalidArgument);
        }
        let mut copy = [0u8; MAX_DIGEST_SIZE];
        copy[..bytes.len()].copy_from_slice(bytes);
        Ok(Self {
            bytes: copy,
            len: bytes.len() as u8,
        })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }

    pub const fn len(&self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// One `TPMS_TAGGED_PROPERTY` entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TpmProperty {
    pub property: u32,
    pub value: u32,
}

/// Parsed `TPM2_GetCapability` response for `TPM_CAP_TPM_PROPERTIES`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TpmCapabilityResponse {
    pub more_data: bool,
    pub capability: u32,
    pub properties: Vec<TpmProperty>,
}

impl TpmCapabilityResponse {
    /// Value of `property`, when present.
    pub fn property(&self, property: u32) -> Option<u32> {
        self.properties
            .iter()
            .find(|entry| entry.property == property)
            .map(|entry| entry.value)
    }
}

/// Parsed `TPM2_PCR_Read` response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TpmPcrReadResponse {
    pub update_counter: u32,
    pub selections: Vec<PcrSelection>,
    pub digests: Vec<TpmDigest>,
}

/// Decoded TPM2 response header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TpmResponseHeader {
    pub tag: u16,
    pub size: usize,
    pub code: u32,
}

/// Build a `TPM2_Startup` request (no sessions).
pub fn startup_command(startup_type: u16) -> [u8; STARTUP_COMMAND_SIZE] {
    let mut out = [0u8; STARTUP_COMMAND_SIZE];
    encode_header(&mut out, TPM2_ST_NO_SESSIONS, TPM_CC_STARTUP);
    out[10..12].copy_from_slice(&startup_type.to_be_bytes());
    out
}

/// Build a `TPM2_GetCapability` request (no sessions).
pub fn get_capability_command(
    capability: u32,
    property: u32,
    property_count: u32,
) -> [u8; GET_CAPABILITY_COMMAND_SIZE] {
    let mut out = [0u8; GET_CAPABILITY_COMMAND_SIZE];
    encode_header(&mut out, TPM2_ST_NO_SESSIONS, TPM_CC_GET_CAPABILITY);
    out[10..14].copy_from_slice(&capability.to_be_bytes());
    out[14..18].copy_from_slice(&property.to_be_bytes());
    out[18..22].copy_from_slice(&property_count.to_be_bytes());
    out
}

/// Build a `TPM2_PCR_Read` request for one PCR selection (no sessions).
pub fn pcr_read_command(selection: &PcrSelection) -> Vec<u8> {
    let bitmap = selection.bitmap();
    let len = TPM2_HEADER_SIZE + 4 + 2 + 1 + bitmap.len();
    let mut out = vec![0u8; len];
    encode_header(&mut out, TPM2_ST_NO_SESSIONS, TPM_CC_PCR_READ);
    out[10..14].copy_from_slice(&1u32.to_be_bytes());
    out[14..16].copy_from_slice(&selection.hash_alg.to_be_bytes());
    out[16] = selection.size;
    out[17..].copy_from_slice(bitmap);
    out
}

/// Build a `TPM2_PCR_Extend` request with SHA-256 and an empty password session.
pub fn pcr_extend_sha256_command(
    pcr_handle: u32,
    digest: &[u8; SHA256_DIGEST_SIZE],
) -> [u8; PCR_EXTEND_COMMAND_SIZE] {
    let mut out = [0u8; PCR_EXTEND_COMMAND_SIZE];
    encode_header(&mut out, TPM2_ST_SESSIONS, TPM_CC_PCR_EXTEND);
    // TPM2 commands carry the handle area between the header and the
    // authorization size; PCR_Extend's pcrHandle must precede authSize.
    out[10..14].copy_from_slice(&pcr_handle.to_be_bytes());
    out[14..18].copy_from_slice(&(PASSWORD_SESSION_SIZE as u32).to_be_bytes());
    out[18..22].copy_from_slice(&TPM_RS_PW.to_be_bytes());
    out[22..24].copy_from_slice(&0u16.to_be_bytes());
    out[24] = 0;
    out[25..27].copy_from_slice(&0u16.to_be_bytes());
    out[27..31].copy_from_slice(&1u32.to_be_bytes());
    out[31..33].copy_from_slice(&TPM_ALG_SHA256.to_be_bytes());
    out[33..65].copy_from_slice(digest);
    out
}

/// Parse a TPM2 response header and validate its declared size and tag.
pub fn parse_response_header(response: &[u8]) -> TpmResult<TpmResponseHeader> {
    if response.len() < TPM2_HEADER_SIZE {
        return Err(TpmError::MalformedResponse);
    }
    let tag = u16::from_be_bytes([response[0], response[1]]);
    if tag != TPM2_ST_NO_SESSIONS && tag != TPM2_ST_SESSIONS {
        return Err(TpmError::UnexpectedTag);
    }
    let size = usize::try_from(u32::from_be_bytes([
        response[2],
        response[3],
        response[4],
        response[5],
    ]))
    .map_err(|_| TpmError::ResponseSizeInvalid)?;
    if size < TPM2_HEADER_SIZE || size > response.len() {
        return Err(TpmError::ResponseSizeInvalid);
    }
    let code = u32::from_be_bytes([response[6], response[7], response[8], response[9]]);
    Ok(TpmResponseHeader { tag, size, code })
}

fn response_payload(response: &[u8], expected_tag: u16) -> TpmResult<&[u8]> {
    let header = parse_response_header(response)?;
    if header.code != 0 {
        return Err(TpmError::ResponseCode(header.code));
    }
    if header.tag != expected_tag {
        return Err(TpmError::UnexpectedTag);
    }
    response
        .get(TPM2_HEADER_SIZE..header.size)
        .ok_or(TpmError::MalformedResponse)
}

/// Validate a `TPM2_Startup` response (empty payload, no sessions).
pub fn parse_startup_response(response: &[u8]) -> TpmResult<()> {
    let payload = response_payload(response, TPM2_ST_NO_SESSIONS)?;
    if payload.is_empty() {
        Ok(())
    } else {
        Err(TpmError::MalformedResponse)
    }
}

/// Parse a `TPM2_GetCapability` response for TPM properties.
pub fn parse_get_capability_response(response: &[u8]) -> TpmResult<TpmCapabilityResponse> {
    let payload = response_payload(response, TPM2_ST_NO_SESSIONS)?;
    let mut reader = Reader::new(payload);
    let more = reader.u8()?;
    if more > 1 {
        return Err(TpmError::MalformedResponse);
    }
    let capability = reader.u32()?;
    if capability != TPM_CAP_TPM_PROPERTIES {
        return Err(TpmError::MalformedResponse);
    }
    let count = count_u32(reader.u32()?, MAX_CAPABILITY_PROPERTIES)?;
    let expected = count.checked_mul(8).ok_or(TpmError::MalformedResponse)?;
    if reader.remaining() != expected {
        return Err(TpmError::MalformedResponse);
    }
    let mut properties = Vec::with_capacity(count);
    for _ in 0..count {
        let property = reader.u32()?;
        let value = reader.u32()?;
        properties.push(TpmProperty { property, value });
    }
    Ok(TpmCapabilityResponse {
        more_data: more != 0,
        capability,
        properties,
    })
}

/// Parse a `TPM2_PCR_Read` response.
pub fn parse_pcr_read_response(response: &[u8]) -> TpmResult<TpmPcrReadResponse> {
    let payload = response_payload(response, TPM2_ST_NO_SESSIONS)?;
    let mut reader = Reader::new(payload);
    let update_counter = reader.u32()?;
    let selection_count = count_u32(reader.u32()?, MAX_PCR_SELECTIONS)?;
    let mut selections = Vec::with_capacity(selection_count);
    for _ in 0..selection_count {
        let hash_alg = reader.u16()?;
        let size = usize::from(reader.u8()?);
        if size == 0 || size > MAX_PCR_SELECTION_BYTES {
            return Err(TpmError::MalformedResponse);
        }
        let bitmap = reader.bytes(size)?;
        let selection =
            PcrSelection::from_bitmap(hash_alg, bitmap).map_err(|_| TpmError::MalformedResponse)?;
        selections.push(selection);
    }
    let digest_count = count_u32(reader.u32()?, MAX_PCR_DIGESTS)?;
    let mut digests = Vec::with_capacity(digest_count);
    for _ in 0..digest_count {
        let size = usize::from(reader.u16()?);
        if size == 0 || size > MAX_DIGEST_SIZE {
            return Err(TpmError::MalformedResponse);
        }
        let bytes = reader.bytes(size)?;
        digests.push(TpmDigest::from_bytes(bytes).map_err(|_| TpmError::MalformedResponse)?);
    }
    if reader.remaining() != 0 {
        return Err(TpmError::MalformedResponse);
    }
    Ok(TpmPcrReadResponse {
        update_counter,
        selections,
        digests,
    })
}

/// Validate a `TPM2_PCR_Extend` response (sessions, empty parameters).
///
/// Session responses start with a 4-byte parameter-size field before the
/// (empty) parameter area and the trailing authorization area.
pub fn parse_pcr_extend_response(response: &[u8]) -> TpmResult<()> {
    let payload = response_payload(response, TPM2_ST_SESSIONS)?;
    let mut reader = Reader::new(payload);
    let parameter_size = reader.u32()?;
    if parameter_size != 0 {
        return Err(TpmError::MalformedResponse);
    }
    let auth_area = payload.get(4..).ok_or(TpmError::MalformedResponse)?;
    validate_auth_response_area(auth_area)
}

fn validate_auth_response_area(data: &[u8]) -> TpmResult<()> {
    let mut reader = Reader::new(data);
    let mut sessions = 0usize;
    while reader.remaining() > 0 {
        let nonce_size = usize::from(reader.u16()?);
        let _nonce = reader.bytes(nonce_size)?;
        let _attributes = reader.u8()?;
        let hmac_size = usize::from(reader.u16()?);
        let _hmac = reader.bytes(hmac_size)?;
        sessions += 1;
        if sessions > MAX_AUTH_SESSIONS {
            return Err(TpmError::MalformedResponse);
        }
    }
    if sessions == 0 {
        return Err(TpmError::MalformedResponse);
    }
    Ok(())
}

fn encode_header(out: &mut [u8], tag: u16, command_code: u32) {
    let size = out.len() as u32;
    out[0..2].copy_from_slice(&tag.to_be_bytes());
    out[2..6].copy_from_slice(&size.to_be_bytes());
    out[6..10].copy_from_slice(&command_code.to_be_bytes());
}

fn count_u32(value: u32, max: usize) -> TpmResult<usize> {
    let count = usize::try_from(value).map_err(|_| TpmError::MalformedResponse)?;
    if count > max {
        return Err(TpmError::MalformedResponse);
    }
    Ok(count)
}

struct Reader<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, offset: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.offset)
    }

    fn bytes(&mut self, len: usize) -> TpmResult<&'a [u8]> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or(TpmError::MalformedResponse)?;
        let slice = self
            .data
            .get(self.offset..end)
            .ok_or(TpmError::MalformedResponse)?;
        self.offset = end;
        Ok(slice)
    }

    fn u8(&mut self) -> TpmResult<u8> {
        let bytes = self.bytes(1)?;
        bytes.first().copied().ok_or(TpmError::MalformedResponse)
    }

    fn u16(&mut self) -> TpmResult<u16> {
        let mut word = [0u8; 2];
        word.copy_from_slice(self.bytes(2)?);
        Ok(u16::from_be_bytes(word))
    }

    fn u32(&mut self) -> TpmResult<u32> {
        let mut word = [0u8; 4];
        word.copy_from_slice(self.bytes(4)?);
        Ok(u32::from_be_bytes(word))
    }
}
