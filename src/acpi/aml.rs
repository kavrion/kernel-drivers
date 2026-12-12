//! Minimal AML namespace scanner and evaluator.
//!
//! The kernel does not ship ACPICA: this module implements the subset needed
//! to discover named objects (`\_S5`, `_CRS`, `_PRT`, `_DSM`), decode Packages,
//! Buffers, Integers and Strings, and execute short Methods with arguments,
//! locals, `Return`, `If`/`Else`, `While` and basic arithmetic/logic.
//!
//! Namespace construction is deliberately best-effort: `Scope`, `Device`,
//! `Name` and `Method` are parsed structurally; unknown top-level terms are
//! skipped one byte at a time. That keeps a real firmware DSDT (which contains
//! fields, regions and other declarations this kernel does not interpret)
//! from aborting the scan, while the objects the kernel needs are still
//! collected. Unsupported opcodes inside a Method return a typed error and
//! never panic.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use kernel_core::{KernelError, KernelResult};

/// `NameOp`.
pub const NAME_OP: u8 = 0x08;
/// `ScopeOp`.
pub const SCOPE_OP: u8 = 0x10;
/// `BufferOp`.
pub const BUFFER_OP: u8 = 0x11;
/// `PackageOp`.
pub const PACKAGE_OP: u8 = 0x12;
/// `VarPackageOp`.
pub const VAR_PACKAGE_OP: u8 = 0x13;
/// `MethodOp`.
pub const METHOD_OP: u8 = 0x14;
/// `ReturnOp`.
pub const RETURN_OP: u8 = 0xa4;
/// `IfOp`.
pub const IF_OP: u8 = 0xa0;
/// `ElseOp`.
pub const ELSE_OP: u8 = 0xa1;
/// `WhileOp`.
pub const WHILE_OP: u8 = 0xa2;
/// `StoreOp`.
pub const STORE_OP: u8 = 0x70;
/// `IncrementOp`.
pub const INCREMENT_OP: u8 = 0x75;
/// `DecrementOp`.
pub const DECREMENT_OP: u8 = 0x76;
/// `AddOp`.
pub const ADD_OP: u8 = 0x72;
/// `SubtractOp`.
pub const SUBTRACT_OP: u8 = 0x74;
/// `AndOp`.
pub const AND_OP: u8 = 0x7b;
/// `OrOp`.
pub const OR_OP: u8 = 0x7d;
/// `LAndOp`.
pub const LAND_OP: u8 = 0x90;
/// `LOrOp`.
pub const LOR_OP: u8 = 0x91;
/// `LNotOp`.
pub const LNOT_OP: u8 = 0x92;
/// `LEqualOp`.
pub const LEQUAL_OP: u8 = 0x93;
/// `LGreaterOp`.
pub const LGREATER_OP: u8 = 0x94;
/// `LLessOp`.
pub const LLESS_OP: u8 = 0x95;
/// `ToIntegerOp`.
pub const TO_INTEGER_OP: u8 = 0x99;
/// `NoopOp`.
pub const NOOP_OP: u8 = 0xa3;
/// `Return`/`Break` sentinel for the evaluator.
pub const BREAK_OP: u8 = 0xa5;
/// `DeviceOp` extended prefix.
pub const EXTENDED_PREFIX: u8 = 0x5b;
/// `DeviceOp` second byte.
pub const DEVICE_OP: u8 = 0x82;
/// `DebugOp` second byte.
pub const DEBUG_OP: u8 = 0x31;
/// Root scope character.
pub const ROOT_CHAR: u8 = b'\\';
/// Parent prefix character.
pub const PARENT_PREFIX: u8 = b'^';
/// Dual name prefix.
pub const DUAL_NAME_PREFIX: u8 = 0x2e;
/// Multi name prefix.
pub const MULTI_NAME_PREFIX: u8 = 0x2f;
/// Null name.
pub const NULL_NAME: u8 = 0x00;
/// Maximum namespace nesting accepted by the scanner.
pub const MAX_DEPTH: usize = 32;
/// Maximum iterations of one `While` loop.
pub const MAX_WHILE_ITERATIONS: u32 = 4096;
/// Maximum objects stored in one namespace.
pub const MAX_OBJECTS: usize = 4096;

