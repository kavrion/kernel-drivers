use super::*;
use crate::virtio_gpu::mock::{MockFault, MockGpu};
use crate::virtio_gpu::protocol::{MAX_SCANOUTS, QUEUE_CONTROL, cmd};

fn spec(width: u32, height: u32) -> ResourceSpec {
    match ResourceSpec::new(width, height, GpuFormat::B8G8R8A8Unorm) {
        Ok(spec) => spec,
        Err(error) => panic!("test spec rejected: {error}"),
    }
}

fn driver() -> VirtioGpu2D<MockGpu> {
    match VirtioGpu2D::new(MockGpu::new(), 4) {
        Ok(driver) => driver,
        Err(error) => panic!("driver rejected: {error}"),
    }
}

fn create_attached(driver: &mut VirtioGpu2D<MockGpu>, width: u32, height: u32) -> u32 {
    let spec = spec(width, height);
    let id = match driver.create_resource(spec) {
        Ok(id) => id,
        Err(error) => panic!("create failed: {error}"),
    };
    let entry = [MemEntry::new(0x10_0000, spec.byte_len())];
    if let Err(error) = driver.attach_backing(id, &entry, spec.pitch()) {
        panic!("attach failed: {error}");
    }
    id
}

#[test]
fn display_info_comes_from_the_device() {
    let mut driver = driver();
    let info = match driver.get_display_info() {
        Ok(info) => info,
        Err(error) => panic!("display info failed: {error}"),
    };
    assert_eq!(info.enabled_count(), 4);
    assert_eq!(
        info.scanout(0).map(|scanout| scanout.rect),
        Some(Rect::new(0, 0, 1024, 768))
    );
    assert_eq!(
        info.scanout(3).map(|scanout| scanout.rect),
        Some(Rect::new(0, 0, 1280, 720))
    );
    assert_eq!(
        info.scanout(4).map(|scanout| scanout.is_enabled()),
        Some(false)
    );
    assert_eq!(driver.queue().command_count(), 1);
    assert_eq!(driver.queue().last_fence(), 1);
    assert_eq!(driver.in_flight(), None);
}

#[test]
fn resource_lifecycle_updates_bookkeeping_only_on_success() {
    let mut driver = driver();
    let id = create_attached(&mut driver, 64, 32);
    assert_eq!(id, 1);
    assert_eq!(driver.resource_count(), 1);
    let resource = match driver.resource(id) {
        Some(resource) => resource,
        None => panic!("resource missing"),
    };
    assert_eq!(resource.spec(), spec(64, 32));
    assert_eq!(resource.backing().map(|backing| backing.pitch()), Some(256));
    assert_eq!(
        resource.backing().map(|backing| backing.total_len()),
        Some(8192)
    );

    assert_eq!(driver.flush(id, Rect::new(0, 0, 64, 32)), Ok(()));
    assert_eq!(
        driver.transfer_to_host(id, Rect::new(0, 0, 16, 16), 0),
        Ok(())
    );
    assert_eq!(driver.set_scanout(0, id), Ok(()));
    assert_eq!(driver.scanout(0), Some(id));
    assert_eq!(driver.set_scanout(0, 0), Ok(()));
    assert_eq!(driver.scanout(0), None);
    assert_eq!(driver.destroy_resource(id), Ok(()));
    assert_eq!(driver.resource_count(), 0);
    assert_eq!(driver.resource(id), None);
}

#[test]
fn destroy_clears_scanouts_and_detach_restores_state() {
    let mut driver = driver();
    let id = create_attached(&mut driver, 16, 16);
    assert_eq!(driver.set_scanout(1, id), Ok(()));
    assert_eq!(driver.detach_backing(id), Ok(()));
    assert_eq!(driver.detach_backing(id), Err(GpuError::NotAttached(id)));
    assert_eq!(
        driver.flush(id, Rect::new(0, 0, 16, 16)),
        Err(GpuError::NotAttached(id))
    );
    assert_eq!(driver.set_scanout(2, id), Ok(()));
    assert_eq!(driver.destroy_resource(id), Ok(()));
    assert_eq!(driver.scanout(1), None);
    assert_eq!(driver.scanout(2), None);
}

#[test]
fn backing_pitch_bounds_and_entries_are_validated() {
    let mut driver = driver();
    let id = match driver.create_resource(spec(4, 4)) {
        Ok(id) => id,
        Err(error) => panic!("create failed: {error}"),
    };
    assert_eq!(
        driver.attach_backing(id, &[MemEntry::new(0x1000, 64)], 8),
        Err(GpuError::PitchMismatch {
            expected: 16,
            actual: 8
        })
    );
    assert_eq!(
        driver.attach_backing(id, &[MemEntry::new(0x1000, 63)], 16),
        Err(GpuError::BackingTooSmall {
            required: 64,
            provided: 63
        })
    );
    assert_eq!(
        driver.flush(id, Rect::new(0, 0, 4, 4)),
        Err(GpuError::NotAttached(id))
    );
    assert_eq!(
        driver.transfer_to_host(id, Rect::new(0, 0, 4, 4), 0),
        Err(GpuError::NotAttached(id))
    );
    assert_eq!(
        driver.attach_backing(id, &[MemEntry::new(0x1000, 64)], 16),
        Ok(())
    );
    assert_eq!(
        driver.attach_backing(id, &[MemEntry::new(0x2000, 64)], 16),
        Err(GpuError::AlreadyAttached(id))
    );
    assert_eq!(
        driver.flush(id, Rect::new(0, 0, 5, 4)),
        Err(GpuError::InvalidRect)
    );
    assert_eq!(
        driver.transfer_to_host(id, Rect::new(0, 0, 4, 4), 3),
        Err(GpuError::InvalidOffset(3))
    );
    assert_eq!(
        driver.transfer_to_host(id, Rect::new(0, 0, 4, 4), 32),
        Err(GpuError::TransferOutOfBounds)
    );
}

