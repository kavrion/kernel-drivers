//! Firmware blob request protocol, search paths and uevent plumbing.
//!
//! Drivers ask for firmware by a relative name (for example
//! `iwlwifi-cc-a0-72.ucode`). [`FirmwareLoader`] tracks bounded request state
//! (idle, requested, loading, done/failed), produces the NUL-separated kernel
//! uevent message (`ACTION`, `SUBSYSTEM=firmware`, `FIRMWARE=...`,
//! `MODALIAS=...`) and exposes the sysfs fallback paths
//! (`/sys/class/firmware/<name>/loading` and `data`). [`candidate_paths`]
//! returns the Linux-compatible search order under `/lib/firmware`, including
//! `updates/` and the kernel release subdirectory.
//!
//! File-system access is abstracted by [`FirmwareSource`]: the kernel adapter
//! reads through VFS (plus the initramfs `/lib/firmware` copy) and host tests
//! supply an in-memory map. No Wi-Fi/Bluetooth radio protocol is implemented
//! here; this module is the shared foundation those drivers need.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use kernel_core::KernelError;

/// Maximum firmware name length accepted from a driver.
pub const MAX_FIRMWARE_NAME: usize = 128;
/// Maximum size of one firmware blob kept in memory.
pub const MAX_FIRMWARE_BYTES: usize = 8 * 1024 * 1024;
/// Maximum number of concurrent requests tracked.
pub const MAX_FIRMWARE_REQUESTS: usize = 16;
/// Maximum number of search-path candidates returned.
pub const MAX_FIRMWARE_PATHS: usize = 8;
/// Default timeout for a userspace/sysfs fallback request in milliseconds.
pub const DEFAULT_FIRMWARE_TIMEOUT_MS: u32 = 60_000;
/// Base firmware directory.
pub const FIRMWARE_ROOT: &str = "/lib/firmware";

/// Firmware request errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirmwareError {
    /// Name is empty, absolute, too long or contains `..`/control bytes.
    InvalidName,
    /// Blob exceeds [`MAX_FIRMWARE_BYTES`].
    TooLarge,
    /// No candidate path exists in the source.
    NotFound,
    /// Userspace did not provide the blob before the deadline.
    Timeout,
    /// Request was cancelled.
    Cancelled,
    /// The source returned an I/O error.
    Io,
    /// Request table is full or memory is exhausted.
    NoMemory,
}

impl From<FirmwareError> for KernelError {
    fn from(error: FirmwareError) -> Self {
        match error {
            FirmwareError::InvalidName => KernelError::InvalidArgument,
            FirmwareError::TooLarge => KernelError::InvalidArgument,
            FirmwareError::NotFound => KernelError::NotFound,
            FirmwareError::Timeout => KernelError::Timeout,
            FirmwareError::Cancelled => KernelError::Interrupted,
            FirmwareError::Io => KernelError::Io,
            FirmwareError::NoMemory => KernelError::NoMemory,
        }
    }
}

impl fmt::Display for FirmwareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::InvalidName => "invalid firmware name",
            Self::TooLarge => "firmware blob too large",
            Self::NotFound => "firmware not found",
            Self::Timeout => "firmware request timed out",
            Self::Cancelled => "firmware request cancelled",
            Self::Io => "firmware source I/O error",
            Self::NoMemory => "firmware request table full",
        };
        f.write_str(text)
    }
}

/// Validate a relative firmware name.
///
/// Rejects empty names, absolute paths, `..` components, duplicate slashes,
/// backslashes, NUL and control bytes, and names longer than
/// [`MAX_FIRMWARE_NAME`].
pub fn validate_name(name: &str) -> Result<(), FirmwareError> {
    if name.is_empty() || name.len() > MAX_FIRMWARE_NAME {
        return Err(FirmwareError::InvalidName);
    }
    if name.starts_with('/') || name.ends_with('/') {
        return Err(FirmwareError::InvalidName);
    }
    for byte in name.bytes() {
        if byte == 0 || byte < 0x20 || byte == 0x7f || byte == b'\\' {
            return Err(FirmwareError::InvalidName);
        }
    }
    for part in name.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(FirmwareError::InvalidName);
        }
    }
    Ok(())
}