/// AML decode/evaluation error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmlError {
    /// The bytecode ended before the object was complete.
    Truncated,
    /// A `PkgLength` is malformed or escapes its parent.
    BadPkgLength,
    /// A `NameString` is malformed.
    BadName,
    /// The namespace nesting limit was reached.
    DepthLimit,
    /// The namespace object limit was reached.
    ObjectLimit,
    /// An opcode is not implemented.
    UnsupportedOpcode(u8),
    /// A named object does not exist.
    NotFound,
    /// A value has the wrong AML type.
    TypeMismatch,
    /// Evaluation exceeded an iteration limit.
    EvalLimit,
    /// A duplicate name would overwrite an object.
    DuplicateName,
    /// `\_S5` is missing or malformed.
    BadS5,
}

impl fmt::Display for AmlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => formatter.write_str("truncated AML"),
            Self::BadPkgLength => formatter.write_str("bad AML package length"),
            Self::BadName => formatter.write_str("bad AML name"),
            Self::DepthLimit => formatter.write_str("AML depth limit"),
            Self::ObjectLimit => formatter.write_str("AML object limit"),
            Self::UnsupportedOpcode(opcode) => {
                write!(formatter, "unsupported AML opcode {opcode:#04x}")
            }
            Self::NotFound => formatter.write_str("AML object not found"),
            Self::TypeMismatch => formatter.write_str("AML type mismatch"),
            Self::EvalLimit => formatter.write_str("AML evaluation limit"),
            Self::DuplicateName => formatter.write_str("duplicate AML name"),
            Self::BadS5 => formatter.write_str("malformed \\_S5"),
        }
    }
}

impl From<AmlError> for KernelError {
    fn from(error: AmlError) -> Self {
        match error {
            AmlError::Truncated | AmlError::BadPkgLength | AmlError::BadName => {
                KernelError::Corrupted
            }
            AmlError::DepthLimit | AmlError::ObjectLimit | AmlError::EvalLimit => {
                KernelError::NoMemory
            }
            AmlError::UnsupportedOpcode(_) => KernelError::NotSupported,
            AmlError::NotFound => KernelError::NotFound,
            AmlError::TypeMismatch | AmlError::DuplicateName | AmlError::BadS5 => {
                KernelError::InvalidArgument
            }
        }
    }
}

/// Evaluated AML value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AmlValue {
    /// Integer object.
    Integer(u64),
    /// String object (raw bytes without a NUL terminator).
    String(Vec<u8>),
    /// Buffer object.
    Buffer(Vec<u8>),
    /// Package object.
    Package(Vec<AmlValue>),
    /// Method object with its flags and bytecode.
    Method { flags: u8, code: Vec<u8> },
    /// Uninitialized local or missing value.
    Uninitialized,
}

impl AmlValue {
    /// Interpret the value as an integer.
    pub fn as_integer(&self) -> KernelResult<u64> {
        match self {
            Self::Integer(value) => Ok(*value),
            _ => Err(KernelError::InvalidArgument),
        }
    }

    /// Interpret the value as a buffer.
    pub fn as_buffer(&self) -> KernelResult<&[u8]> {
        match self {
            Self::Buffer(bytes) => Ok(bytes),
            _ => Err(KernelError::InvalidArgument),
        }
    }

    /// Interpret the value as a package.
    pub fn as_package(&self) -> KernelResult<&[AmlValue]> {
        match self {
            Self::Package(values) => Ok(values),
            _ => Err(KernelError::InvalidArgument),
        }
    }

    /// Truthiness used by `If`/`While` predicates.
    fn truthy(&self) -> bool {
        match self {
            Self::Integer(value) => *value != 0,
            Self::Uninitialized => false,
            _ => true,
        }
    }

    fn as_u64_lossy(&self) -> u64 {
        match self {
            Self::Integer(value) => *value,
            _ => 0,
        }
    }
}

/// Parsed AML namespace.
#[derive(Clone, Debug, Default)]
pub struct AmlMachine {
    objects: BTreeMap<String, AmlValue>,
}

