use super::*;
use crate::virtio_gpu::codec::{GpuCommand, Response};
use crate::virtio_gpu::error::ResponseError;
use crate::virtio_gpu::protocol::MemEntry;

fn submit_command(mock: &mut MockGpu, command: &GpuCommand<'_>) -> ([u8; 512], u32) {
    let mut request = [0u8; 192];
    let mut response = [0u8; 512];
    let length = match command.encode(5, &mut request) {
        Ok(length) => length,
        Err(error) => panic!("encode failed: {error}"),
    };
    if let Err(error) = mock.submit(&request[..length], &mut response) {
        panic!("submit failed: {error}");
    }
    let used = match mock.poll_used() {
        Ok(Some(used)) => used,
        Ok(None) => panic!("mock did not complete"),
        Err(error) => panic!("poll failed: {error}"),
    };
    (response, used)
}

#[test]
fn display_info_is_written_with_all_sixteen_pmodes() {
    let mut mock = MockGpu::new();
    let (response, used) = submit_command(&mut mock, &GpuCommand::GetDisplayInfo);
    assert_eq!(used as usize, protocol::RESP_DISPLAY_INFO_SIZE);
    let decoded = match Response::parse(&response, used as usize) {
        Ok(response) => response,
        Err(error) => panic!("response rejected: {error}"),
    };
    let info = match decoded.display_info() {
        Ok(info) => info,
        Err(error) => panic!("display decode failed: {error}"),
    };
    assert_eq!(info.enabled_count(), 4);
    assert_eq!(
        info.scanout(1).map(|one| one.rect),
        Some(Rect::new(0, 0, 800, 600))
    );
    assert_eq!(info.scanout(4).map(|one| one.enabled), Some(0));
    assert_eq!(mock.command_count(), 1);
    assert_eq!(mock.completed_count(), 1);
    assert_eq!(mock.last_type(), cmd::GET_DISPLAY_INFO);
    assert_eq!(mock.last_fence(), 5);
}

#[test]
fn resource_commands_update_the_mock_model() {
    let mut mock = MockGpu::new();
    let create = GpuCommand::ResourceCreate2d {
        resource_id: 1,
        format: protocol::GpuFormat::B8G8R8A8Unorm,
        width: 16,
        height: 16,
    };
    let (response, used) = submit_command(&mut mock, &create);
    let decoded = match Response::parse(&response, used as usize) {
        Ok(response) => response,
        Err(error) => panic!("create response rejected: {error}"),
    };
    assert_eq!(decoded.expect_nodata(), Ok(()));
    assert_eq!(mock.resource_count(), 1);

    let entries = [MemEntry::new(0x1000, 1024)];
    let attach = GpuCommand::ResourceAttachBacking {
        resource_id: 1,
        entries: &entries,
    };
    let (response, used) = submit_command(&mut mock, &attach);
    let decoded = match Response::parse(&response, used as usize) {
        Ok(response) => response,
        Err(error) => panic!("attach response rejected: {error}"),
    };
    assert_eq!(decoded.expect_nodata(), Ok(()));

    let flush = GpuCommand::ResourceFlush {
        resource_id: 1,
        rect: Rect::new(0, 0, 16, 16),
    };
    let (response, used) = submit_command(&mut mock, &flush);
    let decoded = match Response::parse(&response, used as usize) {
        Ok(response) => response,
        Err(error) => panic!("flush response rejected: {error}"),
    };
    assert_eq!(decoded.expect_nodata(), Ok(()));

    let set = GpuCommand::SetScanout {
        scanout_id: 0,
        resource_id: 1,
        rect: Rect::new(0, 0, 16, 16),
    };
    let (response, used) = submit_command(&mut mock, &set);
    let decoded = match Response::parse(&response, used as usize) {
        Ok(response) => response,
        Err(error) => panic!("scanout response rejected: {error}"),
    };
    assert_eq!(decoded.expect_nodata(), Ok(()));

    let unref = GpuCommand::ResourceUnref { resource_id: 1 };
    let (response, used) = submit_command(&mut mock, &unref);
    let decoded = match Response::parse(&response, used as usize) {
        Ok(response) => response,
        Err(error) => panic!("unref response rejected: {error}"),
    };
    assert_eq!(decoded.expect_nodata(), Ok(()));
    assert_eq!(mock.resource_count(), 0);
}

