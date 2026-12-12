use alloc::vec;
use alloc::vec::Vec;

use kernel_core::KernelError;

use super::*;

fn pkg_len(content_len: usize) -> Vec<u8> {
    if content_len < 0x3f {
        vec![(content_len + 1) as u8]
    } else {
        let total = content_len + 2;
        assert!(total <= 0xfff);
        vec![0x40 | (total & 0x0f) as u8, ((total >> 4) & 0xff) as u8]
    }
}

fn with_pkg(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![opcode];
    out.extend_from_slice(&pkg_len(payload.len()));
    out.extend_from_slice(payload);
    out
}

fn name(object_name: &[u8], object: &[u8]) -> Vec<u8> {
    let mut out = vec![NAME_OP];
    out.extend_from_slice(object_name);
    out.extend_from_slice(object);
    out
}

fn package(elements: &[Vec<u8>]) -> Vec<u8> {
    let mut payload = vec![elements.len() as u8];
    for element in elements {
        payload.extend_from_slice(element);
    }
    with_pkg(PACKAGE_OP, &payload)
}

fn buffer(bytes: &[u8]) -> Vec<u8> {
    let mut payload = vec![0x0a, bytes.len() as u8];
    payload.extend_from_slice(bytes);
    with_pkg(BUFFER_OP, &payload)
}

fn byte(value: u8) -> Vec<u8> {
    vec![0x0a, value]
}

fn zero() -> Vec<u8> {
    vec![0x00]
}

fn one() -> Vec<u8> {
    vec![0x01]
}

fn method(object_name: &[u8], flags: u8, code: &[u8]) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(object_name);
    payload.push(flags);
    payload.extend_from_slice(code);
    with_pkg(METHOD_OP, &payload)
}

fn scope(object_name: &[u8], body: &[u8]) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(object_name);
    payload.extend_from_slice(body);
    with_pkg(SCOPE_OP, &payload)
}

fn device(object_name: &[u8], body: &[u8]) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(object_name);
    payload.extend_from_slice(body);
    let mut out = vec![EXTENDED_PREFIX, DEVICE_OP];
    out.extend_from_slice(&pkg_len(payload.len()));
    out.extend_from_slice(&payload);
    out
}

fn machine(aml: &[u8]) -> AmlMachine {
    AmlMachine::parse(aml, &[]).unwrap()
}

#[test]
fn parses_root_integer_name() {
    let aml = name(b"\\_FOO", &byte(42));
    let machine = machine(&aml);
    assert_eq!(machine.lookup("\\_FOO"), Some(&AmlValue::Integer(42)));
    assert!(machine.contains("_FOO"));
    assert_eq!(machine.len(), 1);
}

#[test]
fn parses_string_name() {
    let mut string = vec![0x0d];
    string.extend_from_slice(b"abc");
    string.push(0);
    let aml = name(b"\\_STR", &string);
    let machine = machine(&aml);
    assert_eq!(
        machine.lookup("\\_STR"),
        Some(&AmlValue::String(b"abc".to_vec()))
    );
}

#[test]
fn parses_nested_scope_device_and_crs() {
    let crs = name(b"_CRS", &buffer(&[0x47, 0x01, 0x00, 0x00]));
    let device = device(b"PCI0", &crs);
    let aml = scope(b"\\_SB_", &device);
    let machine = machine(&aml);
    assert!(machine.contains("\\_SB.PCI0._CRS"));
    assert_eq!(
        machine.crs("\\_SB.PCI0").unwrap(),
        AmlValue::Buffer(vec![0x47, 0x01, 0x00, 0x00])
    );
}

#[test]
fn parses_relative_name_inside_scope() {
    let aml = scope(b"\\_SB_", &name(b"FOO_", &one()));
    let machine = machine(&aml);
    assert_eq!(machine.lookup("\\_SB.FOO"), Some(&AmlValue::Integer(1)));
}