impl AmlMachine {
    /// Parse a DSDT and zero or more SSDTs.
    pub fn parse(dsdt: &[u8], ssdts: &[&[u8]]) -> KernelResult<Self> {
        let mut machine = Self::default();
        machine.scan_table(dsdt)?;
        for table in ssdts {
            machine.scan_table(table)?;
        }
        Ok(machine)
    }

    /// Parse with a structured scan and fall back to a targeted name scan
    /// when a real firmware table contains a term the structured scanner does
    /// not understand.
    pub fn parse_lenient(dsdt: &[u8], ssdts: &[&[u8]]) -> Self {
        if let Ok(machine) = Self::parse(dsdt, ssdts)
            && !machine.is_empty()
        {
            return machine;
        }
        let mut machine = Self::default();
        machine.scan_named_table(dsdt);
        for table in ssdts {
            machine.scan_named_table(table);
        }
        machine
    }

    fn scan_table(&mut self, data: &[u8]) -> KernelResult<()> {
        self.scan_terms(data, 0, data.len(), "\\", 0)
    }

    fn scan_named_table(&mut self, data: &[u8]) {
        let mut position = 0;
        while position + 5 < data.len() {
            if data[position] == NAME_OP {
                if let Ok((name, after_name)) = read_name_string(data, position + 1)
                    && let Ok((value, after)) = parse_object(data, after_name, 0)
                {
                    self.insert_flat(&name, value);
                    position = after;
                    continue;
                }
            } else if data[position] == METHOD_OP
                && let Ok((content, end)) = read_pkg_length(data, position + 1)
                && let Ok((name, after_name)) = read_name_string(data, content)
                && after_name < end
            {
                let flags = data[after_name];
                let code = data[after_name + 1..end].to_vec();
                self.insert_flat(&name, AmlValue::Method { flags, code });
                position = end;
                continue;
            }
            position += 1;
        }
    }

    fn insert_flat(&mut self, name: &NameRef, value: AmlValue) {
        if name.segments.is_empty() || self.objects.len() >= MAX_OBJECTS {
            return;
        }
        let mut path = String::from("\\");
        for (index, segment) in name.segments.iter().enumerate() {
            if index > 0 {
                path.push('.');
            }
            if let Ok(text) = core::str::from_utf8(segment) {
                path.push_str(text);
            }
        }
        self.objects.insert(path, value);
    }

    /// Parse and store one SSDT into the existing namespace.
    pub fn add_table(&mut self, data: &[u8]) -> KernelResult<()> {
        self.scan_table(data)
    }

    /// Number of named objects.
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    /// Whether the namespace has no objects.
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    /// Look up a canonical or dotted path.
    pub fn lookup(&self, path: &str) -> Option<&AmlValue> {
        self.objects.get(&normalize_path(path))
    }

    /// Whether a named object exists.
    pub fn contains(&self, path: &str) -> bool {
        self.lookup(path).is_some()
    }

