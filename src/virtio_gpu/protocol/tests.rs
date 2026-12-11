use super::*;
use core::mem::{offset_of, size_of};

#[test]
fn control_header_layout_is_twenty_four_bytes() {
    assert_eq!(size_of::<CtrlHeader>(), CTRL_HDR_SIZE);
    assert_eq!(offset_of!(CtrlHeader, type_), 0);
    assert_eq!(offset_of!(CtrlHeader, flags), 4);
    assert_eq!(offset_of!(CtrlHeader, fence_id), 8);
    assert_eq!(offset_of!(CtrlHeader, ctx_id), 16);
    assert_eq!(offset_of!(CtrlHeader, ring_idx), 20);
    assert_eq!(offset_of!(CtrlHeader, padding), 21);

    let hdr = CtrlHeader::new(cmd::GET_DISPLAY_INFO, 7);
    assert_eq!(hdr.flags, FLAG_FENCE);
    assert!(hdr.has_fence());
    assert_eq!(hdr.ctx_id, NONE);
    assert!(!CtrlHeader::new(cmd::GET_DISPLAY_INFO, 0).has_fence());
}

#[test]
fn rect_and_display_layouts_match_the_specification() {
    assert_eq!(size_of::<Rect>(), RECT_SIZE);
    assert_eq!(offset_of!(Rect, x), 0);
    assert_eq!(offset_of!(Rect, y), 4);
    assert_eq!(offset_of!(Rect, width), 8);
    assert_eq!(offset_of!(Rect, height), 12);

    assert_eq!(size_of::<DisplayOne>(), DISPLAY_ONE_SIZE);
    assert_eq!(offset_of!(DisplayOne, rect), 0);
    assert_eq!(offset_of!(DisplayOne, enabled), 16);
    assert_eq!(offset_of!(DisplayOne, flags), 20);

    assert_eq!(size_of::<RespDisplayInfo>(), RESP_DISPLAY_INFO_SIZE);
    assert_eq!(offset_of!(RespDisplayInfo, hdr), 0);
    assert_eq!(offset_of!(RespDisplayInfo, pmodes), CTRL_HDR_SIZE);
    assert_eq!(
        size_of::<RespDisplayInfo>(),
        CTRL_HDR_SIZE + 16 * DISPLAY_ONE_SIZE
    );
}

#[test]
fn command_layouts_match_the_specification() {
    assert_eq!(size_of::<ResourceCreate2d>(), RESOURCE_CREATE_2D_SIZE);
    assert_eq!(offset_of!(ResourceCreate2d, resource_id), 24);
    assert_eq!(offset_of!(ResourceCreate2d, format), 28);
    assert_eq!(offset_of!(ResourceCreate2d, width), 32);
    assert_eq!(offset_of!(ResourceCreate2d, height), 36);

    assert_eq!(size_of::<ResourceUnref>(), RESOURCE_UNREF_SIZE);
    assert_eq!(offset_of!(ResourceUnref, resource_id), 24);

    assert_eq!(size_of::<SetScanout>(), SET_SCANOUT_SIZE);
    assert_eq!(offset_of!(SetScanout, r), 24);
    assert_eq!(offset_of!(SetScanout, scanout_id), 40);
    assert_eq!(offset_of!(SetScanout, resource_id), 44);

    assert_eq!(size_of::<ResourceFlush>(), RESOURCE_FLUSH_SIZE);
    assert_eq!(offset_of!(ResourceFlush, r), 24);
    assert_eq!(offset_of!(ResourceFlush, resource_id), 40);

    assert_eq!(size_of::<TransferToHost2d>(), TRANSFER_TO_HOST_2D_SIZE);
    assert_eq!(offset_of!(TransferToHost2d, r), 24);
    assert_eq!(offset_of!(TransferToHost2d, offset), 40);
    assert_eq!(offset_of!(TransferToHost2d, resource_id), 48);

    assert_eq!(size_of::<AttachBacking>(), ATTACH_BACKING_SIZE);
    assert_eq!(offset_of!(AttachBacking, resource_id), 24);
    assert_eq!(offset_of!(AttachBacking, nr_entries), 28);

    assert_eq!(size_of::<MemEntry>(), MEM_ENTRY_SIZE);
    assert_eq!(offset_of!(MemEntry, addr), 0);
    assert_eq!(offset_of!(MemEntry, length), 8);
    assert_eq!(offset_of!(MemEntry, padding), 12);

    assert_eq!(size_of::<DetachBacking>(), DETACH_BACKING_SIZE);
    assert_eq!(size_of::<GetCapsetInfo>(), GET_CAPSET_INFO_SIZE);
    assert_eq!(size_of::<GetCapset>(), GET_CAPSET_SIZE);
    assert_eq!(size_of::<RespCapsetInfo>(), 40);
    assert_eq!(
        size_of::<RespCapsetInfo>(),
        CTRL_HDR_SIZE + CAPSET_INFO_PAYLOAD_SIZE
    );
}