#[test]
fn scanout_and_resource_errors_are_typed() {
    let mut driver = driver();
    let id = create_attached(&mut driver, 8, 8);
    assert_eq!(driver.set_scanout(4, id), Err(GpuError::InvalidScanout(4)));
    assert_eq!(
        driver.set_scanout(0, 99),
        Err(GpuError::ResourceNotFound(99))
    );
    assert_eq!(
        driver.flush(99, Rect::new(0, 0, 1, 1)),
        Err(GpuError::ResourceNotFound(99))
    );
    assert_eq!(
        driver.destroy_resource(99),
        Err(GpuError::ResourceNotFound(99))
    );
    assert_eq!(
        driver.detach_backing(99),
        Err(GpuError::ResourceNotFound(99))
    );
    assert_eq!(driver.destroy_resource(id), Ok(()));
    assert_eq!(
        driver.destroy_resource(id),
        Err(GpuError::ResourceNotFound(id))
    );
}

#[test]
fn resource_table_exhaustion_is_reported() {
    let mut driver = driver();
    for index in 0..crate::virtio_gpu::resource::MAX_RESOURCES {
        match driver.create_resource(spec(1, 1)) {
            Ok(id) => assert_eq!(id as usize, index + 1),
            Err(error) => panic!("create {index} failed: {error}"),
        }
    }
    assert_eq!(
        driver.create_resource(spec(1, 1)),
        Err(GpuError::NoFreeResource)
    );
}

#[test]
fn fences_increase_and_busy_state_is_visible() {
    let mut driver = driver();
    assert!(driver.get_display_info().is_ok());
    assert_eq!(driver.queue().last_fence(), 1);
    assert!(driver.get_capset_info(0).is_ok());
    assert_eq!(driver.queue().last_fence(), 2);
    assert_eq!(driver.in_flight(), None);
}

#[test]
fn device_error_response_rolls_back_the_created_resource() {
    let mut driver = driver();
    driver
        .queue_mut()
        .set_fault(MockFault::ResponseType(resp::ERR_OUT_OF_MEMORY));
    assert_eq!(
        driver.create_resource(spec(4, 4)),
        Err(GpuError::Device(
            crate::virtio_gpu::error::ResponseError::OutOfMemory
        ))
    );
    assert_eq!(driver.resource_count(), 0);
    assert_eq!(driver.in_flight(), None);
}

#[test]
fn truncated_oversized_and_wrong_fence_responses_are_rejected() {
    let mut driver = driver();
    driver.queue_mut().set_fault(MockFault::UsedLenDelta(-400));
    assert_eq!(
        driver.get_display_info(),
        Err(GpuError::TruncatedResponse {
            used: 8,
            minimum: 24
        })
    );
    assert_eq!(driver.in_flight(), None);

    driver.queue_mut().set_fault(MockFault::UsedLenDelta(100));
    assert_eq!(
        driver.get_display_info(),
        Err(GpuError::OversizedResponse {
            used: RESP_DISPLAY_INFO_SIZE + 100,
            capacity: MAX_RESPONSE_BYTES
        })
    );
    assert_eq!(driver.in_flight(), None);

    driver.queue_mut().set_fault(MockFault::WrongFence);
    assert_eq!(
        driver.get_display_info(),
        Err(GpuError::FenceMismatch {
            expected: 3,
            actual: 4
        })
    );
    assert_eq!(driver.in_flight(), None);
    assert_eq!(driver.queue().command_count(), 3);
}

#[test]
fn timeout_keeps_the_driver_busy_until_recovery() {
    let queue = MockGpu::new();
    let mut driver = match VirtioGpu2D::with_poll_limit(queue, 4, 2) {
        Ok(driver) => driver,
        Err(error) => panic!("driver rejected: {error}"),
    };
    driver.queue_mut().set_fault(MockFault::NoCompletion);
    assert_eq!(driver.get_display_info(), Err(GpuError::Timeout));
    assert_eq!(driver.in_flight(), Some(1));
    assert_eq!(driver.create_resource(spec(4, 4)), Err(GpuError::Busy));
    assert_eq!(driver.queue().command_count(), 1);
}

#[test]
fn invalid_configuration_is_rejected() {
    assert_eq!(
        VirtioGpu2D::new(MockGpu::new(), 0).err(),
        Some(GpuError::InvalidScanoutCount(0))
    );
    assert_eq!(
        VirtioGpu2D::new(MockGpu::new(), (MAX_SCANOUTS + 1) as u32).err(),
        Some(GpuError::InvalidScanoutCount((MAX_SCANOUTS + 1) as u32))
    );
    assert_eq!(
        VirtioGpu2D::with_poll_limit(MockGpu::new(), 4, 0).err(),
        Some(GpuError::InvalidPollLimit)
    );
    assert_eq!((MAX_COMMAND_BYTES, MAX_RESPONSE_BYTES), (160, 408));
    assert_eq!(QUEUE_CONTROL, 0);
    assert_eq!(cmd::GET_DISPLAY_INFO, 0x0100);
}
