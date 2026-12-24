//! Allocation-free USB 2.0 descriptor parsing for WLAN recognition.
//!
//! WLAN USB adapters commonly expose a vendor-specific interface with one
//! bulk IN and one bulk OUT endpoint. Some devices use the standard Wireless
//! Controller class (`e0/01/xx`); the Bluetooth protocol (`e0/01/01`) is
//! explicitly not classified as WLAN here.

use crate::ids::{WlanChip, lookup_usb};

pub const USB_DESCRIPTOR_DEVICE: u8 = 0x01;
pub const USB_DESCRIPTOR_CONFIGURATION: u8 = 0x02;
pub const USB_DESCRIPTOR_INTERFACE: u8 = 0x04;
pub const USB_DESCRIPTOR_ENDPOINT: u8 = 0x05;

pub const USB_CLASS_WIRELESS: u8 = 0xe0;
pub const USB_SUBCLASS_RF: u8 = 0x01;
pub const USB_PROTOCOL_BLUETOOTH: u8 = 0x01;
pub const USB_PROTOCOL_WLAN_OTHER: u8 = 0x00;

fn le16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

/// Standard 18-byte USB device descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbDeviceDescriptor {
    pub usb_version_bcd: u16,
    pub class_code: u8,
    pub subclass_code: u8,
    pub protocol_code: u8,
    pub max_packet_size_0: u8,
    pub id_vendor: u16,
    pub id_product: u16,
    pub device_version_bcd: u16,
    pub manufacturer_index: u8,
    pub product_index: u8,
    pub serial_index: u8,
    pub num_configurations: u8,
}

impl UsbDeviceDescriptor {
    pub const fn vendor_name(&self) -> &'static str {
        crate::ids::usb_vendor_name(self.id_vendor)
    }
}

/// Parse a USB device descriptor from the beginning of `bytes`.
pub fn parse_device_descriptor(bytes: &[u8]) -> Option<UsbDeviceDescriptor> {
    if bytes.len() < 18 || bytes[0] < 18 || bytes[1] != USB_DESCRIPTOR_DEVICE {
        return None;
    }
    Some(UsbDeviceDescriptor {
        usb_version_bcd: le16(bytes, 2),
        class_code: bytes[4],
        subclass_code: bytes[5],
        protocol_code: bytes[6],
        max_packet_size_0: bytes[7],
        id_vendor: le16(bytes, 8),
        id_product: le16(bytes, 10),
        device_version_bcd: le16(bytes, 12),
        manufacturer_index: bytes[14],
        product_index: bytes[15],
        serial_index: bytes[16],
        num_configurations: bytes[17],
    })
}

/// Endpoint transfer type from `bmAttributes[1:0]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbTransferType {
    Control,
    Isochronous,
    Bulk,
    Interrupt,
    Reserved,
}

impl UsbTransferType {
    pub const fn from_attributes(attributes: u8) -> Self {
        match attributes & 0x03 {
            0 => Self::Control,
            1 => Self::Isochronous,
            2 => Self::Bulk,
            3 => Self::Interrupt,
            _ => Self::Reserved,
        }
    }
}

/// One standard endpoint descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbEndpoint {
    pub address: u8,
    pub number: u8,
    pub direction_in: bool,
    pub transfer: UsbTransferType,
    pub max_packet_size: u16,
    pub interval: u8,
}

/// One alternate interface with its bulk endpoints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbInterfaceInfo {
    pub number: u8,
    pub alternate_setting: u8,
    pub class_code: u8,
    pub subclass_code: u8,
    pub protocol_code: u8,
    pub endpoint_count: u8,
    pub bulk_in: Option<UsbEndpoint>,
    pub bulk_out: Option<UsbEndpoint>,
}

impl UsbInterfaceInfo {
    pub const fn has_bulk_pair(&self) -> bool {
        self.bulk_in.is_some() && self.bulk_out.is_some()
    }

    pub const fn has_wlan_class(&self) -> bool {
        is_wlan_usb_class(self.class_code, self.subclass_code, self.protocol_code)
    }
}

/// Standard configuration descriptor summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbConfigDescriptor {
    pub total_length: u16,
    pub interface_count: u8,
    pub configuration_value: u8,
    pub configuration_index: u8,
    pub attributes: u8,
    pub max_power_ma: u16,
}