#[test]
fn device_config_and_events_match_the_specification() {
    assert_eq!(size_of::<GpuConfig>(), GPU_CONFIG_SIZE);
    assert_eq!(offset_of!(GpuConfig, events_read), 0);
    assert_eq!(offset_of!(GpuConfig, events_clear), 4);
    assert_eq!(offset_of!(GpuConfig, num_scanouts), 8);
    assert_eq!(offset_of!(GpuConfig, num_capsets), 12);
    assert_eq!(offset_of!(GpuConfig, blob_alignment), 16);

    assert_eq!(config::EVENTS_READ, 0);
    assert_eq!(config::EVENTS_CLEAR, 4);
    assert_eq!(config::NUM_SCANOUTS, 8);
    assert_eq!(config::NUM_CAPSETS, 12);
    assert_eq!(config::BLOB_ALIGNMENT, 16);
    assert_eq!(EVENT_DISPLAY, 1);
    assert_eq!(QUEUE_CONTROL, 0);
    assert_eq!(QUEUE_CURSOR, 1);
}

#[test]
fn ids_types_and_formats_are_the_linux_values() {
    assert_eq!(PCI_VENDOR_ID, 0x1af4);
    assert_eq!(PCI_DEVICE_ID_LEGACY, 0x100f);
    assert_eq!(PCI_DEVICE_ID_MODERN, 0x1050);
    assert_eq!(PCI_SUBSYSTEM_ID, 16);

    assert_eq!(cmd::GET_DISPLAY_INFO, 0x0100);
    assert_eq!(cmd::RESOURCE_CREATE_2D, 0x0101);
    assert_eq!(cmd::RESOURCE_UNREF, 0x0102);
    assert_eq!(cmd::SET_SCANOUT, 0x0103);
    assert_eq!(cmd::RESOURCE_FLUSH, 0x0104);
    assert_eq!(cmd::TRANSFER_TO_HOST_2D, 0x0105);
    assert_eq!(cmd::RESOURCE_ATTACH_BACKING, 0x0106);
    assert_eq!(cmd::RESOURCE_DETACH_BACKING, 0x0107);
    assert_eq!(cmd::GET_CAPSET_INFO, 0x0108);
    assert_eq!(cmd::GET_CAPSET, 0x0109);

    assert_eq!(resp::OK_NODATA, 0x1100);
    assert_eq!(resp::OK_DISPLAY_INFO, 0x1101);
    assert_eq!(resp::OK_CAPSET_INFO, 0x1102);
    assert_eq!(resp::OK_CAPSET, 0x1103);
    assert_eq!(resp::ERR_UNSPEC, 0x1200);
    assert_eq!(resp::ERR_INVALID_PARAMETER, 0x1205);
    assert!(is_error_type(resp::ERR_UNSPEC));
    assert!(is_error_type(0x12ff));
    assert!(!is_error_type(resp::OK_NODATA));

    let formats = [
        (1, GpuFormat::B8G8R8A8Unorm),
        (2, GpuFormat::B8G8R8X8Unorm),
        (3, GpuFormat::A8R8G8B8Unorm),
        (4, GpuFormat::X8R8G8B8Unorm),
        (67, GpuFormat::R8G8B8A8Unorm),
        (68, GpuFormat::X8B8G8R8Unorm),
        (121, GpuFormat::A8B8G8R8Unorm),
        (134, GpuFormat::R8G8B8X8Unorm),
    ];
    for (raw, format) in formats {
        assert_eq!(format.raw(), raw);
        assert_eq!(GpuFormat::from_raw(raw), Some(format));
        assert_eq!(GpuFormat::BYTES_PER_PIXEL, 4);
    }
    assert_eq!(GpuFormat::from_raw(5), None);
    assert_eq!(GpuFormat::from_raw(66), None);
}

#[test]
fn rect_containment_rejects_empty_and_overflowing_rects() {
    assert!(Rect::new(0, 0, 640, 480).fits_within(640, 480));
    assert!(Rect::new(1, 2, 638, 477).fits_within(640, 480));
    assert!(!Rect::new(0, 0, 640, 480).fits_within(639, 480));
    assert!(!Rect::new(0, 0, 0, 480).fits_within(640, 480));
    assert!(!Rect::new(u32::MAX, 0, 2, 1).fits_within(u32::MAX, 1));
    assert!(!Rect::new(0, u32::MAX, 1, 2).fits_within(1, u32::MAX));
}

#[test]
fn memory_entries_carry_physical_addresses() {
    let entry = MemEntry::from_phys(PhysAddr::new(0x1234_0000), 4096);
    assert_eq!(entry.addr, 0x1234_0000);
    assert_eq!(entry.length, 4096);
    assert_eq!(entry.padding, 0);
    assert_eq!(entry.phys_addr(), PhysAddr::new(0x1234_0000));
}