    /// Iterate over stored `(path, value)` pairs.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &AmlValue)> {
        self.objects.iter()
    }

    /// Evaluate a named object or Method.
    pub fn evaluate(&self, path: &str, args: &[AmlValue]) -> KernelResult<AmlValue> {
        let key = normalize_path(path);
        let value = self.objects.get(&key).ok_or(KernelError::NotFound)?;
        match value {
            AmlValue::Method { code, .. } => evaluate_method(code, args),
            other => Ok(other.clone()),
        }
    }

    /// Return the `SLP_TYP` value from `\_S5`.
    pub fn s5_sleep_type(&self) -> KernelResult<u8> {
        let value = self.evaluate("\\_S5", &[])?;
        match value {
            AmlValue::Package(values) => match values.first() {
                Some(first) => Ok((first.as_u64_lossy() & 0x7) as u8),
                None => Err(AmlError::BadS5.into()),
            },
            AmlValue::Integer(value) => Ok((value & 0x7) as u8),
            _ => Err(AmlError::BadS5.into()),
        }
    }

    /// Evaluate `<device>._CRS`.
    pub fn crs(&self, device: &str) -> KernelResult<AmlValue> {
        self.evaluate(&join_path(device, "_CRS"), &[])
    }

    /// Evaluate `<device>._PRT`.
    pub fn prt(&self, device: &str) -> KernelResult<AmlValue> {
        self.evaluate(&join_path(device, "_PRT"), &[])
    }

    /// Evaluate `<device>._DSM` with the UUID, revision, function index and
    /// extra arguments.
    pub fn dsm(
        &self,
        device: &str,
        uuid: [u8; 16],
        revision: u16,
        function: u32,
        extra: &[AmlValue],
    ) -> KernelResult<AmlValue> {
        let mut args = vec![
            AmlValue::Buffer(uuid.to_vec()),
            AmlValue::Integer(u64::from(revision)),
            AmlValue::Integer(u64::from(function)),
        ];
        args.extend_from_slice(extra);
        self.evaluate(&join_path(device, "_DSM"), &args)
    }

    fn scan_terms(
        &mut self,
        data: &[u8],
        start: usize,
        end: usize,
        prefix: &str,
        depth: usize,
    ) -> KernelResult<()> {
        if depth > MAX_DEPTH {
            return Err(AmlError::DepthLimit.into());
        }
        let mut position = start;
        while position < end {
            match data[position] {
                NAME_OP => {
                    let (name, after_name) = read_name_string(data, position + 1)?;
                    let path = resolve_name(prefix, &name)?;
                    let (value, next) = parse_object(data, after_name, depth + 1)?;
                    if next > end {
                        return Err(AmlError::BadPkgLength.into());
                    }
                    self.insert(path, value)?;
                    position = next;
                }
                SCOPE_OP => {
                    let (content, scope_end) = read_pkg_length(data, position + 1)?;
                    if scope_end > end {
                        return Err(AmlError::BadPkgLength.into());
                    }
                    let (name, after_name) = read_name_string(data, content)?;
                    let path = resolve_name(prefix, &name)?;
                    self.scan_terms(data, after_name, scope_end, &path, depth + 1)?;
                    position = scope_end;
                }
                EXTENDED_PREFIX if position + 1 < end && data[position + 1] == DEVICE_OP => {
                    let (content, device_end) = read_pkg_length(data, position + 2)?;
                    if device_end > end {
                        return Err(AmlError::BadPkgLength.into());
                    }
                    let (name, after_name) = read_name_string(data, content)?;
                    let path = resolve_name(prefix, &name)?;
                    self.scan_terms(data, after_name, device_end, &path, depth + 1)?;
                    position = device_end;
                }
                METHOD_OP => {
                    let (content, method_end) = read_pkg_length(data, position + 1)?;
                    if method_end > end {
                        return Err(AmlError::BadPkgLength.into());
                    }
                    let (name, after_name) = read_name_string(data, content)?;
                    if after_name >= method_end {
                        return Err(AmlError::Truncated.into());
                    }
                    let flags = data[after_name];
                    let path = resolve_name(prefix, &name)?;
                    let code = data
                        .get(after_name + 1..method_end)
                        .ok_or(AmlError::Truncated)?
                        .to_vec();
                    self.insert(path, AmlValue::Method { flags, code })?;
                    position = method_end;
                }
                _ => position += 1,
            }
        }
        Ok(())
    }

    fn insert(&mut self, path: String, value: AmlValue) -> KernelResult<()> {
        if self.objects.len() >= MAX_OBJECTS && !self.objects.contains_key(&path) {
            return Err(AmlError::ObjectLimit.into());
        }
        self.objects.insert(path, value);
        Ok(())
    }
}

fn join_path(device: &str, leaf: &str) -> String {
    let device = normalize_path(device);
    if device == "\\" {
        format!("\\{leaf}")
    } else {
        format!("{device}.{leaf}")
    }
}

/// Normalize a dotted path to canonical four-character names.
pub fn normalize_path(path: &str) -> String {
    let trimmed = path.trim();
    let body = trimmed.trim_start_matches('\\');
    if body.is_empty() {
        return "\\".to_string();
    }
    let mut segments = Vec::new();
    for segment in body.split('.') {
        let mut name = segment.to_ascii_uppercase();
        while name.len() < 4 {
            name.push('_');
        }
        segments.push(name);
    }
    format!("\\{}", segments.join("."))
}