#[test]
fn parses_parent_prefix() {
    let inner = scope(b"^FOO_", &name(b"BAR_", &one()));
    let aml = scope(b"\\_SB_", &inner);
    let machine = machine(&aml);
    assert!(machine.contains("\\FOO.BAR"));
}

#[test]
fn parses_multi_name_prefix() {
    let mut name_string = vec![0x5c, MULTI_NAME_PREFIX, 3];
    name_string.extend_from_slice(b"_SB_");
    name_string.extend_from_slice(b"PCI0");
    name_string.extend_from_slice(b"_CRS");
    let mut aml = vec![NAME_OP];
    aml.extend_from_slice(&name_string);
    aml.extend_from_slice(&buffer(&[0x00]));
    let machine = machine(&aml);
    assert!(machine.contains("\\_SB.PCI0._CRS"));
}

#[test]
fn s5_package_returns_sleep_type() {
    let aml = name(b"\\_S5_", &package(&[byte(5), zero()]));
    let machine = machine(&aml);
    assert_eq!(machine.s5_sleep_type().unwrap(), 5);
}

#[test]
fn s5_method_returns_sleep_type() {
    let mut code = vec![RETURN_OP];
    code.extend_from_slice(&package(&[byte(4), zero()]));
    let aml = method(b"_S5_", 0, &code);
    let machine = machine(&aml);
    assert_eq!(machine.s5_sleep_type().unwrap(), 4);
}

#[test]
fn s5_missing_is_an_error() {
    let machine = machine(&name(b"\\_FOO", &one()));
    assert_eq!(machine.s5_sleep_type().err(), Some(KernelError::NotFound));
}

#[test]
fn evaluates_prt_package_of_packages() {
    let entry = package(&[byte(0xff), byte(1), zero(), zero()]);
    let aml = name(b"\\_PRT", &package(&[entry]));
    let machine = machine(&aml);
    let value = machine.prt("\\").unwrap();
    assert_eq!(value.as_package().unwrap().len(), 1);
}

#[test]
fn method_returns_argument() {
    let code = vec![RETURN_OP, 0x6a];
    let aml = device(b"PCI0", &method(b"_DSM", 0, &code));
    let machine = machine(&scope(b"\\_SB_", &aml));
    let value = machine.dsm("\\_SB.PCI0", [0u8; 16], 1, 7, &[]).unwrap();
    assert_eq!(value, AmlValue::Integer(7));
}

#[test]
fn if_true_runs_then_branch() {
    let mut then_payload = one();
    then_payload.extend_from_slice(&[RETURN_OP, 0x0a, 7]);
    let mut code = with_pkg(IF_OP, &then_payload);
    code.extend_from_slice(&with_pkg(ELSE_OP, &[RETURN_OP, 0x0a, 9]));
    let aml = method(b"_TST", 0, &code);
    let machine = machine(&aml);
    assert_eq!(
        machine.evaluate("\\_TST", &[]).unwrap(),
        AmlValue::Integer(7)
    );
}

#[test]
fn if_false_runs_else_branch() {
    let mut then_payload = zero();
    then_payload.extend_from_slice(&[RETURN_OP, 0x0a, 7]);
    let mut code = with_pkg(IF_OP, &then_payload);
    code.extend_from_slice(&with_pkg(ELSE_OP, &[RETURN_OP, 0x0a, 9]));
    let aml = method(b"_TST", 0, &code);
    let machine = machine(&aml);
    assert_eq!(
        machine.evaluate("\\_TST", &[]).unwrap(),
        AmlValue::Integer(9)
    );
}

