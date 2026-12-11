use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::vec::Vec;

use kernel_core::mem::PhysAddr;
use kernel_core::mmio::{MmioAccess, MmioRegion};
use kernel_core::{KernelError, KernelResult};

use super::common;
use super::*;
use crate::virtio::{VirtioQueue, status};

static NEXT_PHYS: AtomicU64 = AtomicU64::new(0x5000_0000);

fn test_region(len: usize) -> MmioRegion {
    let phys = PhysAddr::new(NEXT_PHYS.fetch_add(0x10_0000, Ordering::Relaxed));
    MmioRegion::test_buffer(phys, len).unwrap()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Read {
        width: u8,
        offset: usize,
    },
    Write {
        width: u8,
        offset: usize,
        value: u64,
    },
}

/// In-memory MMIO backend that records every access and can emulate the
/// selected device-feature banks.
struct MockMmio {
    bytes: Vec<u8>,
    ops: RefCell<Vec<Op>>,
    banked_features: Option<u64>,
}

impl MockMmio {
    fn new(len: usize) -> Self {
        Self {
            bytes: vec![0; len],
            ops: RefCell::new(Vec::new()),
            banked_features: None,
        }
    }

    fn with_bytes(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.to_vec(),
            ops: RefCell::new(Vec::new()),
            banked_features: None,
        }
    }

    fn with_features(len: usize, features: u64) -> Self {
        let mut mock = Self::new(len);
        mock.banked_features = Some(features);
        mock
    }

    fn ops_snapshot(&self) -> Vec<Op> {
        self.ops.borrow().clone()
    }

    fn poke16(&mut self, offset: u16, value: u16) {
        self.bytes[offset as usize..offset as usize + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn peek16(&self, offset: u16) -> u16 {
        let base = offset as usize;
        u16::from_le_bytes([self.bytes[base], self.bytes[base + 1]])
    }

    fn peek32(&self, offset: u16) -> u32 {
        let base = offset as usize;
        u32::from_le_bytes([
            self.bytes[base],
            self.bytes[base + 1],
            self.bytes[base + 2],
            self.bytes[base + 3],
        ])
    }

    fn record_read(&self, width: u8, offset: usize) {
        self.ops.borrow_mut().push(Op::Read { width, offset });
    }

    fn record_write(&self, width: u8, offset: usize, value: u64) {
        self.ops.borrow_mut().push(Op::Write {
            width,
            offset,
            value,
        });
    }

    fn check(&self, offset: usize, width: usize) -> KernelResult<()> {
        let end = offset
            .checked_add(width)
            .ok_or(KernelError::InvalidArgument)?;
        if end > self.bytes.len() || !offset.is_multiple_of(width) {
            return Err(KernelError::InvalidArgument);
        }
        Ok(())
    }

    fn feature_select(&self) -> u32 {
        u32::from_le_bytes([
            self.bytes[usize::from(common::DEVICE_FEATURE_SELECT)],
            self.bytes[usize::from(common::DEVICE_FEATURE_SELECT) + 1],
            self.bytes[usize::from(common::DEVICE_FEATURE_SELECT) + 2],
            self.bytes[usize::from(common::DEVICE_FEATURE_SELECT) + 3],
        ])
    }
}

impl MmioAccess for MockMmio {
    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read_u8(&self, offset: usize) -> KernelResult<u8> {
        self.check(offset, 1)?;
        self.record_read(1, offset);
        Ok(self.bytes[offset])
    }

    fn read_u16(&self, offset: usize) -> KernelResult<u16> {
        self.check(offset, 2)?;
        self.record_read(2, offset);
        Ok(u16::from_le_bytes([
            self.bytes[offset],
            self.bytes[offset + 1],
        ]))
    }

    fn read_u32(&self, offset: usize) -> KernelResult<u32> {
        self.check(offset, 4)?;
        self.record_read(4, offset);
        if let Some(features) = self.banked_features
            && offset == usize::from(common::DEVICE_FEATURE)
        {
            return Ok(match self.feature_select() {
                0 => features as u32,
                1 => (features >> 32) as u32,
                _ => 0,
            });
        }
        Ok(self.peek32(offset as u16))
    }

    fn read_u64(&self, offset: usize) -> KernelResult<u64> {
        let low = self.read_u32(offset)?;
        let high = self.read_u32(offset + 4)?;
        Ok(u64::from(low) | (u64::from(high) << 32))
    }

    fn read_slice(&self, offset: usize, out: &mut [u8]) -> KernelResult<()> {
        self.check(offset, out.len())?;
        self.record_read(0, offset);
        out.copy_from_slice(&self.bytes[offset..offset + out.len()]);
        Ok(())
    }

    fn write_u8(&mut self, offset: usize, value: u8) -> KernelResult<()> {
        self.check(offset, 1)?;
        self.record_write(1, offset, u64::from(value));
        self.bytes[offset] = value;
        Ok(())
    }

    fn write_u16(&mut self, offset: usize, value: u16) -> KernelResult<()> {
        self.check(offset, 2)?;
        self.record_write(2, offset, u64::from(value));
        self.bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        Ok(())
    }

    fn write_u32(&mut self, offset: usize, value: u32) -> KernelResult<()> {
        self.check(offset, 4)?;
        self.record_write(4, offset, u64::from(value));
        self.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        Ok(())
    }

    fn write_u64(&mut self, offset: usize, value: u64) -> KernelResult<()> {
        self.check(offset, 8)?;
        self.record_write(8, offset, value);
        self.bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        Ok(())
    }

    fn write_slice(&mut self, offset: usize, data: &[u8]) -> KernelResult<()> {
        self.check(offset, data.len())?;
        self.record_write(0, offset, u64::from(data.len() as u32));
        self.bytes[offset..offset + data.len()].copy_from_slice(data);
        Ok(())
    }
}

fn transport_with_feature_bank(features: u64) -> ModernVirtioPci<MockMmio> {
    let common = MockMmio::with_features(usize::from(common::SIZE), features);
    let notify = MockMmio::new(4);
    ModernVirtioPci::from_capabilities(common, notify, None, None, 4).unwrap()
}

#[test]
fn feature_negotiation_sequences_select_and_features_ok() {
    let mut transport = transport_with_feature_bank(0x0000_0001_0000_0001);
    transport
        .set_status(status::ACKNOWLEDGE | status::DRIVER)
        .unwrap();
    let negotiated = transport
        .negotiate_features(crate::virtio::feature::VERSION_1 | 1, true)
        .unwrap();
    assert_eq!(negotiated, crate::virtio::feature::VERSION_1 | 1);
    assert_eq!(
        transport.status(),
        status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK
    );
    assert_eq!(transport.device_features(), 0x0000_0001_0000_0001);
    assert_eq!(transport.driver_features(), negotiated);

    let expected = vec![
        Op::Write {
            width: 1,
            offset: 0x14,
            value: u64::from(status::ACKNOWLEDGE | status::DRIVER),
        },
        Op::Write {
            width: 4,
            offset: 0x00,
            value: 0,
        },
        Op::Read {
            width: 4,
            offset: 0x04,
        },
        Op::Write {
            width: 4,
            offset: 0x00,
            value: 1,
        },
        Op::Read {
            width: 4,
            offset: 0x04,
        },
        Op::Write {
            width: 4,
            offset: 0x08,
            value: 0,
        },
        Op::Write {
            width: 4,
            offset: 0x0c,
            value: 1,
        },
        Op::Write {
            width: 4,
            offset: 0x08,
            value: 1,
        },
        Op::Write {
            width: 4,
            offset: 0x0c,
            value: 1,
        },
        Op::Write {
            width: 1,
            offset: 0x14,
            value: u64::from(status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK),
        },
        Op::Read {
            width: 1,
            offset: 0x14,
        },
    ];
    assert_eq!(transport.common().ops_snapshot(), expected);
}

#[test]
fn negotiation_rejects_missing_handshake_and_missing_version_1() {
    let mut transport = transport_with_feature_bank(0);
    assert_eq!(
        transport
            .negotiate_features(crate::virtio::feature::VERSION_1, true)
            .err(),
        Some(KernelError::InvalidArgument)
    );

    transport
        .set_status(status::ACKNOWLEDGE | status::DRIVER)
        .unwrap();
    assert_eq!(
        transport
            .negotiate_features(crate::virtio::feature::VERSION_1, true)
            .err(),
        Some(KernelError::NotSupported)
    );
    assert_eq!(transport.status(), status::ACKNOWLEDGE | status::DRIVER);
    assert_eq!(transport.driver_features(), 0);
}

#[test]
fn reset_and_status_are_polled_and_cached() {
    let mut transport = transport_with_feature_bank(0);
    transport.set_status(status::ACKNOWLEDGE).unwrap();
    assert_eq!(transport.read_status().unwrap(), status::ACKNOWLEDGE);
    transport.reset().unwrap();
    assert_eq!(transport.status(), 0);
    assert_eq!(transport.read_status().unwrap(), 0);
}

#[test]
fn queue_setup_programs_registers_and_notify_offset() {
    let mut common = MockMmio::new(usize::from(common::SIZE));
    common.poke16(common::NUM_QUEUES, 2);
    common.poke16(common::QUEUE_SIZE, 256);
    common.poke16(common::QUEUE_NOTIFY_OFF, 3);
    let notify = MockMmio::new(16);
    let mut transport = ModernVirtioPci::from_capabilities(common, notify, None, None, 4).unwrap();
    transport
        .set_status(status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK)
        .unwrap();

    let queue = VirtioQueue::new(
        0,
        8,
        PhysAddr::new(0x1000),
        PhysAddr::new(0x2000),
        PhysAddr::new(0x3000),
    )
    .unwrap();
    let split = transport.setup_queue(&queue).unwrap();
    assert_eq!(split.index(), 0);
    assert_eq!(split.size(), 8);
    assert_eq!(split.descriptor_table(), PhysAddr::new(0x1000));
    assert_eq!(split.avail_ring(), PhysAddr::new(0x2000));
    assert_eq!(split.used_ring(), PhysAddr::new(0x3000));
    assert_eq!(split.notify_offset(), 12);
    assert_eq!(split.layout(), queue.layout());

    {
        let common = transport.common();
        assert_eq!(common.peek16(common::QUEUE_SELECT), 0);
        assert_eq!(common.peek16(common::QUEUE_SIZE), 8);
        assert_eq!(common.peek32(common::QUEUE_DESC), 0x1000);
        assert_eq!(common.peek32(common::QUEUE_DESC + 4), 0);
        assert_eq!(common.peek32(common::QUEUE_AVAIL), 0x2000);
        assert_eq!(common.peek32(common::QUEUE_USED), 0x3000);
        assert_eq!(common.peek16(common::QUEUE_ENABLE), 1);
    }

    transport.notify(&split).unwrap();
    assert_eq!(transport.notify_region().peek16(12), 0);
    assert_eq!(
        transport.notify_region().ops_snapshot(),
        vec![Op::Write {
            width: 2,
            offset: 12,
            value: 0,
        }]
    );
}

#[test]
fn queue_max_size_selects_before_reading() {
    let mut common = MockMmio::new(usize::from(common::SIZE));
    common.poke16(common::NUM_QUEUES, 2);
    common.poke16(common::QUEUE_SIZE, 128);
    let mut transport =
        ModernVirtioPci::from_capabilities(common, MockMmio::new(4), None, None, 4).unwrap();
    assert_eq!(transport.queue_max_size(1).unwrap(), 128);
    assert_eq!(transport.common().peek16(common::QUEUE_SELECT), 1);
    assert_eq!(
        transport.queue_max_size(2).err(),
        Some(KernelError::NotFound)
    );
}

#[test]
fn queue_setup_rejects_invalid_state_and_geometry() {
    let mut common = MockMmio::new(usize::from(common::SIZE));
    common.poke16(common::NUM_QUEUES, 1);
    common.poke16(common::QUEUE_SIZE, 256);
    common.poke16(common::QUEUE_NOTIFY_OFF, 3);
    let mut transport =
        ModernVirtioPci::from_capabilities(common, MockMmio::new(16), None, None, 4).unwrap();
    let queue = VirtioQueue::new(
        0,
        8,
        PhysAddr::new(0x1000),
        PhysAddr::new(0x2000),
        PhysAddr::new(0x3000),
    )
    .unwrap();

    assert_eq!(
        transport.setup_queue(&queue).err(),
        Some(KernelError::InvalidArgument)
    );

    transport
        .set_status(status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK)
        .unwrap();
    let large = VirtioQueue::new(
        0,
        512,
        PhysAddr::new(0x10000),
        PhysAddr::new(0x20000),
        PhysAddr::new(0x30000),
    )
    .unwrap();
    assert_eq!(
        transport.setup_queue(&large).err(),
        Some(KernelError::InvalidArgument)
    );
    let missing = VirtioQueue::new(
        1,
        8,
        PhysAddr::new(0x1000),
        PhysAddr::new(0x2000),
        PhysAddr::new(0x3000),
    )
    .unwrap();
    assert_eq!(
        transport.setup_queue(&missing).err(),
        Some(KernelError::NotFound)
    );

    let mut overflow_common = MockMmio::new(usize::from(common::SIZE));
    overflow_common.poke16(common::NUM_QUEUES, 1);
    overflow_common.poke16(common::QUEUE_SIZE, 256);
    overflow_common.poke16(common::QUEUE_NOTIFY_OFF, 3);
    let mut overflow = ModernVirtioPci::from_capabilities(
        overflow_common,
        MockMmio::new(16),
        None,
        None,
        u32::MAX,
    )
    .unwrap();
    overflow
        .set_status(status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK)
        .unwrap();
    assert_eq!(
        overflow.setup_queue(&queue).err(),
        Some(KernelError::InvalidArgument)
    );
    assert_eq!(overflow.common().peek16(common::QUEUE_ENABLE), 0);
}

#[test]
fn device_config_uses_two_32_bit_accesses_for_u64() {
    let device = MockMmio::with_bytes(&[0x78, 0x56, 0x34, 0x12, 0xef, 0xcd, 0xab, 0x90]);
    let mut transport = ModernVirtioPci::from_capabilities(
        MockMmio::new(usize::from(common::SIZE)),
        MockMmio::new(4),
        None,
        Some(device),
        4,
    )
    .unwrap();

    assert_eq!(transport.device_config_len(), Some(8));
    assert_eq!(transport.read_device_config_u8(0).unwrap(), 0x78);
    assert_eq!(transport.read_device_config_u16(0).unwrap(), 0x5678);
    assert_eq!(transport.read_device_config_u32(0).unwrap(), 0x1234_5678);
    assert_eq!(
        transport.read_device_config_u64(0).unwrap(),
        0x90ab_cdef_1234_5678
    );
    assert_eq!(
        transport.device_region().unwrap().ops_snapshot(),
        vec![
            Op::Read {
                width: 1,
                offset: 0
            },
            Op::Read {
                width: 2,
                offset: 0
            },
            Op::Read {
                width: 4,
                offset: 0
            },
            Op::Read {
                width: 4,
                offset: 0
            },
            Op::Read {
                width: 4,
                offset: 4
            },
        ]
    );

    transport.write_device_config_u32(0, 0xaabb_ccdd).unwrap();
    assert_eq!(transport.read_device_config_u32(0).unwrap(), 0xaabb_ccdd);
    transport
        .write_device_config_u64(0, 0x0123_4567_89ab_cdef)
        .unwrap();
    assert_eq!(
        transport.read_device_config_u64(0).unwrap(),
        0x0123_4567_89ab_cdef
    );
    let mut bytes = [0u8; 2];
    transport.read_device_config_slice(0, &mut bytes).unwrap();
    assert_eq!(bytes, [0xef, 0xcd]);
}

#[test]
fn device_config_accessors_report_absent_capability() {
    let mut transport = ModernVirtioPci::from_capabilities(
        MockMmio::new(usize::from(common::SIZE)),
        MockMmio::new(4),
        None,
        None,
        4,
    )
    .unwrap();
    assert_eq!(transport.device_config_len(), None);
    assert_eq!(
        transport.read_device_config_u8(0).err(),
        Some(KernelError::NotFound)
    );
    assert_eq!(
        transport.write_device_config_u8(0, 0).err(),
        Some(KernelError::NotFound)
    );
}

#[test]
fn isr_is_read_when_present() {
    let mut transport = ModernVirtioPci::from_capabilities(
        MockMmio::new(usize::from(common::SIZE)),
        MockMmio::new(4),
        Some(MockMmio::with_bytes(&[1])),
        None,
        4,
    )
    .unwrap();
    assert!(transport.isr_present());
    assert_eq!(transport.read_isr().unwrap(), 1);
    assert_eq!(transport.ack_interrupt().unwrap(), 1);

    let mut absent = ModernVirtioPci::from_capabilities(
        MockMmio::new(usize::from(common::SIZE)),
        MockMmio::new(4),
        None,
        None,
        4,
    )
    .unwrap();
    assert!(!absent.isr_present());
    assert_eq!(absent.read_isr().unwrap(), 0);
}

#[test]
fn default_backend_accepts_test_windows() {
    let common = test_region(usize::from(common::SIZE));
    let notify = test_region(4);
    let transport: ModernVirtioPci =
        ModernVirtioPci::from_capabilities(common, notify, None, None, 4).unwrap();
    assert_eq!(transport.notify_off_multiplier(), 4);
    assert!(transport.common().read_u8(0).is_ok());
}

#[test]
fn from_capabilities_rejects_short_windows() {
    assert_eq!(
        ModernVirtioPci::from_capabilities(test_region(8), test_region(4), None, None, 4).err(),
        Some(KernelError::Corrupted)
    );
    assert_eq!(
        ModernVirtioPci::from_capabilities(
            test_region(usize::from(common::SIZE)),
            test_region(1),
            None,
            None,
            4
        )
        .err(),
        Some(KernelError::Corrupted)
    );
}
