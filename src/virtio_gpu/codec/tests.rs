use super::*;
use crate::virtio_gpu::error::GpuError;
use crate::virtio_gpu::protocol;
use crate::virtio_gpu::protocol::*;

use crate::virtio_gpu::error::ResponseError;

fn bytes_at<const N: usize>(buffer: &[u8], offset: usize) -> [u8; N] {
    match buffer.get(offset..offset + N) {
        Some(slice) => match slice.try_into() {
            Ok(array) => array,
            Err(_) => panic!("slice has the wrong length"),
        },
        None => panic!("buffer too short at {offset}"),
    }
}

fn u32_at(buffer: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes_at::<4>(buffer, offset))
}

fn u64_at(buffer: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes_at::<8>(buffer, offset))
}

fn header_buffer(type_: u32, flags: u32, fence: u64) -> [u8; CTRL_HDR_SIZE] {
    let mut buffer = [0u8; CTRL_HDR_SIZE];
    let mut writer = Writer::new(&mut buffer);
    if let Err(error) = writer
        .u32(type_)
        .and_then(|()| writer.u32(flags))
        .and_then(|()| writer.u64(fence))
        .and_then(|()| writer.u32(0))
        .and_then(|()| writer.u8(0))
        .and_then(|()| writer.bytes(&[0, 0, 0]))
    {
        panic!("header encode failed: {error}");
    }
    buffer
}

#[test]
fn get_display_info_encodes_the_control_header() {
    let mut buffer = [0u8; 24];
    let command = GpuCommand::GetDisplayInfo;
    assert_eq!(command.command_type(), cmd::GET_DISPLAY_INFO);
    assert_eq!(command.response_type(), resp::OK_DISPLAY_INFO);
    assert_eq!(command.encoded_len(), 24);
    assert_eq!(command.encode(0, &mut buffer), Ok(24));

    assert_eq!(u32_at(&buffer, 0), cmd::GET_DISPLAY_INFO);
    assert_eq!(u32_at(&buffer, 4), 0);
    assert_eq!(u64_at(&buffer, 8), 0);
    assert_eq!(u32_at(&buffer, 16), 0);
    assert_eq!(buffer[20..24], [0, 0, 0, 0]);
}

#[test]
fn fenced_commands_set_the_flag_and_echo_the_id() {
    let mut buffer = [0u8; 24];
    let command = GpuCommand::GetDisplayInfo;
    assert_eq!(command.encode(0x1122_3344_5566_7788, &mut buffer), Ok(24));
    assert_eq!(u32_at(&buffer, 4), FLAG_FENCE);
    assert_eq!(u64_at(&buffer, 8), 0x1122_3344_5566_7788);
}

#[test]
fn create_and_transfer_commands_match_the_wire_layout() {
    let command = GpuCommand::ResourceCreate2d {
        resource_id: 9,
        format: GpuFormat::R8G8B8A8Unorm,
        width: 1920,
        height: 1080,
    };
    let mut buffer = [0u8; RESOURCE_CREATE_2D_SIZE];
    assert_eq!(command.encoded_len(), RESOURCE_CREATE_2D_SIZE);
    assert_eq!(command.encode(1, &mut buffer), Ok(40));
    assert_eq!(u32_at(&buffer, 0), cmd::RESOURCE_CREATE_2D);
    assert_eq!(u32_at(&buffer, 24), 9);
    assert_eq!(u32_at(&buffer, 28), GpuFormat::R8G8B8A8Unorm.raw());
    assert_eq!(u32_at(&buffer, 32), 1920);
    assert_eq!(u32_at(&buffer, 36), 1080);

    let command = GpuCommand::TransferToHost2d {
        resource_id: 9,
        rect: protocol::Rect::new(1, 2, 30, 40),
        offset: 0x1000,
    };
    let mut buffer = [0u8; TRANSFER_TO_HOST_2D_SIZE];
    assert_eq!(command.encode(1, &mut buffer), Ok(56));
    assert_eq!(u32_at(&buffer, 0), cmd::TRANSFER_TO_HOST_2D);
    assert_eq!(u32_at(&buffer, 24), 1);
    assert_eq!(u32_at(&buffer, 28), 2);
    assert_eq!(u32_at(&buffer, 32), 30);
    assert_eq!(u32_at(&buffer, 36), 40);
    assert_eq!(u64_at(&buffer, 40), 0x1000);
    assert_eq!(u32_at(&buffer, 48), 9);
    assert_eq!(u32_at(&buffer, 52), 0);
}