#[test]
fn invalid_commands_return_device_errors() {
    let mut mock = MockGpu::new();
    let create = GpuCommand::ResourceCreate2d {
        resource_id: 1,
        format: protocol::GpuFormat::B8G8R8A8Unorm,
        width: 8,
        height: 8,
    };
    let _ = submit_command(&mut mock, &create);
    let duplicate = GpuCommand::ResourceCreate2d {
        resource_id: 1,
        format: protocol::GpuFormat::B8G8R8A8Unorm,
        width: 8,
        height: 8,
    };
    let (response, used) = submit_command(&mut mock, &duplicate);
    assert_eq!(
        Response::parse(&response, used as usize),
        Err(GpuError::Device(ResponseError::InvalidParameter))
    );

    let unknown = GpuCommand::ResourceFlush {
        resource_id: 99,
        rect: Rect::new(0, 0, 1, 1),
    };
    let (response, used) = submit_command(&mut mock, &unknown);
    assert_eq!(
        Response::parse(&response, used as usize),
        Err(GpuError::Device(ResponseError::InvalidResourceId))
    );

    let bad_scanout = GpuCommand::SetScanout {
        scanout_id: 16,
        resource_id: 0,
        rect: Rect::default(),
    };
    let (response, used) = submit_command(&mut mock, &bad_scanout);
    assert_eq!(
        Response::parse(&response, used as usize),
        Err(GpuError::Device(ResponseError::InvalidScanoutId))
    );

    let unknown_command = GpuCommand::GetCapset {
        capset_id: 0,
        capset_version: 0,
    };
    let (response, used) = submit_command(&mut mock, &unknown_command);
    assert_eq!(
        Response::parse(&response, used as usize),
        Err(GpuError::Device(ResponseError::InvalidParameter))
    );
}

#[test]
fn capset_info_round_trips() {
    let mut mock = MockGpu::new();
    let command = GpuCommand::GetCapsetInfo { capset_index: 2 };
    let (response, used) = submit_command(&mut mock, &command);
    let decoded = match Response::parse(&response, used as usize) {
        Ok(response) => response,
        Err(error) => panic!("capset response rejected: {error}"),
    };
    assert_eq!(
        decoded.capset_info(),
        Ok(crate::virtio_gpu::codec::CapsetInfo {
            id: 3,
            max_version: 1,
            max_size: 64
        })
    );
}

#[test]
fn faults_are_visible_to_the_caller() {
    let mut mock = MockGpu::new();
    let command = GpuCommand::GetDisplayInfo;
    let mut request = [0u8; 24];
    if let Err(error) = command.encode(5, &mut request) {
        panic!("encode failed: {error}");
    }
    let mut response = [0u8; 512];
    mock.set_fault(MockFault::UsedLenDelta(32));
    if let Err(error) = mock.submit(&request, &mut response) {
        panic!("submit failed: {error}");
    }
    assert_eq!(
        mock.poll_used(),
        Ok(Some(protocol::RESP_DISPLAY_INFO_SIZE as u32 + 32))
    );
    mock.set_fault(MockFault::NoCompletion);
    if let Err(error) = mock.submit(&request, &mut response) {
        panic!("submit failed: {error}");
    }
    assert_eq!(mock.poll_used(), Ok(None));
    assert_eq!(mock.submit(&request, &mut response), Err(GpuError::Busy));
}

#[test]
fn short_commands_are_rejected_without_touching_the_response() {
    let mut mock = MockGpu::new();
    let mut response = [0u8; 64];
    assert_eq!(
        mock.submit(&[0u8; 8], &mut response),
        Err(GpuError::TruncatedCommand {
            length: 8,
            minimum: CTRL_HDR_SIZE
        })
    );
    assert_eq!(mock.poll_used(), Ok(None));
}