/// Build the Linux-compatible firmware search paths for `name`.
///
/// Order: `updates/<release>/`, `updates/`, `<release>/`, root. Returns the
/// number of paths written into `out`.
pub fn candidate_paths(
    name: &str,
    release: &str,
    out: &mut [String; MAX_FIRMWARE_PATHS],
) -> Result<usize, FirmwareError> {
    validate_name(name)?;
    if release.bytes().any(|b| b == b'/' || b == 0 || b < 0x20) {
        return Err(FirmwareError::InvalidName);
    }
    let mut count = 0usize;
    if !release.is_empty() {
        out[count] = alloc::format!("{FIRMWARE_ROOT}/updates/{release}/{name}");
        count += 1;
    }
    out[count] = alloc::format!("{FIRMWARE_ROOT}/updates/{name}");
    count += 1;
    if !release.is_empty() {
        out[count] = alloc::format!("{FIRMWARE_ROOT}/{release}/{name}");
        count += 1;
    }
    out[count] = alloc::format!("{FIRMWARE_ROOT}/{name}");
    count += 1;
    Ok(count)
}

/// Build the NUL-separated uevent environment for a firmware request.
///
/// Format matches the kernel kobject uevent stream:
/// `ACTION=add\0SUBSYSTEM=firmware\0FIRMWARE=<name>\0[MODALIAS=<alias>\0]`.
pub fn uevent_message(name: &str, modalias: Option<&str>) -> Result<Vec<u8>, FirmwareError> {
    validate_name(name)?;
    let mut message = Vec::new();
    message.extend_from_slice(b"ACTION=add");
    message.push(0);
    message.extend_from_slice(b"SUBSYSTEM=firmware");
    message.push(0);
    message.extend_from_slice(b"FIRMWARE=");
    message.extend_from_slice(name.as_bytes());
    message.push(0);
    if let Some(modalias) = modalias
        && !modalias.is_empty()
        && !modalias.bytes().any(|b| b == 0 || b < 0x20)
    {
        message.extend_from_slice(b"MODALIAS=");
        message.extend_from_slice(modalias.as_bytes());
        message.push(0);
    }
    Ok(message)
}

/// Sysfs fallback directory for a firmware name.
pub fn sysfs_directory(name: &str) -> Result<String, FirmwareError> {
    validate_name(name)?;
    Ok(alloc::format!("/sys/class/firmware/{name}"))
}

/// Sysfs fallback `loading` attribute path.
pub fn sysfs_loading_path(name: &str) -> Result<String, FirmwareError> {
    Ok(alloc::format!("{}/loading", sysfs_directory(name)?))
}

/// Sysfs fallback `data` attribute path.
pub fn sysfs_data_path(name: &str) -> Result<String, FirmwareError> {
    Ok(alloc::format!("{}/data", sysfs_directory(name)?))
}

/// Read-only firmware backend.
pub trait FirmwareSource {
    /// Read `path` into `out`, refusing blobs larger than `max_bytes`.
    fn fetch(
        &mut self,
        path: &str,
        max_bytes: usize,
        out: &mut Vec<u8>,
    ) -> Result<usize, FirmwareError>;
}

/// Resolve `name` through [`candidate_paths`] and load the first existing blob.
pub fn load_from_source<S: FirmwareSource>(
    source: &mut S,
    name: &str,
    release: &str,
    out: &mut Vec<u8>,
) -> Result<usize, FirmwareError> {
    let mut paths: [String; MAX_FIRMWARE_PATHS] = core::array::from_fn(|_| String::new());
    let count = candidate_paths(name, release, &mut paths)?;
    let mut last_error = FirmwareError::NotFound;
    for path in &paths[..count] {
        match source.fetch(path, MAX_FIRMWARE_BYTES, out) {
            Ok(size) => return Ok(size),
            Err(FirmwareError::NotFound) => continue,
            Err(FirmwareError::Io) => {
                last_error = FirmwareError::Io;
                continue;
            }
            Err(error) => return Err(error),
        }
    }
    Err(last_error)
}