#[test]
fn attach_backing_encodes_entries_after_the_header() {
    let entries = [MemEntry::new(0x1000, 128), MemEntry::new(0x2000, 256)];
    let command = GpuCommand::ResourceAttachBacking {
        resource_id: 4,
        entries: &entries,
    };
    let mut buffer = [0u8; 64];
    assert_eq!(command.encoded_len(), 64);
    assert_eq!(command.encode(3, &mut buffer), Ok(64));
    assert_eq!(u32_at(&buffer, 0), cmd::RESOURCE_ATTACH_BACKING);
    assert_eq!(u32_at(&buffer, 24), 4);
    assert_eq!(u32_at(&buffer, 28), 2);
    assert_eq!(u64_at(&buffer, 32), 0x1000);
    assert_eq!(u32_at(&buffer, 40), 128);
    assert_eq!(u32_at(&buffer, 44), 0);
    assert_eq!(u64_at(&buffer, 48), 0x2000);
    assert_eq!(u32_at(&buffer, 56), 256);
    assert_eq!(u32_at(&buffer, 60), 0);
}

#[test]
fn every_command_reports_the_expected_response_and_length() {
    let entry = [MemEntry::ZERO];
    let rect = protocol::Rect::new(0, 0, 1, 1);
    let commands = [
        (
            GpuCommand::ResourceUnref { resource_id: 1 },
            cmd::RESOURCE_UNREF,
            resp::OK_NODATA,
            RESOURCE_UNREF_SIZE,
        ),
        (
            GpuCommand::SetScanout {
                scanout_id: 0,
                resource_id: 1,
                rect,
            },
            cmd::SET_SCANOUT,
            resp::OK_NODATA,
            SET_SCANOUT_SIZE,
        ),
        (
            GpuCommand::ResourceFlush {
                resource_id: 1,
                rect,
            },
            cmd::RESOURCE_FLUSH,
            resp::OK_NODATA,
            RESOURCE_FLUSH_SIZE,
        ),
        (
            GpuCommand::ResourceDetachBacking { resource_id: 1 },
            cmd::RESOURCE_DETACH_BACKING,
            resp::OK_NODATA,
            protocol::DETACH_BACKING_SIZE,
        ),
        (
            GpuCommand::GetCapsetInfo { capset_index: 0 },
            cmd::GET_CAPSET_INFO,
            resp::OK_CAPSET_INFO,
            GET_CAPSET_INFO_SIZE,
        ),
        (
            GpuCommand::GetCapset {
                capset_id: 1,
                capset_version: 1,
            },
            cmd::GET_CAPSET,
            resp::OK_CAPSET,
            GET_CAPSET_SIZE,
        ),
        (
            GpuCommand::ResourceAttachBacking {
                resource_id: 1,
                entries: &entry,
            },
            cmd::RESOURCE_ATTACH_BACKING,
            resp::OK_NODATA,
            48,
        ),
    ];
    let mut scratch = [0u8; 64];
    for (command, type_, response, length) in commands {
        assert_eq!(command.command_type(), type_);
        assert_eq!(command.response_type(), response);
        assert_eq!(command.encoded_len(), length);
        assert_eq!(command.encode(1, &mut scratch), Ok(length));
    }
}