#[test]
fn while_loop_updates_local() {
    let mut code = vec![STORE_OP, 0x00, 0x60];
    let mut while_payload = vec![LLESS_OP, 0x60, 0x0a, 0x03];
    while_payload.extend_from_slice(&[INCREMENT_OP, 0x60]);
    code.extend_from_slice(&with_pkg(WHILE_OP, &while_payload));
    code.extend_from_slice(&[RETURN_OP, 0x60]);
    let aml = method(b"_TST", 0, &code);
    let machine = machine(&aml);
    assert_eq!(
        machine.evaluate("\\_TST", &[]).unwrap(),
        AmlValue::Integer(3)
    );
}

#[test]
fn evaluates_arithmetic_and_logic() {
    let mut code = vec![RETURN_OP, ADD_OP, 0x0a, 2, 0x0a, 3];
    let aml = method(b"_ADD", 0, &code);
    let table = machine(&aml);
    assert_eq!(table.evaluate("\\_ADD", &[]).unwrap(), AmlValue::Integer(5));

    code = vec![RETURN_OP, LEQUAL_OP, 0x01, 0x01];
    let aml = method(b"_EQ_", 0, &code);
    let table = machine(&aml);
    assert_eq!(table.evaluate("\\_EQ_", &[]).unwrap(), AmlValue::Integer(1));
}

#[test]
fn duplicate_name_last_definition_wins() {
    let mut aml = name(b"\\_FOO", &one());
    aml.extend_from_slice(&name(b"\\_FOO", &byte(2)));
    let machine = machine(&aml);
    assert_eq!(machine.lookup("\\_FOO"), Some(&AmlValue::Integer(2)));
}

#[test]
fn rejects_truncated_bytecode() {
    let aml = vec![NAME_OP, 0x5c, b'_'];
    assert_eq!(
        AmlMachine::parse(&aml, &[]).err(),
        Some(KernelError::Corrupted)
    );
}

#[test]
fn rejects_bad_name() {
    let aml = name(b"ab!_", &one());
    assert_eq!(
        AmlMachine::parse(&aml, &[]).err(),
        Some(KernelError::Corrupted)
    );
}

#[test]
fn rejects_bad_package_length() {
    let aml = name(b"\\_PKG", &[PACKAGE_OP, 0x3f, 0x00]);
    assert_eq!(
        AmlMachine::parse(&aml, &[]).err(),
        Some(KernelError::Corrupted)
    );
}

#[test]
fn rejects_truncated_package_elements() {
    let mut payload = vec![3];
    payload.extend_from_slice(&one());
    let aml = name(b"\\_PKG", &with_pkg(PACKAGE_OP, &payload));
    assert_eq!(
        AmlMachine::parse(&aml, &[]).err(),
        Some(KernelError::Corrupted)
    );
}

#[test]
fn rejects_unsupported_method_opcode() {
    let aml = method(b"_TST", 0, &[0x5b, 0x99]);
    let machine = machine(&aml);
    assert_eq!(
        machine.evaluate("\\_TST", &[]).err(),
        Some(KernelError::NotSupported)
    );
}

#[test]
fn rejects_namespace_depth_limit() {
    let mut aml = name(b"AAA0", &one());
    for _ in 0..40 {
        aml = scope(b"AAAA", &aml);
    }
    assert_eq!(
        AmlMachine::parse(&aml, &[]).err(),
        Some(KernelError::NoMemory)
    );
}

#[test]
fn normalizes_dotted_paths() {
    assert_eq!(normalize_path("_s5"), "\\_S5_");
    assert_eq!(normalize_path("\\_SB.PCI0"), "\\_SB_.PCI0");
    assert_eq!(normalize_path("\\"), "\\");
    assert_eq!(normalize_path("_SB_.PCI0._CRS"), "\\_SB_.PCI0._CRS");
}

#[test]
fn parses_ssdt_overrides() {
    let dsdt = name(b"\\_FOO", &one());
    let ssdt = name(b"\\_FOO", &byte(2));
    let machine = AmlMachine::parse(&dsdt, &[&ssdt]).unwrap();
    assert_eq!(machine.lookup("\\_FOO"), Some(&AmlValue::Integer(2)));
}
