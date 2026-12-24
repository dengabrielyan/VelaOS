//! Bounds-checked USB standard/HID/UVC configuration descriptor parser.

use crate::error::{Result, UsbError};
use crate::uvc::{UvcInfo, UVC_CLASS_CODE, UVC_CS_INTERFACE, UVC_SUBCLASS_VIDEO_CONTROL, UVC_SUBCLASS_VIDEO_STREAMING};

pub const DESC_DEVICE: u8 = 0x01;
pub const DESC_CONFIGURATION: u8 = 0x02;
pub const DESC_STRING: u8 = 0x03;
pub const DESC_INTERFACE: u8 = 0x04;
pub const DESC_ENDPOINT: u8 = 0x05;
pub const DESC_DEVICE_QUALIFIER: u8 = 0x06;
pub const DESC_INTERFACE_ASSOCIATION: u8 = 0x0b;
pub const DESC_HID: u8 = 0x21;
pub const DESC_HID_REPORT: u8 = 0x22;
pub const DESC_SUPERSPEED_ENDPOINT_COMPANION: u8 = 0x30;

pub const CLASS_HID: u8 = 0x03;
pub const SUBCLASS_HID_BOOT: u8 = 0x01;
pub const PROTOCOL_HID_KEYBOARD: u8 = 0x01;
pub const PROTOCOL_HID_MOUSE: u8 = 0x02;

pub const MAX_INTERFACES: usize = 12;
pub const MAX_ENDPOINTS_PER_INTERFACE: usize = 4;
pub const MAX_IADS: usize = 4;
pub const MAX_CONFIG_BYTES: usize = 4096;

pub const REQUEST_GET_DESCRIPTOR: u8 = 0x06;
pub const REQUEST_SET_CONFIGURATION: u8 = 0x09;
pub const REQUEST_SET_INTERFACE: u8 = 0x0b;
pub const REQUEST_SET_PROTOCOL: u8 = 0x0b;
pub const REQUEST_SET_IDLE: u8 = 0x0a;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DeviceDescriptor {
    pub bcd_usb: u16,
    pub class_code: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub max_packet_size0: u8,
    pub vendor_id: u16,
    pub product_id: u16,
    pub bcd_device: u16,
    pub num_configurations: u8,
}