#[test]
fn encoding_rejects_small_buffers() {
    let command = GpuCommand::GetDisplayInfo;
    let mut buffer = [0u8; 23];
    assert_eq!(
        command.encode(1, &mut buffer),
        Err(GpuError::BufferTooSmall {
            needed: 24,
            provided: 23
        })
    );

    let entries = [MemEntry::new(0x1000, 4)];
    let command = GpuCommand::ResourceAttachBacking {
        resource_id: 1,
        entries: &entries,
    };
    let mut buffer = [0u8; 47];
    assert_eq!(
        command.encode(1, &mut buffer),
        Err(GpuError::BufferTooSmall {
            needed: 48,
            provided: 47
        })
    );
}

#[test]
fn display_info_decodes_every_pmode() {
    let mut buffer = [0u8; protocol::RESP_DISPLAY_INFO_SIZE];
    buffer[..CTRL_HDR_SIZE].copy_from_slice(&header_buffer(
        resp::OK_DISPLAY_INFO,
        FLAG_FENCE,
        0x42,
    ));
    let mut writer = Writer::new(&mut buffer[CTRL_HDR_SIZE..]);
    for index in 0..MAX_SCANOUTS {
        let width = 640 + index as u32;
        if let Err(error) = writer
            .u32(0)
            .and_then(|()| writer.u32(0))
            .and_then(|()| writer.u32(width))
            .and_then(|()| writer.u32(480))
            .and_then(|()| writer.u32(u32::from(index < 2)))
            .and_then(|()| writer.u32(0))
        {
            panic!("payload encode failed: {error}");
        }
    }

    let response = match Response::parse(&buffer, buffer.len()) {
        Ok(response) => response,
        Err(error) => panic!("response rejected: {error}"),
    };
    assert_eq!(response.used_len(), protocol::RESP_DISPLAY_INFO_SIZE);
    assert_eq!(response.header().type_, resp::OK_DISPLAY_INFO);
    assert_eq!(response.expect_fence(0x42), Ok(()));
    let info = match response.display_info() {
        Ok(info) => info,
        Err(error) => panic!("display decode failed: {error}"),
    };
    assert_eq!(info.enabled_count(), 2);
    assert_eq!(
        info.scanout(0).map(|scanout| scanout.rect),
        Some(protocol::Rect::new(0, 0, 640, 480))
    );
    assert_eq!(
        info.scanout(15).map(|scanout| scanout.rect),
        Some(protocol::Rect::new(0, 0, 655, 480))
    );
    assert_eq!(info.scanout(16), None);
    assert_eq!(info.scanout(2).map(DisplayOne::is_enabled), Some(false));
}

#[test]
fn truncated_oversized_and_malformed_responses_are_rejected() {
    let header = header_buffer(resp::OK_DISPLAY_INFO, 0, 0);
    assert_eq!(
        Response::parse(&header, 23),
        Err(GpuError::TruncatedResponse {
            used: 23,
            minimum: 24
        })
    );
    assert_eq!(
        Response::parse(&header, 25),
        Err(GpuError::OversizedResponse {
            used: 25,
            capacity: 24
        })
    );

    let mut buffer = [0u8; protocol::RESP_DISPLAY_INFO_SIZE];
    buffer[..CTRL_HDR_SIZE].copy_from_slice(&header);
    let response = match Response::parse(&buffer, buffer.len() - 1) {
        Ok(response) => response,
        Err(error) => panic!("truncated payload rejected too early: {error}"),
    };
    assert_eq!(
        response.display_info(),
        Err(GpuError::TruncatedPayload {
            actual: protocol::RESP_DISPLAY_INFO_SIZE - 1 - CTRL_HDR_SIZE,
            minimum: MAX_SCANOUTS * DISPLAY_ONE_SIZE
        })
    );
}

