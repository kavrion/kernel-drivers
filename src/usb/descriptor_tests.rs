use super::UsbError;
use super::cdc;
use super::descriptors::*;
use super::hub;

fn descriptor(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![(data.len() + 2) as u8, kind];
    out.extend_from_slice(data);
    out
}

fn config_blob(interfaces: &[Vec<u8>]) -> Vec<u8> {
    let mut body = vec![9, DESC_CONFIGURATION];
    body.extend_from_slice(&0u16.to_le_bytes());
    body.push(interfaces.len() as u8);
    body.push(1);
    body.push(0);
    body.push(0x80);
    body.push(25);
    for interface in interfaces {
        body.extend_from_slice(interface);
    }
    let len = body.len() as u16;
    body[2..4].copy_from_slice(&len.to_le_bytes());
    body
}

#[test]
fn hub_descriptor_decodes_ports_power_and_removable() {
    let bytes = [9, hub::DESC_HUB, 4, 0x00, 0x00, 50, 100, 0b0000_0101, 0x00];
    let hub = hub::parse_hub_descriptor(&bytes).unwrap();
    assert_eq!(hub.ports, 4);
    assert_eq!(hub.power_on_delay_ms, 100);
    assert_eq!(hub.current_ma, 100);
    assert!(hub.individual_power() || hub.power_mode() == 0);
    assert!(!hub.compound());
    assert!(hub.port_removable(1));
    assert!(!hub.port_removable(2));
    assert!(hub.port_removable(3));
    assert!(!hub.port_removable(5));

    let no_switch = hub::parse_hub_descriptor(&[8, hub::DESC_HUB, 2, 0x02, 0x00, 1, 0, 0]).unwrap();
    assert!(no_switch.no_power_switching());
    assert!(!no_switch.port_indicators());
    let indicators =
        hub::parse_hub_descriptor(&[8, hub::DESC_HUB, 8, 0x80 | 0x04 | 0x01, 0, 1, 0, 0]).unwrap();
    assert!(indicators.port_indicators());
    assert!(indicators.compound());
    assert!(indicators.individual_power());
    assert_eq!(
        hub::parse_hub_descriptor(&[6, hub::DESC_HUB, 4, 0, 0, 0, 0]),
        Err(UsbError::Corrupted)
    );
    assert_eq!(
        hub::parse_hub_descriptor(&[7, 0x21, 4, 0, 0, 0, 0]),
        Err(UsbError::Corrupted)
    );
    // Mask bytes missing.
    assert_eq!(
        hub::parse_hub_descriptor(&[7, hub::DESC_HUB, 8, 0, 0, 0, 0]),
        Err(UsbError::Corrupted)
    );
}

#[test]
fn hub_port_status_and_requests() {
    let status = hub::HubPortStatus::parse(&[0x03, 0x05, 0x11, 0x00]).unwrap();
    assert!(status.connection());
    assert!(status.enabled());
    assert!(!status.suspended());
    assert!(status.power());
    assert!(status.high_speed());
    assert!(status.connection_change());
    assert!(status.reset_change());
    assert!(!status.enable_change());
    assert_eq!(
        hub::HubPortStatus::parse(&[0, 1, 0]),
        Err(UsbError::Corrupted)
    );

    let hub = hub::HubStatus(0x0001_0001);
    assert!(hub.local_power());
    assert!(hub.local_power_change());
    assert!(!hub.over_current());

    let get = hub::hub_get_descriptor(9);
    assert_eq!(get.request_type, 0xa0);
    assert_eq!(get.request, hub::request::GET_DESCRIPTOR);
    assert_eq!(get.value, u16::from(hub::DESC_HUB) << 8);
    let status = hub::hub_get_status(3);
    assert_eq!(status.request_type, 0xa3);
    assert_eq!(status.index, 3);
    assert_eq!(status.length, 4);
    let power = hub::hub_set_port_power(2);
    assert_eq!(power.request_type, 0x23);
    assert_eq!(power.request, hub::request::SET_FEATURE);
    assert_eq!(power.value, u16::from(hub::feature::PORT_POWER));
    assert_eq!(power.index, 2);
    let clear = hub::hub_clear_connection_change(2);
    assert_eq!(clear.request, hub::request::CLEAR_FEATURE);
    assert_eq!(clear.value, u16::from(hub::feature::C_PORT_CONNECTION));
    assert_eq!(
        hub::hub_set_port_reset(1).value,
        u16::from(hub::feature::PORT_RESET)
    );
}