#[derive(Clone, Debug)]
struct NameRef {
    root: bool,
    parents: usize,
    segments: Vec<[u8; 4]>,
}

fn resolve_name(prefix: &str, name: &NameRef) -> KernelResult<String> {
    let mut parts: Vec<String> = if name.root {
        Vec::new()
    } else {
        prefix
            .trim_start_matches('\\')
            .split('.')
            .filter(|part| !part.is_empty())
            .map(ToString::to_string)
            .collect()
    };
    for _ in 0..name.parents {
        if parts.pop().is_none() {
            return Err(AmlError::BadName.into());
        }
    }
    for segment in &name.segments {
        let text = core::str::from_utf8(segment).map_err(|_| AmlError::BadName)?;
        parts.push(text.to_string());
    }
    if parts.is_empty() {
        Ok("\\".to_string())
    } else {
        Ok(format!("\\{}", parts.join(".")))
    }
}

fn read_name_string(data: &[u8], start: usize) -> KernelResult<(NameRef, usize)> {
    let mut position = start;
    let mut root = false;
    let mut parents = 0usize;
    match *data.get(position).ok_or(AmlError::Truncated)? {
        ROOT_CHAR => {
            root = true;
            position += 1;
        }
        _ => {
            while position < data.len() && data[position] == PARENT_PREFIX {
                parents += 1;
                position += 1;
            }
        }
    }
    let mut segments = Vec::new();
    let prefix = *data.get(position).ok_or(AmlError::Truncated)?;
    position += 1;
    match prefix {
        NULL_NAME => {}
        DUAL_NAME_PREFIX => {
            for _ in 0..2 {
                segments.push(read_segment(data, &mut position)?);
            }
        }
        MULTI_NAME_PREFIX => {
            let count = *data.get(position).ok_or(AmlError::Truncated)? as usize;
            position += 1;
            for _ in 0..count {
                segments.push(read_segment(data, &mut position)?);
            }
        }
        _ => {
            position -= 1;
            segments.push(read_segment(data, &mut position)?);
        }
    }
    Ok((
        NameRef {
            root,
            parents,
            segments,
        },
        position,
    ))
}

fn read_segment(data: &[u8], position: &mut usize) -> KernelResult<[u8; 4]> {
    let bytes = data
        .get(*position..*position + 4)
        .ok_or(AmlError::Truncated)?;
    let mut segment = [0u8; 4];
    for (index, byte) in bytes.iter().enumerate() {
        if !matches!(byte, b'A'..=b'Z' | b'0'..=b'9' | b'_') {
            return Err(AmlError::BadName.into());
        }
        segment[index] = *byte;
    }
    *position += 4;
    Ok(segment)
}

fn read_pkg_length(data: &[u8], start: usize) -> KernelResult<(usize, usize)> {
    let first = *data.get(start).ok_or(AmlError::Truncated)?;
    let follow = (first >> 6) as usize;
    let mut length = if follow == 0 {
        usize::from(first & 0x3f)
    } else {
        usize::from(first & 0x0f)
    };
    for index in 0..follow {
        let byte = *data.get(start + 1 + index).ok_or(AmlError::Truncated)?;
        length |= usize::from(byte) << (4 + 8 * index);
    }
    let content = start + 1 + follow;
    let end = start.checked_add(length).ok_or(AmlError::BadPkgLength)?;
    if end < content || end > data.len() {
        return Err(AmlError::BadPkgLength.into());
    }
    Ok((content, end))
}