#[test]
fn device_error_responses_are_mapped_before_payload_access() {
    let cases = [
        (resp::ERR_UNSPEC, ResponseError::Unspecified),
        (resp::ERR_OUT_OF_MEMORY, ResponseError::OutOfMemory),
        (
            resp::ERR_INVALID_SCANOUT_ID,
            ResponseError::InvalidScanoutId,
        ),
        (
            resp::ERR_INVALID_RESOURCE_ID,
            ResponseError::InvalidResourceId,
        ),
        (
            resp::ERR_INVALID_CONTEXT_ID,
            ResponseError::InvalidContextId,
        ),
        (resp::ERR_INVALID_PARAMETER, ResponseError::InvalidParameter),
        (0x12fe, ResponseError::Unknown(0x12fe)),
    ];
    for (type_, expected) in cases {
        let buffer = header_buffer(type_, 0, 0);
        assert_eq!(
            Response::parse(&buffer, buffer.len()),
            Err(GpuError::Device(expected))
        );
    }
}

#[test]
fn response_type_and_fence_are_checked() {
    let buffer = header_buffer(resp::OK_NODATA, FLAG_FENCE, 7);
    let response = match Response::parse(&buffer, buffer.len()) {
        Ok(response) => response,
        Err(error) => panic!("response rejected: {error}"),
    };
    assert_eq!(response.expect_nodata(), Ok(()));
    assert_eq!(
        response.expect_type(resp::OK_DISPLAY_INFO),
        Err(GpuError::UnexpectedResponse {
            expected: resp::OK_DISPLAY_INFO,
            actual: resp::OK_NODATA
        })
    );
    assert_eq!(response.expect_fence(7), Ok(()));
    assert_eq!(
        response.expect_fence(8),
        Err(GpuError::FenceMismatch {
            expected: 8,
            actual: 7
        })
    );

    let buffer = header_buffer(resp::OK_NODATA, 0, 7);
    let response = match Response::parse(&buffer, buffer.len()) {
        Ok(response) => response,
        Err(error) => panic!("response rejected: {error}"),
    };
    assert_eq!(response.expect_fence(7), Err(GpuError::MissingFence));
}

#[test]
fn capset_info_and_capset_data_are_bounded() {
    let mut buffer = [0u8; 40];
    buffer[..CTRL_HDR_SIZE].copy_from_slice(&header_buffer(resp::OK_CAPSET_INFO, 0, 0));
    let mut writer = Writer::new(&mut buffer[CTRL_HDR_SIZE..]);
    if let Err(error) = writer
        .u32(6)
        .and_then(|()| writer.u32(1))
        .and_then(|()| writer.u32(64))
        .and_then(|()| writer.u32(0))
    {
        panic!("capset payload encode failed: {error}");
    }
    let response = match Response::parse(&buffer, buffer.len()) {
        Ok(response) => response,
        Err(error) => panic!("capset response rejected: {error}"),
    };
    assert_eq!(
        response.capset_info(),
        Ok(CapsetInfo {
            id: 6,
            max_version: 1,
            max_size: 64
        })
    );

    let mut buffer = [0u8; 28];
    buffer[..CTRL_HDR_SIZE].copy_from_slice(&header_buffer(resp::OK_CAPSET, 0, 0));
    buffer[24..28].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
    let response = match Response::parse(&buffer, buffer.len()) {
        Ok(response) => response,
        Err(error) => panic!("capset data response rejected: {error}"),
    };
    assert_eq!(response.capset_data(), Ok(&[0xde, 0xad, 0xbe, 0xef][..]));

    let too_short = header_buffer(resp::OK_CAPSET_INFO, 0, 0);
    let response = match Response::parse(&too_short, too_short.len()) {
        Ok(response) => response,
        Err(error) => panic!("header-only capset response rejected: {error}"),
    };
    assert_eq!(
        response.capset_info(),
        Err(GpuError::TruncatedPayload {
            actual: 0,
            minimum: CAPSET_INFO_PAYLOAD_SIZE
        })
    );
}