impl UsbConfigDescriptor {
    pub const fn self_powered(&self) -> bool {
        self.attributes & 0x40 != 0
    }

    pub const fn remote_wakeup(&self) -> bool {
        self.attributes & 0x20 != 0
    }
}

/// WLAN class tuple accepted independently of a known VID/PID.
///
/// Bluetooth (`e0/01/01`) is deliberately excluded. Vendor-specific USB WLAN
/// interfaces are still recognized through [`lookup_usb`].
pub const fn is_wlan_usb_class(class_code: u8, subclass_code: u8, protocol_code: u8) -> bool {
    class_code == USB_CLASS_WIRELESS
        && subclass_code == USB_SUBCLASS_RF
        && protocol_code != USB_PROTOCOL_BLUETOOTH
}

/// WLAN-oriented result of parsing a device + active-configuration blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbWlanInfo {
    pub device: UsbDeviceDescriptor,
    pub configuration: UsbConfigDescriptor,
    pub interface: UsbInterfaceInfo,
    /// True when the interface itself uses the wireless-controller class;
    /// false for vendor-specific vendor drivers such as Realtek/AR9271.
    pub interface_class_wlan: bool,
    pub chip: Option<WlanChip>,
}

impl UsbWlanInfo {
    pub const fn is_class_wlan(&self) -> bool {
        self.interface_class_wlan
    }

    pub const fn has_bulk_pair(&self) -> bool {
        self.interface.has_bulk_pair()
    }

    pub const fn is_supported_chip(&self) -> bool {
        self.chip.is_some()
    }
}

#[derive(Clone, Copy)]
struct InterfaceBuilder {
    header: UsbInterfaceInfo,
}

impl InterfaceBuilder {
    fn new(bytes: &[u8]) -> Self {
        Self {
            header: UsbInterfaceInfo {
                number: bytes[2],
                alternate_setting: bytes[3],
                class_code: bytes[5],
                subclass_code: bytes[6],
                protocol_code: bytes[7],
                endpoint_count: bytes[4],
                bulk_in: None,
                bulk_out: None,
            },
        }
    }

    fn add_endpoint(&mut self, bytes: &[u8]) {
        let address = bytes[2];
        let transfer = UsbTransferType::from_attributes(bytes[3]);
        if transfer != UsbTransferType::Bulk {
            return;
        }
        let endpoint = UsbEndpoint {
            address,
            number: address & 0x0f,
            direction_in: address & 0x80 != 0,
            transfer,
            max_packet_size: le16(bytes, 4) & 0x07ff,
            interval: bytes[6],
        };
        if endpoint.direction_in {
            if self.header.bulk_in.is_none() {
                self.header.bulk_in = Some(endpoint);
            }
        } else if self.header.bulk_out.is_none() {
            self.header.bulk_out = Some(endpoint);
        }
    }
}

fn choose_interface(
    chosen: &mut Option<(UsbConfigDescriptor, UsbInterfaceInfo, bool)>,
    config: Option<UsbConfigDescriptor>,
    interface: Option<UsbInterfaceInfo>,
    chip: Option<WlanChip>,
) {
    if chosen.is_some() {
        return;
    }
    let (Some(config), Some(interface)) = (config, interface) else {
        return;
    };
    let class_wlan = interface.has_wlan_class();
    let bluetooth = interface.class_code == USB_CLASS_WIRELESS
        && interface.subclass_code == USB_SUBCLASS_RF
        && interface.protocol_code == USB_PROTOCOL_BLUETOOTH;
    let vendor_wlan = chip.is_some()
        && interface.class_code == 0xff
        && interface.subclass_code == 0xff
        && !bluetooth;
    if class_wlan || vendor_wlan {
        *chosen = Some((config, interface, class_wlan));
    }
}