fn parse_object(data: &[u8], position: usize, depth: usize) -> KernelResult<(AmlValue, usize)> {
    if depth > MAX_DEPTH {
        return Err(AmlError::DepthLimit.into());
    }
    let opcode = *data.get(position).ok_or(AmlError::Truncated)?;
    let next = position + 1;
    match opcode {
        0x00 => Ok((AmlValue::Integer(0), next)),
        0x01 => Ok((AmlValue::Integer(1), next)),
        0xff => Ok((AmlValue::Integer(u64::MAX), next)),
        0x0a => Ok((
            AmlValue::Integer(u64::from(read_byte(data, next)?)),
            next + 1,
        )),
        0x0b => Ok((
            AmlValue::Integer(u64::from(read_u16(data, next)?)),
            next + 2,
        )),
        0x0c => Ok((
            AmlValue::Integer(u64::from(read_u32(data, next)?)),
            next + 4,
        )),
        0x0e => Ok((AmlValue::Integer(read_u64(data, next)?), next + 8)),
        0x0d => {
            let start = next;
            let mut end = start;
            while end < data.len() && data[end] != 0 {
                end += 1;
            }
            if end >= data.len() {
                return Err(AmlError::Truncated.into());
            }
            Ok((AmlValue::String(data[start..end].to_vec()), end + 1))
        }
        BUFFER_OP => {
            let (content, end) = read_pkg_length(data, next)?;
            let (size, data_start) = parse_object(data, content, depth + 1)?;
            let size = usize::try_from(size.as_integer()?).map_err(|_| AmlError::TypeMismatch)?;
            let available = end.saturating_sub(data_start);
            let take = core::cmp::min(size, available);
            Ok((
                AmlValue::Buffer(data[data_start..data_start + take].to_vec()),
                end,
            ))
        }
        PACKAGE_OP | VAR_PACKAGE_OP => {
            let (content, end) = read_pkg_length(data, next)?;
            let (count, mut element) = if opcode == PACKAGE_OP {
                let count = usize::from(*data.get(content).ok_or(AmlError::Truncated)?);
                (count, content + 1)
            } else {
                let (value, after) = parse_object(data, content, depth + 1)?;
                let count =
                    usize::try_from(value.as_integer()?).map_err(|_| AmlError::TypeMismatch)?;
                (count, after)
            };
            let mut values = Vec::new();
            for _ in 0..count {
                if element >= end {
                    return Err(AmlError::Truncated.into());
                }
                let (value, after) = parse_object(data, element, depth + 1)?;
                values.push(value);
                element = after;
            }
            Ok((AmlValue::Package(values), end))
        }
        _ => Err(AmlError::UnsupportedOpcode(opcode).into()),
    }
}

fn read_byte(data: &[u8], position: usize) -> KernelResult<u8> {
    data.get(position)
        .copied()
        .ok_or_else(|| AmlError::Truncated.into())
}