impl DeviceDescriptor {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 18 || bytes[0] < 18 || bytes[1] != DESC_DEVICE {
            return Err(UsbError::InvalidDescriptor);
        }
        Ok(Self {
            bcd_usb: u16::from_le_bytes([bytes[2], bytes[3]]),
            class_code: bytes[4],
            subclass: bytes[5],
            protocol: bytes[6],
            max_packet_size0: bytes[7],
            vendor_id: u16::from_le_bytes([bytes[8], bytes[9]]),
            product_id: u16::from_le_bytes([bytes[10], bytes[11]]),
            bcd_device: u16::from_le_bytes([bytes[12], bytes[13]]),
            num_configurations: bytes[17],
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct EndpointInfo {
    pub address: u8,
    pub attributes: u8,
    pub max_packet: u16,
    pub max_burst: u8,
    pub interval: u8,
    pub dci: u8,
    pub transfer_type: u8,
    pub sync_type: u8,
    pub usage_type: u8,
}

impl EndpointInfo {
    pub const fn is_in(&self) -> bool {
        self.address & 0x80 != 0
    }

    pub const fn endpoint_number(&self) -> u8 {
        self.address & 0x0f
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct HidDescriptor {
    pub bcd_hid: u16,
    pub country_code: u8,
    pub descriptor_count: u8,
    pub report_descriptor_len: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterfaceInfo {
    pub number: u8,
    pub alternate: u8,
    pub class_code: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub endpoints: [EndpointInfo; MAX_ENDPOINTS_PER_INTERFACE],
    pub endpoint_count: usize,
    pub hid: Option<HidDescriptor>,
}

impl Default for InterfaceInfo {
    fn default() -> Self {
        Self {
            number: 0,
            alternate: 0,
            class_code: 0,
            subclass: 0,
            protocol: 0,
            endpoints: [EndpointInfo::default(); MAX_ENDPOINTS_PER_INTERFACE],
            endpoint_count: 0,
            hid: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct InterfaceAssociation {
    pub first_interface: u8,
    pub interface_count: u8,
    pub class_code: u8,
    pub subclass: u8,
    pub protocol: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigInfo {
    pub config_value: u8,
    pub attributes: u8,
    pub max_power: u8,
    pub total_length: u16,
    pub interface_number_count: u8,
    pub interfaces: [InterfaceInfo; MAX_INTERFACES],
    pub interface_count: usize,
    pub iads: [InterfaceAssociation; MAX_IADS],
    pub iad_count: usize,
    pub uvc: UvcInfo,
}

impl Default for ConfigInfo {
    fn default() -> Self {
        Self {
            config_value: 0,
            attributes: 0,
            max_power: 0,
            total_length: 0,
            interface_number_count: 0,
            interfaces: [InterfaceInfo::default(); MAX_INTERFACES],
            interface_count: 0,
            iads: [InterfaceAssociation::default(); MAX_IADS],
            iad_count: 0,
            uvc: UvcInfo::default(),
        }
    }
}

impl ConfigInfo {
    pub fn is_hid_keyboard(&self, index: usize) -> bool {
        self.interfaces.get(index).is_some_and(|i| {
            i.class_code == CLASS_HID && i.subclass == SUBCLASS_HID_BOOT && i.protocol == PROTOCOL_HID_KEYBOARD
        })
    }

    pub fn is_hid_mouse(&self, index: usize) -> bool {
        self.interfaces.get(index).is_some_and(|i| {
            i.class_code == CLASS_HID && i.subclass == SUBCLASS_HID_BOOT && i.protocol == PROTOCOL_HID_MOUSE
        })
    }

    pub fn has_hid(&self) -> bool {
        self.interfaces[..self.interface_count]
            .iter()
            .any(|i| i.class_code == CLASS_HID)
    }

    pub fn has_uvc(&self) -> bool {
        self.uvc.present()
    }

    /// Whether this configuration contains a class we can use by default.
    pub fn is_preferred(&self) -> bool {
        self.has_hid() || self.has_uvc()
    }

    pub fn find_endpoint(&self, address: u8) -> Option<(usize, EndpointInfo)> {
        for i in 0..self.interface_count {
            for e in 0..self.interfaces[i].endpoint_count {
                let ep = self.interfaces[i].endpoints[e];
                if ep.address == address {
                    return Some((i, ep));
                }
            }
        }
        None
    }
}

/// Parse a complete configuration descriptor blob.
pub fn parse_config(bytes: &[u8]) -> Result<ConfigInfo> {
    if bytes.len() < 9 || bytes[0] < 9 || bytes[1] != DESC_CONFIGURATION {
        return Err(UsbError::InvalidDescriptor);
    }
    let total = u16::from_le_bytes([bytes[2], bytes[3]]) as usize;
    if total < 9 || total > MAX_CONFIG_BYTES || total > bytes.len() {
        return Err(UsbError::InvalidDescriptor);
    }
    let bytes = &bytes[..total];
    let mut info = ConfigInfo {
        total_length: total as u16,
        interface_number_count: bytes[4],
        config_value: bytes[5],
        attributes: bytes[7],
        max_power: bytes[8],
        ..ConfigInfo::default()
    };
    let mut current_interface: Option<usize> = None;
    let mut current_endpoint: Option<usize> = None;
    let mut offset = 0usize;
    let mut descriptor_count = 0usize;
    while offset < bytes.len() {
        if offset + 2 > bytes.len() {
            return Err(UsbError::InvalidDescriptor);
        }
        let length = bytes[offset] as usize;
        let kind = bytes[offset + 1];
        if length < 2 || offset.checked_add(length).is_none_or(|end| end > bytes.len()) {
            return Err(UsbError::InvalidDescriptor);
        }
        let desc = &bytes[offset..offset + length];
        descriptor_count += 1;
        if descriptor_count > 128 {
            return Err(UsbError::InvalidDescriptor);
        }
        match kind {
            DESC_INTERFACE if length >= 9 => {
                if info.interface_count >= MAX_INTERFACES {
                    return Err(UsbError::InvalidDescriptor);
                }
                let index = info.interface_count;
                info.interfaces[index] = InterfaceInfo {
                    number: desc[2],
                    alternate: desc[3],
                    endpoint_count: 0,
                    class_code: desc[5],
                    subclass: desc[6],
                    protocol: desc[7],
                    ..InterfaceInfo::default()
                };
                info.interface_count += 1;
                current_interface = Some(index);
                current_endpoint = None;
            }
            DESC_INTERFACE_ASSOCIATION if length >= 8 => {
                if info.iad_count < MAX_IADS {
                    info.iads[info.iad_count] = InterfaceAssociation {
                        first_interface: desc[2],
                        interface_count: desc[3],
                        class_code: desc[4],
                        subclass: desc[5],
                        protocol: desc[6],
                    };
                    info.iad_count += 1;
                }
            }
            DESC_HID if length >= 9 => {
                if let Some(index) = current_interface {
                    info.interfaces[index].hid = Some(HidDescriptor {
                        bcd_hid: u16::from_le_bytes([desc[2], desc[3]]),
                        country_code: desc[4],
                        descriptor_count: desc[5],
                        report_descriptor_len: u16::from_le_bytes([desc[7], desc[8]]),
                    });
                }
            }
            DESC_ENDPOINT if length >= 7 => {
                if let Some(index) = current_interface {
                    let iface = &mut info.interfaces[index];
                    if iface.endpoint_count >= MAX_ENDPOINTS_PER_INTERFACE {
                        return Err(UsbError::InvalidDescriptor);
                    }
                    let address = desc[2];
                    let attributes = desc[3];
                    let raw_packet = u16::from_le_bytes([desc[4], desc[5]]);
                    let endpoint_number = address & 0x0f;
                    let dci = (endpoint_number << 1) | u8::from(address & 0x80 != 0);
                    let ep = EndpointInfo {
                        address,
                        attributes,
                        max_packet: raw_packet & 0x07ff,
                        max_burst: ((raw_packet >> 11) & 0x03) as u8,
                        interval: desc[6],
                        dci,
                        transfer_type: attributes & 0x03,
                        sync_type: (attributes >> 2) & 0x03,
                        usage_type: (attributes >> 4) & 0x03,
                    };
                    let ep_index = iface.endpoint_count;
                    iface.endpoints[ep_index] = ep;
                    iface.endpoint_count += 1;
                    current_endpoint = Some(ep_index);
                }
            }
            DESC_SUPERSPEED_ENDPOINT_COMPANION if length >= 6 => {
                if let (Some(i), Some(e)) = (current_interface, current_endpoint) {
                    info.interfaces[i].endpoints[e].max_burst = desc[2];
                }
            }
            UVC_CS_INTERFACE if length >= 3 => {
                let Some(index) = current_interface else {
                    offset += length;
                    continue;
                };
                let interface = info.interfaces[index];
                if interface.class_code == UVC_CLASS_CODE {
                    match interface.subclass {
                        UVC_SUBCLASS_VIDEO_CONTROL => info.uvc.parse_vc_descriptor(desc),
                        UVC_SUBCLASS_VIDEO_STREAMING => info.uvc.parse_vs_descriptor(desc),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        if kind != DESC_ENDPOINT {
            // Companion descriptors immediately follow their endpoint; all
            // other descriptors clear the endpoint context.
            if kind != DESC_SUPERSPEED_ENDPOINT_COMPANION {
                current_endpoint = None;
            }
        }
        offset += length;
    }
    if info.interface_count == 0 {
        return Err(UsbError::InvalidDescriptor);
    }

    // Resolve UVC's VS header endpoint address against parsed alternate settings.
    let mut endpoints = [EndpointInfo::default(); MAX_INTERFACES * MAX_ENDPOINTS_PER_INTERFACE];
    let mut endpoint_count = 0usize;
    for i in 0..info.interface_count {
        let iface = &info.interfaces[i];
        for e in 0..iface.endpoint_count {
            endpoints[endpoint_count] = iface.endpoints[e];
            endpoint_count += 1;
        }
    }
    info.uvc.resolve_streaming_endpoint(&endpoints[..endpoint_count]);

    // Mark VC/VS interfaces remain optional hints for class adapters.
    for i in 0..info.interface_count {
        let iface = &mut info.interfaces[i];
        if iface.class_code == UVC_CLASS_CODE && iface.subclass == UVC_SUBCLASS_VIDEO_CONTROL {
            if info.uvc.vc_interface.is_none() {
                info.uvc.vc_interface = Some(iface.number);
            }
        } else if iface.class_code == UVC_CLASS_CODE && iface.subclass == UVC_SUBCLASS_VIDEO_STREAMING {
            if info.uvc.vs_interface.is_none() {
                info.uvc.vs_interface = Some(iface.number);
            }
        }
    }
    Ok(info)
}

/// Extract the `wTotalLength` from the first nine configuration bytes.
pub fn config_total_length(header: &[u8]) -> Result<u16> {
    if header.len() < 9 || header[0] < 9 || header[1] != DESC_CONFIGURATION {
        return Err(UsbError::InvalidDescriptor);
    }
    let total = u16::from_le_bytes([header[2], header[3]]);
    if !(9..=MAX_CONFIG_BYTES as u16).contains(&total) {
        return Err(UsbError::InvalidDescriptor);
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hid_config() -> std::vec::Vec<u8> {
        let mut v = std::vec::Vec::new();
        v.extend_from_slice(&[9, DESC_CONFIGURATION, 34, 0, 1, 1, 4, 0xA0, 50]);
        v.extend_from_slice(&[
            9, DESC_INTERFACE, 0, 0, 1, CLASS_HID, SUBCLASS_HID_BOOT,
            PROTOCOL_HID_KEYBOARD, 0,
        ]);
        v.extend_from_slice(&[9, DESC_HID, 0x11, 0x01, 0, 1, DESC_HID_REPORT, 63, 0]);
        v.extend_from_slice(&[7, DESC_ENDPOINT, 0x81, 0x03, 8, 0, 10]);
        v
    }

    #[test]
    fn parses_hid_keyboard_configuration() {
        let bytes = hid_config();
        assert_eq!(config_total_length(&bytes[..9]).unwrap(), 34);
        let info = parse_config(&bytes).unwrap();
        assert_eq!(info.config_value, 1);
        assert_eq!(info.interface_count, 1);
        assert!(info.is_hid_keyboard(0));
        assert!(info.has_hid());
        assert!(!info.has_uvc());
        let iface = info.interfaces[0];
        assert_eq!(iface.hid.unwrap().report_descriptor_len, 63);
        let ep = iface.endpoints[0];
        assert_eq!((ep.dci, ep.max_packet, ep.interval, ep.is_in()), (3, 8, 10, true));
        assert_eq!(ep.transfer_type, 3);
    }

    #[test]
    fn parses_uvc_configuration_and_resolves_alt_endpoint() {
        let mut v = std::vec::Vec::new();
        // Config total length filled below.
        v.extend_from_slice(&[9, DESC_CONFIGURATION, 0, 0, 2, 1, 0, 0x80, 100]);
        v.extend_from_slice(&[8, DESC_INTERFACE_ASSOCIATION, 0, 2, UVC_CLASS_CODE, 1, 0, 0]);
        // VC interface 0 alt 0.
        v.extend_from_slice(&[9, DESC_INTERFACE, 0, 0, 0, UVC_CLASS_CODE, UVC_SUBCLASS_VIDEO_CONTROL, 0, 0]);
        v.extend_from_slice(&[13, UVC_CS_INTERFACE, 0x01, 0, 0x10, 0x01, 13, 0, 0, 0, 0, 1, 1]);
        v.extend_from_slice(&[6, UVC_CS_INTERFACE, 0x02, 1, 0x01, 0x02]);
        v.extend_from_slice(&[9, UVC_CS_INTERFACE, 0x03, 2, 0x01, 0x01, 0, 1, 0]);
        // VS interface 1 alt 0 (no endpoint), alt 1 with isoch IN 0x83.
        v.extend_from_slice(&[9, DESC_INTERFACE, 1, 0, 0, UVC_CLASS_CODE, UVC_SUBCLASS_VIDEO_STREAMING, 0, 0]);
        v.extend_from_slice(&[13, UVC_CS_INTERFACE, 0x01, 1, 0x30, 0, 0x83, 0, 1, 0, 0, 0, 1]);
        let mut fmt = [0u8; 27];
        fmt[0] = 27;
        fmt[1] = UVC_CS_INTERFACE;
        fmt[2] = 0x04;
        fmt[3] = 1;
        fmt[4] = 1;
        fmt[21] = 16;
        fmt[22] = 1;
        v.extend_from_slice(&fmt);
        let mut frame = [0u8; 22];
        frame[0] = 22;
        frame[1] = UVC_CS_INTERFACE;
        frame[2] = 0x05;
        frame[3] = 1;
        frame[5..7].copy_from_slice(&1280u16.to_le_bytes());
        frame[7..9].copy_from_slice(&720u16.to_le_bytes());
        frame[9..13].copy_from_slice(&333_333u32.to_le_bytes());
        frame[13..17].copy_from_slice(&1_000_000u32.to_le_bytes());
        frame[17..21].copy_from_slice(&333_333u32.to_le_bytes());
        v.extend_from_slice(&frame);
        v.extend_from_slice(&[9, DESC_INTERFACE, 1, 1, 1, UVC_CLASS_CODE, UVC_SUBCLASS_VIDEO_STREAMING, 0, 0]);
        v.extend_from_slice(&[7, DESC_ENDPOINT, 0x83, 0x05, 0x00, 0x14, 1]); // isoch async IN, 5 KiB max
        v.extend_from_slice(&[9, DESC_INTERFACE, 1, 0, 0, UVC_CLASS_CODE, UVC_SUBCLASS_VIDEO_STREAMING, 0, 0]);
        let total = v.len() as u16;
        v[2..4].copy_from_slice(&total.to_le_bytes());
        let info = parse_config(&v).unwrap();
        assert!(info.has_uvc());
        assert_eq!(info.uvc.vc_interface, Some(0));
        assert_eq!(info.uvc.vs_interface, Some(1));
        assert_eq!(info.uvc.camera_terminal_id, Some(1));
        assert_eq!(info.uvc.streaming_dci, Some(7));
        assert_eq!(info.uvc.streaming_transfer_type, 1);
        // 0x1400 encodes 1024 bytes/packet with 2 additional high-bandwidth
        // opportunities (bits 12:11), not a literal 5 KiB packet size.
        assert_eq!(info.uvc.streaming_max_packet, 1024);
        assert_eq!(info.interfaces[2].endpoints[0].max_burst, 2);
        let (format, frame) = info.uvc.first_frame().unwrap();
        assert_eq!(format.bits_per_pixel, 16);
        assert_eq!((frame.width, frame.height), (1280, 720));
    }

    #[test]
    fn rejects_truncated_and_zero_length_descriptors() {
        assert_eq!(parse_config(&[9, 2]), Err(UsbError::InvalidDescriptor));
        let mut bad = hid_config();
        bad[9] = 1; // interface descriptor length 1
        assert_eq!(parse_config(&bad), Err(UsbError::InvalidDescriptor));
        let mut bad = hid_config();
        bad[2] = 4;
        bad[3] = 0;
        assert_eq!(parse_config(&bad), Err(UsbError::InvalidDescriptor));
        assert_eq!(DeviceDescriptor::parse(&[18; 17]), Err(UsbError::InvalidDescriptor));
    }
}