/// Parse device and configuration descriptors, returning the first WLAN
/// interface in the supplied configuration bytes.
///
/// `config_bytes` may contain just one configuration descriptor followed by
/// its interface/endpoint descriptors, or several configurations from a
/// `GET_DESCRIPTOR(CONFIGURATION)` transfer.
pub fn parse_wlan_usb(device_bytes: &[u8], config_bytes: &[u8]) -> Option<UsbWlanInfo> {
    let device = parse_device_descriptor(device_bytes)?;
    let chip = lookup_usb(device.id_vendor, device.id_product);

    let mut chosen: Option<(UsbConfigDescriptor, UsbInterfaceInfo, bool)> = None;
    let mut config: Option<UsbConfigDescriptor> = None;
    let mut interface: Option<InterfaceBuilder> = None;
    let mut offset = 0usize;
    while offset + 2 <= config_bytes.len() {
        let length = config_bytes[offset] as usize;
        let kind = config_bytes[offset + 1];
        if length < 2 || offset + length > config_bytes.len() {
            break;
        }
        let descriptor = &config_bytes[offset..offset + length];
        match kind {
            USB_DESCRIPTOR_CONFIGURATION if length >= 9 => {
                choose_interface(
                    &mut chosen,
                    config,
                    interface.take().map(|builder| builder.header),
                    chip,
                );
                config = Some(UsbConfigDescriptor {
                    total_length: le16(descriptor, 2),
                    interface_count: descriptor[4],
                    configuration_value: descriptor[5],
                    configuration_index: descriptor[6],
                    attributes: descriptor[7],
                    max_power_ma: (descriptor[8] as u16) * 2,
                });
            }
            USB_DESCRIPTOR_INTERFACE if length >= 9 => {
                choose_interface(
                    &mut chosen,
                    config,
                    interface.take().map(|builder| builder.header),
                    chip,
                );
                interface = Some(InterfaceBuilder::new(descriptor));
            }
            USB_DESCRIPTOR_ENDPOINT if length >= 7 => {
                if let Some(builder) = interface.as_mut() {
                    builder.add_endpoint(descriptor);
                }
            }
            _ => {}
        }
        offset += length;
    }
    choose_interface(
        &mut chosen,
        config,
        interface.map(|builder| builder.header),
        chip,
    );
    let (configuration, interface, interface_class_wlan) = chosen?;
    Some(UsbWlanInfo {
        device,
        configuration,
        interface,
        interface_class_wlan,
        chip,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device_descriptor(vendor: u16, product: u16) -> [u8; 18] {
        let mut d = [0u8; 18];
        d[0] = 18;
        d[1] = USB_DESCRIPTOR_DEVICE;
        d[2..4].copy_from_slice(&0x0200u16.to_le_bytes());
        d[7] = 64;
        d[8..10].copy_from_slice(&vendor.to_le_bytes());
        d[10..12].copy_from_slice(&product.to_le_bytes());
        d[17] = 1;
        d
    }

    fn push_config(out: &mut [u8], position: &mut usize, value: u8) {
        out[*position] = value;
        *position += 1;
    }

    fn vendor_config(class: u8, subclass: u8, protocol: u8) -> [u8; 32] {
        let mut c = [0u8; 32];
        let mut p = 0usize;
        // Config descriptor (9)
        for v in [9, 2, 32, 0, 1, 1, 0, 0x80, 50] {
            push_config(&mut c, &mut p, v);
        }
        // Interface descriptor (9)
        for v in [9, 4, 0, 0, 2, class, subclass, protocol, 0] {
            push_config(&mut c, &mut p, v);
        }
        // Bulk IN 0x81
        for v in [7, 5, 0x81, 2, 0x00, 0x02, 0] {
            push_config(&mut c, &mut p, v);
        }
        // Bulk OUT 0x02
        for v in [7, 5, 0x02, 2, 0x00, 0x02, 0] {
            push_config(&mut c, &mut p, v);
        }
        c
    }

    #[test]
    fn recognizes_rtl8188eu_vendor_interface_and_bulk_pair() {
        let device = device_descriptor(0x0bda, 0x8179);
        let config = vendor_config(0xff, 0xff, 0xff);
        let info = parse_wlan_usb(&device, &config).unwrap();
        assert_eq!(info.chip, Some(WlanChip::RealtekRtl8188eu));
        assert!(!info.interface_class_wlan);
        assert!(info.has_bulk_pair());
        assert_eq!(info.interface.bulk_in.unwrap().number, 1);
        assert!(info.interface.bulk_in.unwrap().direction_in);
        assert_eq!(info.interface.bulk_out.unwrap().number, 2);
        assert_eq!(info.interface.bulk_in.unwrap().max_packet_size, 512);
        assert_eq!(info.configuration.max_power_ma, 100);
        assert_eq!(info.device.vendor_name(), "Realtek");
    }

    #[test]
    fn recognizes_standard_wlan_class_without_known_vendor_id() {
        let device = device_descriptor(0x1234, 0x5678);
        let config = vendor_config(0xe0, 0x01, 0x00);
        let info = parse_wlan_usb(&device, &config).unwrap();
        assert_eq!(info.chip, None);
        assert!(info.interface_class_wlan);
        assert!(info.has_bulk_pair());
    }

    #[test]
    fn bluetooth_protocol_is_not_classified_as_wlan() {
        let device = device_descriptor(0x8087, 0x0029);
        let config = vendor_config(0xe0, 0x01, 0x01);
        assert!(parse_wlan_usb(&device, &config).is_none());
    }

    #[test]
    fn truncated_or_malformed_descriptors_do_not_panic() {
        let device = device_descriptor(0x0bda, 0x8179);
        let mut config = vendor_config(0xff, 0xff, 0xff);
        config[10] = 0; // zero-length descriptor after config
        let _ = parse_wlan_usb(&device, &config);
        assert!(parse_wlan_usb(&device[..10], &config).is_none());
        assert!(parse_wlan_usb(&device, &[]).is_none());
    }

    #[test]
    fn skips_non_wlan_interface_before_wlan_alt_setting() {
        let device = device_descriptor(0x1234, 0x5678);
        let mut config = [0u8; 41];
        let mut p = 0usize;
        for v in [9, 2, 41, 0, 2, 1, 0, 0x80, 50] {
            push_config(&mut config, &mut p, v);
        }
        // Interface 0: mass storage (not WLAN)
        for v in [9, 4, 0, 0, 0, 8, 6, 0x50, 0] {
            push_config(&mut config, &mut p, v);
        }
        // Interface 1: WLAN, one bulk pair
        for v in [9, 4, 1, 0, 2, 0xe0, 0x01, 0x00, 0] {
            push_config(&mut config, &mut p, v);
        }
        for v in [7, 5, 0x83, 2, 0x00, 0x02, 0] {
            push_config(&mut config, &mut p, v);
        }
        for v in [7, 5, 0x04, 2, 0x00, 0x02, 0] {
            push_config(&mut config, &mut p, v);
        }
        let info = parse_wlan_usb(&device, &config).unwrap();
        assert_eq!(info.interface.number, 1);
        assert!(info.interface.has_wlan_class());
        assert_eq!(info.interface.bulk_in.unwrap().address, 0x83);
        assert_eq!(info.interface.bulk_out.unwrap().address, 0x04);
    }

    #[test]
    fn known_usb_wlan_skips_a_leading_mass_storage_interface() {
        let device = device_descriptor(0x0bda, 0x8179);
        let mut config = [0u8; 48];
        let mut p = 0usize;
        for value in [9, 2, 48, 0, 2, 1, 0, 0x80, 50] {
            push_config(&mut config, &mut p, value);
        }
        // Interface 0: mass storage (must not be mistaken for WLAN).
        for value in [9, 4, 0, 0, 1, 0x08, 0x06, 0x50, 0] {
            push_config(&mut config, &mut p, value);
        }
        for value in [7, 5, 0x01, 2, 0x00, 0x02, 0] {
            push_config(&mut config, &mut p, value);
        }
        // Interface 1: vendor-specific WLAN with a bulk pair.
        for value in [9, 4, 1, 0, 2, 0xff, 0xff, 0xff, 0] {
            push_config(&mut config, &mut p, value);
        }
        for value in [7, 5, 0x82, 2, 0x00, 0x02, 0] {
            push_config(&mut config, &mut p, value);
        }
        for value in [7, 5, 0x03, 2, 0x00, 0x02, 0] {
            push_config(&mut config, &mut p, value);
        }
        let info = parse_wlan_usb(&device, &config).unwrap();
        assert_eq!(info.interface.number, 1);
        assert_eq!(info.chip, Some(WlanChip::RealtekRtl8188eu));
        assert!(info.has_bulk_pair());
    }
}