/// State of one firmware request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirmwareState {
    Requested,
    Loading,
    Complete,
    Failed,
    Cancelled,
}

/// One tracked firmware request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirmwareRequest {
    pub name: String,
    pub state: FirmwareState,
    pub requested_at_ms: u64,
    pub timeout_ms: u32,
    pub size: usize,
    pub attempts: u32,
}

/// Bounded request table for firmware loading.
#[derive(Default)]
pub struct FirmwareLoader {
    entries: Vec<FirmwareRequest>,
    max_timeout_ms: u32,
}

impl FirmwareLoader {
    /// Create an empty loader with [`DEFAULT_FIRMWARE_TIMEOUT_MS`] fallback.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            max_timeout_ms: DEFAULT_FIRMWARE_TIMEOUT_MS,
        }
    }

    /// Number of tracked requests.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the request table is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Borrow all requests in request order.
    pub fn requests(&self) -> &[FirmwareRequest] {
        &self.entries
    }

    /// Find a request by name.
    pub fn find(&self, name: &str) -> Option<&FirmwareRequest> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    /// Request a firmware blob at `now_ms`.
    ///
    /// Duplicate requests for the same name reuse the existing entry; a
    /// completed entry is reset to `Requested` if requested again after a
    /// failure, while an in-flight/completed request is returned unchanged.
    pub fn request(
        &mut self,
        name: &str,
        now_ms: u64,
        timeout_ms: Option<u32>,
    ) -> Result<&FirmwareRequest, FirmwareError> {
        validate_name(name)?;
        if let Some(index) = self.entries.iter().position(|entry| entry.name == name) {
            let entry = &mut self.entries[index];
            if matches!(
                entry.state,
                FirmwareState::Failed | FirmwareState::Cancelled
            ) {
                entry.state = FirmwareState::Requested;
                entry.requested_at_ms = now_ms;
                entry.timeout_ms = timeout_ms.unwrap_or(self.max_timeout_ms);
                entry.attempts = entry.attempts.saturating_add(1);
            }
            return Ok(entry);
        }
        if self.entries.len() >= MAX_FIRMWARE_REQUESTS {
            return Err(FirmwareError::NoMemory);
        }
        self.entries.push(FirmwareRequest {
            name: String::from(name),
            state: FirmwareState::Requested,
            requested_at_ms: now_ms,
            timeout_ms: timeout_ms.unwrap_or(self.max_timeout_ms),
            size: 0,
            attempts: 1,
        });
        self.entries.last().ok_or(FirmwareError::NoMemory)
    }

    fn entry_mut(&mut self, name: &str) -> Option<&mut FirmwareRequest> {
        self.entries.iter_mut().find(|entry| entry.name == name)
    }

    /// Mark a requested firmware as being loaded by userspace/sysfs.
    pub fn begin_loading(&mut self, name: &str) -> Result<(), FirmwareError> {
        let entry = self.entry_mut(name).ok_or(FirmwareError::NotFound)?;
        if entry.state != FirmwareState::Requested {
            return Err(FirmwareError::InvalidName);
        }
        entry.state = FirmwareState::Loading;
        Ok(())
    }

    /// Complete a request with a blob of `size` bytes.
    pub fn complete(&mut self, name: &str, size: usize) -> Result<(), FirmwareError> {
        if size > MAX_FIRMWARE_BYTES {
            self.fail(name, FirmwareError::TooLarge)?;
            return Err(FirmwareError::TooLarge);
        }
        let entry = self.entry_mut(name).ok_or(FirmwareError::NotFound)?;
        if matches!(entry.state, FirmwareState::Complete) {
            return Ok(());
        }
        entry.size = size;
        entry.state = FirmwareState::Complete;
        Ok(())
    }

    /// Mark a request as failed with `error`.
    pub fn fail(&mut self, name: &str, _error: FirmwareError) -> Result<(), FirmwareError> {
        let entry = self.entry_mut(name).ok_or(FirmwareError::NotFound)?;
        entry.state = FirmwareState::Failed;
        entry.size = 0;
        Ok(())
    }

    /// Cancel a request.
    pub fn cancel(&mut self, name: &str) -> Result<(), FirmwareError> {
        let entry = self.entry_mut(name).ok_or(FirmwareError::NotFound)?;
        entry.state = FirmwareState::Cancelled;
        entry.size = 0;
        Ok(())
    }

    /// Drop completed/failed/cancelled entries, keeping in-flight requests.
    pub fn reap(&mut self) -> usize {
        let before = self.entries.len();
        self.entries.retain(|entry| {
            matches!(
                entry.state,
                FirmwareState::Requested | FirmwareState::Loading
            )
        });
        before - self.entries.len()
    }

    /// Expire requests whose timeout elapsed at `now_ms`.
    ///
    /// Returns the number of timed-out requests. Timeouts are only applied to
    /// `Requested` and `Loading` entries; completed requests are untouched.
    pub fn expire(&mut self, now_ms: u64) -> usize {
        let mut expired = 0usize;
        for entry in &mut self.entries {
            if matches!(
                entry.state,
                FirmwareState::Requested | FirmwareState::Loading
            ) && now_ms.saturating_sub(entry.requested_at_ms) >= u64::from(entry.timeout_ms)
            {
                entry.state = FirmwareState::Failed;
                entry.size = 0;
                expired += 1;
            }
        }
        expired
    }

    /// Whether the request for `name` timed out at `now_ms`.
    pub fn is_timed_out(&self, name: &str, now_ms: u64) -> bool {
        self.find(name).is_some_and(|entry| {
            matches!(
                entry.state,
                FirmwareState::Requested | FirmwareState::Loading
            ) && now_ms.saturating_sub(entry.requested_at_ms) >= u64::from(entry.timeout_ms)
        })
    }
}