#[test]
fn trailing_bytes_beyond_used_len_are_ignored() {
    let mut buffer = [0xaa; protocol::RESP_DISPLAY_INFO_SIZE + 16];
    buffer[..CTRL_HDR_SIZE].copy_from_slice(&header_buffer(resp::OK_DISPLAY_INFO, 0, 0));
    let response = match Response::parse(&buffer, protocol::RESP_DISPLAY_INFO_SIZE) {
        Ok(response) => response,
        Err(error) => panic!("response rejected: {error}"),
    };
    assert_eq!(response.used_len(), protocol::RESP_DISPLAY_INFO_SIZE);
    assert_eq!(
        response.payload().len(),
        protocol::RESP_DISPLAY_INFO_SIZE - CTRL_HDR_SIZE
    );
}

#[test]
fn remaining_commands_encode_at_the_documented_offsets() {
    let rect = protocol::Rect::new(1, 2, 3, 4);
    let cases = [
        (
            GpuCommand::SetScanout {
                scanout_id: 2,
                resource_id: 7,
                rect,
            },
            SET_SCANOUT_SIZE,
            cmd::SET_SCANOUT,
        ),
        (
            GpuCommand::ResourceFlush {
                resource_id: 7,
                rect,
            },
            RESOURCE_FLUSH_SIZE,
            cmd::RESOURCE_FLUSH,
        ),
        (
            GpuCommand::ResourceUnref { resource_id: 7 },
            RESOURCE_UNREF_SIZE,
            cmd::RESOURCE_UNREF,
        ),
        (
            GpuCommand::ResourceDetachBacking { resource_id: 7 },
            protocol::DETACH_BACKING_SIZE,
            cmd::RESOURCE_DETACH_BACKING,
        ),
        (
            GpuCommand::GetCapsetInfo { capset_index: 3 },
            GET_CAPSET_INFO_SIZE,
            cmd::GET_CAPSET_INFO,
        ),
        (
            GpuCommand::GetCapset {
                capset_id: 6,
                capset_version: 2,
            },
            GET_CAPSET_SIZE,
            cmd::GET_CAPSET,
        ),
    ];
    let mut buffer = [0u8; 64];
    for (command, length, type_) in cases {
        assert_eq!(command.encode(1, &mut buffer), Ok(length));
        assert_eq!(u32_at(&buffer, 0), type_);
        match command {
            GpuCommand::SetScanout { .. } => {
                assert_eq!(u32_at(&buffer, 24), 1);
                assert_eq!(u32_at(&buffer, 28), 2);
                assert_eq!(u32_at(&buffer, 32), 3);
                assert_eq!(u32_at(&buffer, 36), 4);
                assert_eq!(u32_at(&buffer, 40), 2);
                assert_eq!(u32_at(&buffer, 44), 7);
            }
            GpuCommand::ResourceFlush { .. } => {
                assert_eq!(u32_at(&buffer, 40), 7);
                assert_eq!(u32_at(&buffer, 44), 0);
            }
            GpuCommand::ResourceUnref { .. } | GpuCommand::ResourceDetachBacking { .. } => {
                assert_eq!(u32_at(&buffer, 24), 7);
                assert_eq!(u32_at(&buffer, 28), 0);
            }
            GpuCommand::GetCapsetInfo { .. } => {
                assert_eq!(u32_at(&buffer, 24), 3);
                assert_eq!(u32_at(&buffer, 28), 0);
            }
            GpuCommand::GetCapset { .. } => {
                assert_eq!(u32_at(&buffer, 24), 6);
                assert_eq!(u32_at(&buffer, 28), 2);
            }
            _ => {}
        }
    }
}

#[test]
fn unused_response_struct_is_documented_by_layout() {
    use crate::virtio_gpu::protocol::{RECT_SIZE, RespCapsetInfo};
    assert_eq!(core::mem::size_of::<RespCapsetInfo>(), 40);
    assert_eq!(RECT_SIZE, 16);
}