fn read_u16(data: &[u8], position: usize) -> KernelResult<u16> {
    let bytes = data
        .get(position..position + 2)
        .ok_or(AmlError::Truncated)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32(data: &[u8], position: usize) -> KernelResult<u32> {
    let bytes = data
        .get(position..position + 4)
        .ok_or(AmlError::Truncated)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_u64(data: &[u8], position: usize) -> KernelResult<u64> {
    let bytes = data
        .get(position..position + 8)
        .ok_or(AmlError::Truncated)?;
    Ok(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

struct EvalContext<'a> {
    args: &'a [AmlValue],
    locals: [AmlValue; 8],
}

impl<'a> EvalContext<'a> {
    fn new(args: &'a [AmlValue]) -> Self {
        Self {
            args,
            locals: core::array::from_fn(|_| AmlValue::Uninitialized),
        }
    }

    fn arg(&self, index: usize) -> AmlValue {
        self.args
            .get(index)
            .cloned()
            .unwrap_or(AmlValue::Uninitialized)
    }

    fn local(&self, index: usize) -> AmlValue {
        self.locals
            .get(index)
            .cloned()
            .unwrap_or(AmlValue::Uninitialized)
    }

    fn set_local(&mut self, index: usize, value: AmlValue) {
        if let Some(slot) = self.locals.get_mut(index) {
            *slot = value;
        }
    }
}

struct TermResult {
    value: Option<AmlValue>,
    next: usize,
    returned: bool,
}

fn evaluate_method(code: &[u8], args: &[AmlValue]) -> KernelResult<AmlValue> {
    let mut context = EvalContext::new(args);
    let (value, _) = eval_block(code, 0, code.len(), &mut context, 0)?;
    Ok(value.unwrap_or(AmlValue::Uninitialized))
}

fn eval_block(
    data: &[u8],
    start: usize,
    end: usize,
    context: &mut EvalContext<'_>,
    depth: usize,
) -> KernelResult<(Option<AmlValue>, bool)> {
    if depth > MAX_DEPTH {
        return Err(AmlError::DepthLimit.into());
    }
    let mut position = start;
    let mut last = None;
    while position < end {
        let result = eval_term(data, position, end, context, depth + 1)?;
        if let Some(value) = result.value {
            last = Some(value);
        }
        position = result.next;
        if result.returned {
            return Ok((last, true));
        }
    }
    Ok((last, false))
}

fn eval_term(
    data: &[u8],
    position: usize,
    end: usize,
    context: &mut EvalContext<'_>,
    depth: usize,
) -> KernelResult<TermResult> {
    if depth > MAX_DEPTH {
        return Err(AmlError::DepthLimit.into());
    }
    let opcode = *data.get(position).ok_or(AmlError::Truncated)?;
    match opcode {
        0x60..=0x67 => Ok(TermResult {
            value: Some(context.local(usize::from(opcode - 0x60))),
            next: position + 1,
            returned: false,
        }),
        0x68..=0x6e => Ok(TermResult {
            value: Some(context.arg(usize::from(opcode - 0x68))),
            next: position + 1,
            returned: false,
        }),
        BUFFER_OP | PACKAGE_OP | VAR_PACKAGE_OP | 0x00 | 0x01 | 0xff | 0x0a | 0x0b | 0x0c
        | 0x0e | 0x0d => {
            let (value, next) = parse_object(data, position, depth + 1)?;
            Ok(TermResult {
                value: Some(value),
                next,
                returned: false,
            })
        }
        RETURN_OP => {
            let result = eval_term(data, position + 1, end, context, depth + 1)?;
            Ok(TermResult {
                value: result.value,
                next: result.next,
                returned: true,
            })
        }
        STORE_OP => {
            let source = eval_term(data, position + 1, end, context, depth + 1)?;
            let value = source.value.ok_or(KernelError::InvalidArgument)?;
            let target = *data.get(source.next).ok_or(AmlError::Truncated)?;
            let next = source.next + 1;
            match target {
                0x60..=0x67 => context.set_local(usize::from(target - 0x60), value.clone()),
                0x68..=0x6e => return Err(AmlError::UnsupportedOpcode(target).into()),
                _ => return Err(AmlError::UnsupportedOpcode(target).into()),
            }
            Ok(TermResult {
                value: Some(value),
                next,
                returned: false,
            })
        }
        INCREMENT_OP | DECREMENT_OP => {
            let target = *data.get(position + 1).ok_or(AmlError::Truncated)?;
            let (index, is_local) = match target {
                0x60..=0x67 => (usize::from(target - 0x60), true),
                0x68..=0x6e => (usize::from(target - 0x68), false),
                _ => return Err(AmlError::UnsupportedOpcode(target).into()),
            };
            let current = if is_local {
                context.local(index)
            } else {
                context.arg(index)
            };
            let value = if opcode == INCREMENT_OP {
                current.as_u64_lossy().wrapping_add(1)
            } else {
                current.as_u64_lossy().wrapping_sub(1)
            };
            if is_local {
                context.set_local(index, AmlValue::Integer(value));
            } else {
                return Err(AmlError::UnsupportedOpcode(target).into());
            }
            Ok(TermResult {
                value: Some(AmlValue::Integer(value)),
                next: position + 2,
                returned: false,
            })
        }
        ADD_OP | SUBTRACT_OP | AND_OP | OR_OP | LAND_OP | LOR_OP | LEQUAL_OP | LGREATER_OP
        | LLESS_OP => {
            let left = eval_term(data, position + 1, end, context, depth + 1)?;
            let left_value = left.value.ok_or(KernelError::InvalidArgument)?;
            let right = eval_term(data, left.next, end, context, depth + 1)?;
            let right_value = right.value.ok_or(KernelError::InvalidArgument)?;
            let value = binary(opcode, &left_value, &right_value)?;
            Ok(TermResult {
                value: Some(AmlValue::Integer(value)),
                next: right.next,
                returned: false,
            })
        }
        LNOT_OP => {
            let operand = eval_term(data, position + 1, end, context, depth + 1)?;
            let value = operand.value.ok_or(KernelError::InvalidArgument)?;
            Ok(TermResult {
                value: Some(AmlValue::Integer(u64::from(!value.truthy()))),
                next: operand.next,
                returned: false,
            })
        }
        TO_INTEGER_OP => {
            let operand = eval_term(data, position + 1, end, context, depth + 1)?;
            let value = operand.value.ok_or(KernelError::InvalidArgument)?;
            Ok(TermResult {
                value: Some(AmlValue::Integer(value.as_u64_lossy())),
                next: operand.next,
                returned: false,
            })
        }
        IF_OP => {
            let (content, block_end) = read_pkg_length(data, position + 1)?;
            if block_end > end {
                return Err(AmlError::BadPkgLength.into());
            }
            let predicate = eval_term(data, content, block_end, context, depth + 1)?;
            let predicate_value = predicate.value.unwrap_or(AmlValue::Integer(0));
            let (value, returned) = if predicate_value.truthy() {
                eval_block(data, predicate.next, block_end, context, depth + 1)?
            } else {
                (None, false)
            };
            let mut next = block_end;
            if next < end && data[next] == ELSE_OP {
                let (else_content, else_end) = read_pkg_length(data, next + 1)?;
                if else_end > end {
                    return Err(AmlError::BadPkgLength.into());
                }
                if !predicate_value.truthy() && !returned {
                    let (else_value, else_returned) =
                        eval_block(data, else_content, else_end, context, depth + 1)?;
                    return Ok(TermResult {
                        value: else_value.or(value),
                        next: else_end,
                        returned: else_returned,
                    });
                }
                next = else_end;
            }
            Ok(TermResult {
                value,
                next,
                returned,
            })
        }
        WHILE_OP => {
            let (content, block_end) = read_pkg_length(data, position + 1)?;
            if block_end > end {
                return Err(AmlError::BadPkgLength.into());
            }
            let mut iterations = 0u32;
            loop {
                if iterations >= MAX_WHILE_ITERATIONS {
                    return Err(AmlError::EvalLimit.into());
                }
                iterations += 1;
                let predicate = eval_term(data, content, block_end, context, depth + 1)?;
                let predicate_value = predicate.value.unwrap_or(AmlValue::Integer(0));
                if !predicate_value.truthy() {
                    break;
                }
                let (_, returned) =
                    eval_block(data, predicate.next, block_end, context, depth + 1)?;
                if returned {
                    return Ok(TermResult {
                        value: None,
                        next: block_end,
                        returned: true,
                    });
                }
            }
            Ok(TermResult {
                value: None,
                next: block_end,
                returned: false,
            })
        }
        NOOP_OP => Ok(TermResult {
            value: None,
            next: position + 1,
            returned: false,
        }),
        EXTENDED_PREFIX if position + 1 < end && data[position + 1] == DEBUG_OP => Ok(TermResult {
            value: None,
            next: position + 2,
            returned: false,
        }),
        _ => Err(AmlError::UnsupportedOpcode(opcode).into()),
    }
}

fn binary(opcode: u8, left: &AmlValue, right: &AmlValue) -> KernelResult<u64> {
    let left_value = left.as_u64_lossy();
    let right_value = right.as_u64_lossy();
    Ok(match opcode {
        ADD_OP => left_value.wrapping_add(right_value),
        SUBTRACT_OP => left_value.wrapping_sub(right_value),
        AND_OP => left_value & right_value,
        OR_OP => left_value | right_value,
        LAND_OP => u64::from(left.truthy() && right.truthy()),
        LOR_OP => u64::from(left.truthy() || right.truthy()),
        LEQUAL_OP => u64::from(left_value == right_value),
        LGREATER_OP => u64::from(left_value > right_value),
        LLESS_OP => u64::from(left_value < right_value),
        _ => return Err(KernelError::InvalidArgument),
    })
}

#[cfg(test)]
#[path = "aml_tests.rs"]
mod tests;