fn cdc_config(subclass: u8) -> Vec<u8> {
    let union = descriptor(
        cdc::DESC_CS_INTERFACE,
        &[
            cdc::CS_UNION,
            0, // master interface
            1, // slave interface
        ],
    );
    let ethernet = descriptor(
        cdc::DESC_CS_INTERFACE,
        &[
            cdc::CS_ETHERNET,
            4, // iMACAddress
            0,
            0,
            0,
            0, // statistics
            0xea,
            0x05, // max segment size 1514
            0,
            0,
            0,
        ],
    );
    let mut control_body = vec![0, 0, 1, cdc::CDC_CLASS, subclass, 0, 0];
    let mut control = descriptor(DESC_INTERFACE, &control_body);
    control_body.clear();
    control.extend_from_slice(&descriptor(
        cdc::DESC_CS_INTERFACE,
        &[cdc::CS_HEADER, 0x10, 0x01],
    ));
    control.extend_from_slice(&union);
    control.extend_from_slice(&ethernet);

    let mut data = descriptor(DESC_INTERFACE, &[1, 0, 2, cdc::CDC_DATA_CLASS, 0, 0, 0]);
    data.extend_from_slice(&descriptor(
        DESC_ENDPOINT,
        &[0x82, ENDPOINT_BULK, 0x00, 0x02, 0],
    ));
    data.extend_from_slice(&descriptor(
        DESC_ENDPOINT,
        &[0x02, ENDPOINT_BULK, 0x00, 0x02, 0],
    ));
    config_blob(&[control, data])
}

#[test]
fn cdc_ecm_and_ncm_discovery() {
    let blob = cdc_config(cdc::CDC_ECM_SUBCLASS);
    let config = parse_config_blob(&blob).unwrap();
    assert_eq!(config.interfaces[0].class_descriptors.len(), 3);
    let ecm = cdc::find_cdc_ecm(&config).unwrap();
    assert_eq!(ecm.control_interface, 0);
    assert_eq!(ecm.data_interface, 1);
    assert_eq!(ecm.bulk_in, 0x82);
    assert_eq!(ecm.bulk_out, 0x02);
    assert_eq!(ecm.max_packet_in, 512);
    assert_eq!(ecm.max_packet_out, 512);
    assert_eq!(ecm.mac_string_index, Some(4));
    assert_eq!(ecm.max_segment_size, Some(1514));
    assert!(cdc::find_cdc_ncm(&config).is_none());

    let ncm_blob = cdc_config(cdc::CDC_NCM_SUBCLASS);
    let ncm_config = parse_config_blob(&ncm_blob).unwrap();
    let ncm = cdc::find_cdc_ncm(&ncm_config).unwrap();
    assert_eq!(ncm.data_interface, 1);
    assert_eq!(ncm.max_segment_size, Some(1514));
    assert!(cdc::find_cdc_ecm(&ncm_config).is_none());
    assert!(cdc::find_cdc_ecm(&parse_config_blob(&config_blob(&[])).unwrap()).is_none());
}

#[test]
fn cdc_requests_and_frame_validation() {
    let setup = cdc::set_packet_filter(
        0,
        cdc::packet_filter::DIRECTED | cdc::packet_filter::BROADCAST,
    );
    assert_eq!(setup.request_type, 0x21);
    assert_eq!(setup.request, cdc::request::SET_ETHERNET_PACKET_FILTER);
    assert_eq!(setup.value, 0x0c);
    let ntb = cdc::set_ntb_input_size(0, 0x1234);
    assert_eq!(ntb.request, cdc::request::SET_NTB_INPUT_SIZE);
    assert_eq!(ntb.value, 0x0234);
    assert!(cdc::valid_ethernet_frame(&[0u8; 60]).is_ok());
    assert!(cdc::valid_ethernet_frame(&[0u8; 13]).is_err());
    assert!(cdc::valid_ethernet_frame(&[0u8; 1519]).is_err());
}