/// Load a firmware blob from a source and record it in a loader.
pub fn request_and_load<S: FirmwareSource>(
    loader: &mut FirmwareLoader,
    source: &mut S,
    name: &str,
    release: &str,
    now_ms: u64,
) -> Result<usize, FirmwareError> {
    loader.request(name, now_ms, None)?;
    loader.begin_loading(name)?;
    let mut data = Vec::new();
    match load_from_source(source, name, release, &mut data) {
        Ok(size) => {
            loader.complete(name, size)?;
            Ok(size)
        }
        Err(error) => {
            loader.fail(name, error)?;
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct MockSource {
        files: BTreeMap<String, Vec<u8>>,
        fail_io: BTreeMap<String, bool>,
    }

    impl MockSource {
        fn new() -> Self {
            Self {
                files: BTreeMap::new(),
                fail_io: BTreeMap::new(),
            }
        }

        fn add(&mut self, path: &str, data: &[u8]) {
            self.files.insert(String::from(path), data.to_vec());
        }
    }

    impl FirmwareSource for MockSource {
        fn fetch(
            &mut self,
            path: &str,
            max_bytes: usize,
            out: &mut Vec<u8>,
        ) -> Result<usize, FirmwareError> {
            if self.fail_io.get(path).copied().unwrap_or(false) {
                return Err(FirmwareError::Io);
            }
            let data = self.files.get(path).ok_or(FirmwareError::NotFound)?;
            if data.len() > max_bytes {
                return Err(FirmwareError::TooLarge);
            }
            out.clear();
            out.extend_from_slice(data);
            Ok(data.len())
        }
    }

    #[test]
    fn validates_firmware_names() {
        assert_eq!(validate_name("iwlwifi-cc-a0-72.ucode"), Ok(()));
        assert_eq!(validate_name("intel/ibt-20-1.sfi"), Ok(()));
        for bad in [
            "",
            "/lib/firmware/x",
            "a//b",
            "../etc/passwd",
            "a/../b",
            "a/",
            "a\\b",
            "a\0b",
            "a\nb",
        ] {
            assert_eq!(
                validate_name(bad),
                Err(FirmwareError::InvalidName),
                "{bad:?}"
            );
        }
        let long = "x".repeat(MAX_FIRMWARE_NAME + 1);
        assert_eq!(validate_name(&long), Err(FirmwareError::InvalidName));
    }

    #[test]
    fn builds_linux_search_order() {
        let mut paths: [String; MAX_FIRMWARE_PATHS] = core::array::from_fn(|_| String::new());
        let count = candidate_paths("iwlwifi-cc-a0-72.ucode", "0.1.0-kavrion", &mut paths).unwrap();
        assert_eq!(count, 4);
        assert_eq!(
            paths[0],
            "/lib/firmware/updates/0.1.0-kavrion/iwlwifi-cc-a0-72.ucode"
        );
        assert_eq!(paths[1], "/lib/firmware/updates/iwlwifi-cc-a0-72.ucode");
        assert_eq!(
            paths[2],
            "/lib/firmware/0.1.0-kavrion/iwlwifi-cc-a0-72.ucode"
        );
        assert_eq!(paths[3], "/lib/firmware/iwlwifi-cc-a0-72.ucode");

        let count = candidate_paths("rtl_nic/rtl8168h-2.fw", "", &mut paths).unwrap();
        assert_eq!(count, 2);
        assert_eq!(paths[0], "/lib/firmware/updates/rtl_nic/rtl8168h-2.fw");
        assert_eq!(paths[1], "/lib/firmware/rtl_nic/rtl8168h-2.fw");
        assert_eq!(
            candidate_paths("../x", "", &mut paths),
            Err(FirmwareError::InvalidName)
        );
    }

    #[test]
    fn resolves_first_existing_candidate() {
        let mut source = MockSource::new();
        source.add("/lib/firmware/updates/rtl_nic/rtl8168h-2.fw", &[1, 2, 3]);
        source.add("/lib/firmware/rtl_nic/rtl8168h-2.fw", &[9]);
        source
            .fail_io
            .insert("/lib/firmware/updates/rtl_nic/rtl8168h-2.fw".into(), true);
        let mut out = Vec::new();
        let size = load_from_source(&mut source, "rtl_nic/rtl8168h-2.fw", "6.1", &mut out).unwrap();
        assert_eq!(size, 1);
        assert_eq!(out, vec![9]);

        let error = load_from_source(&mut source, "missing.bin", "6.1", &mut out).unwrap_err();
        assert_eq!(error, FirmwareError::NotFound);
    }

    #[test]
    fn uevent_and_sysfs_paths() {
        let message = uevent_message("intel/ibt-20-1.sfi", Some("pci:v00008086d0000095E")).unwrap();
        let fields: Vec<&[u8]> = message
            .split(|byte| *byte == 0)
            .filter(|s| !s.is_empty())
            .collect();
        assert_eq!(fields[0], b"ACTION=add");
        assert_eq!(fields[1], b"SUBSYSTEM=firmware");
        assert_eq!(fields[2], b"FIRMWARE=intel/ibt-20-1.sfi");
        assert_eq!(fields[3], b"MODALIAS=pci:v00008086d0000095E");
        assert!(message.ends_with(&[0]));
        assert_eq!(
            sysfs_loading_path("iwlwifi-cc-a0-72.ucode").unwrap(),
            "/sys/class/firmware/iwlwifi-cc-a0-72.ucode/loading"
        );
        assert_eq!(
            sysfs_data_path("iwlwifi-cc-a0-72.ucode").unwrap(),
            "/sys/class/firmware/iwlwifi-cc-a0-72.ucode/data"
        );
        assert_eq!(
            uevent_message("/abs", None),
            Err(FirmwareError::InvalidName)
        );
    }

    #[test]
    fn loader_tracks_requests_and_timeouts() {
        let mut loader = FirmwareLoader::new();
        assert!(loader.is_empty());
        loader.request("wifi.bin", 1000, Some(500)).unwrap();
        assert_eq!(
            loader.find("wifi.bin").unwrap().state,
            FirmwareState::Requested
        );
        assert_eq!(loader.find("wifi.bin").unwrap().attempts, 1);
        // Duplicate request while in flight does not reset state or attempts.
        loader.request("wifi.bin", 2000, None).unwrap();
        assert_eq!(loader.find("wifi.bin").unwrap().requested_at_ms, 1000);

        loader.begin_loading("wifi.bin").unwrap();
        assert_eq!(
            loader.find("wifi.bin").unwrap().state,
            FirmwareState::Loading
        );
        assert!(!loader.is_timed_out("wifi.bin", 1499));
        assert!(loader.is_timed_out("wifi.bin", 1500));
        assert_eq!(loader.expire(1500), 1);
        assert_eq!(
            loader.find("wifi.bin").unwrap().state,
            FirmwareState::Failed
        );

        // Re-request after failure resets timestamp and increments attempts.
        loader.request("wifi.bin", 3000, Some(100)).unwrap();
        assert_eq!(loader.find("wifi.bin").unwrap().attempts, 2);
        loader.request("wifi.bin", 3000, Some(100)).unwrap();
        loader.begin_loading("wifi.bin").unwrap();
        loader.complete("wifi.bin", 42).unwrap();
        assert_eq!(
            loader.find("wifi.bin").unwrap().state,
            FirmwareState::Complete
        );
        assert_eq!(loader.find("wifi.bin").unwrap().size, 42);
        assert_eq!(loader.expire(99_999), 0);
        assert_eq!(
            loader.complete("wifi.bin", MAX_FIRMWARE_BYTES + 1),
            Err(FirmwareError::TooLarge)
        );
        assert_eq!(
            loader.find("wifi.bin").unwrap().state,
            FirmwareState::Failed
        );
        assert_eq!(loader.complete("missing", 1), Err(FirmwareError::NotFound));
        assert_eq!(
            loader.begin_loading("missing"),
            Err(FirmwareError::NotFound)
        );
    }

    #[test]
    fn loader_is_bounded_and_reaps_finished_entries() {
        let mut loader = FirmwareLoader::new();
        for index in 0..MAX_FIRMWARE_REQUESTS {
            let name = alloc::format!("fw{index}.bin");
            loader.request(&name, 0, None).unwrap();
        }
        assert_eq!(
            loader.request("overflow.bin", 0, None),
            Err(FirmwareError::NoMemory)
        );
        loader.complete("fw0.bin", 16).unwrap();
        loader.cancel("fw1.bin").unwrap();
        assert_eq!(loader.reap(), 2);
        assert_eq!(loader.len(), MAX_FIRMWARE_REQUESTS - 2);
        assert!(loader.find("fw2.bin").is_some());
    }

    #[test]
    fn request_and_load_end_to_end() {
        let mut source = MockSource::new();
        source.add("/lib/firmware/fw.bin", &[0xaa; 32]);
        let mut loader = FirmwareLoader::new();
        assert_eq!(
            request_and_load(&mut loader, &mut source, "fw.bin", "test", 10).unwrap(),
            32
        );
        assert_eq!(
            loader.find("fw.bin").unwrap().state,
            FirmwareState::Complete
        );

        assert_eq!(
            request_and_load(&mut loader, &mut source, "missing.bin", "test", 20),
            Err(FirmwareError::NotFound)
        );
        assert_eq!(
            loader.find("missing.bin").unwrap().state,
            FirmwareState::Failed
        );
        assert_eq!(
            request_and_load(&mut loader, &mut source, "../bad", "test", 30),
            Err(FirmwareError::InvalidName)
        );
    }
}
