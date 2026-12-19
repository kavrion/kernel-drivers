//! Wired and wireless NIC identity tables and supported-scope classification.
//!
//! [`classify_wired`] maps PCI vendor/device IDs to the driver family that
//! owns the part: the implemented [`crate::e1000e`] (82574L family) and
//! [`crate::r8169`] (RTL8168/8111 minimal core), plus families that are
//! recognized but not driven yet (`igc`, `ixgbe`, `atlantic`, `tg3`, older
//! `e1000`). [`classify_wifi`] maps common Intel/MediaTek/Realtek/Atheros
//! Wi-Fi IDs so the kernel can request the right firmware through
//! [`crate::firmware`] and report unsupported radios explicitly.
//!
//! No 802.11 protocol or cfg80211/nl80211 implementation lives here.

/// PCI vendor IDs used by NIC tables.
pub mod vendor {
    pub const INTEL: u16 = 0x8086;
    pub const REALTEK: u16 = 0x10ec;
    pub const AQUANTIA: u16 = 0x1d6a;
    pub const BROADCOM: u16 = 0x14e4;
    pub const MELLANOX: u16 = 0x15b3;
}

/// Wired NIC driver family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WiredNic {
    /// Intel 82574L/82574LA/82583V, driven by [`crate::e1000e`].
    E1000e,
    /// Realtek RTL8168/8111, driven by [`crate::r8169`].
    R8169,
    /// Intel I225/I226 2.5GbE (`igc`), recognized but not driven.
    Igc,
    /// Intel 82598/82599/X540/X550 10GbE (`ixgbe`), recognized but not driven.
    Ixgbe,
    /// Older Intel 82540/82545/82571 `e1000` family, recognized.
    E1000,
    /// Aquantia/Marvell Atlantic 2.5/5/10GbE, recognized.
    Atlantic,
    /// Broadcom Tigon3 (BCM57xx/58xx), recognized.
    Tigon3,
    /// Other wired NIC.
    Other,
}

impl WiredNic {
    /// Stable family token for logs and sysfs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::E1000e => "e1000e",
            Self::R8169 => "r8169",
            Self::Igc => "igc",
            Self::Ixgbe => "ixgbe",
            Self::E1000 => "e1000",
            Self::Atlantic => "atlantic",
            Self::Tigon3 => "tg3",
            Self::Other => "unknown",
        }
    }

    /// Whether this kernel has a native driver for the family.
    pub const fn is_implemented(self) -> bool {
        matches!(self, Self::E1000e | Self::R8169)
    }
}

/// Classify a wired Ethernet PCI function by vendor/device ID.
pub const fn classify_wired(vendor: u16, device: u16) -> WiredNic {
    match vendor {
        vendor::INTEL => match device {
            0x10d3 | 0x10f6 | 0x150c => WiredNic::E1000e,
            0x15f2 | 0x15f3 | 0x15f8 | 0x15f9 | 0x15fa | 0x15fb | 0x0d4f => WiredNic::Igc,
            0x10fb | 0x1528 | 0x154d | 0x1560 | 0x1563 | 0x15a0 | 0x15ab | 0x15ac | 0x15ae => {
                WiredNic::Ixgbe
            }
            0x1000 | 0x1001 | 0x1004 | 0x1008 | 0x1009 | 0x100d | 0x100e | 0x100f | 0x10a4
            | 0x10bc | 0x105e | 0x10d9 => WiredNic::E1000,
            _ => WiredNic::Other,
        },
        vendor::REALTEK => match device {
            0x8168 | 0x8167 | 0x8161 | 0x8162 | 0x8136 | 0x8169 | 0x8125 => WiredNic::R8169,
            _ => WiredNic::Other,
        },
        vendor::AQUANTIA => match device {
            0x00b1 | 0x04c0 | 0x87b1 | 0x80b1 => WiredNic::Atlantic,
            _ => WiredNic::Other,
        },
        vendor::BROADCOM => match device {
            0x1656 | 0x1657 | 0x1659 | 0x165a | 0x165b | 0x1668 | 0x1669 | 0x1677 | 0x1678
            | 0x1679 | 0x167a | 0x167b | 0x16a6 | 0x16a7 | 0x16a8 => WiredNic::Tigon3,
            _ => WiredNic::Other,
        },
        _ => WiredNic::Other,
    }
}

/// Wi-Fi radio vendor family (requires firmware + 802.11 stack; unsupported
/// by the current kernel except for descriptor/firmware plumbing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WifiFamily {
    Intel,
    MediaTek,
    Realtek,
    Atheros,
    Broadcom,
    Other,
}

impl WifiFamily {
    /// Stable family token suitable for firmware selection/logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Intel => "iwlwifi",
            Self::MediaTek => "mt76",
            Self::Realtek => "rtw88",
            Self::Atheros => "ath",
            Self::Broadcom => "brcmfmac",
            Self::Other => "unknown",
        }
    }

    /// Whether a firmware blob is mandatory before the radio can run.
    pub const fn requires_firmware(self) -> bool {
        true
    }

    /// Documented support state: firmware loader exists, radio driver does not.
    pub const fn is_implemented(self) -> bool {
        false
    }
}

/// Classify a Wi-Fi PCI function by vendor/device ID.
pub const fn classify_wifi(vendor: u16, device: u16) -> WifiFamily {
    match vendor {
        vendor::INTEL => match device {
            0x0082 | 0x0085 | 0x008a | 0x0090 | 0x0091 | 0x0885 | 0x0890 | 0x0891 | 0x2723
            | 0x2725 | 0x2726 | 0x51f0 | 0x51f1 | 0x7f70 => WifiFamily::Intel,
            _ => WifiFamily::Other,
        },
        vendor::REALTEK => match device {
            0x8179 | 0x818b | 0x8191 | 0xb822 | 0xc821 | 0xc822 | 0x8851 | 0x8852 | 0x8922 => {
                WifiFamily::Realtek
            }
            _ => WifiFamily::Other,
        },
        0x14c3 => match device {
            0x0608 | 0x0616 | 0x7611 | 0x7612 | 0x7615 | 0x7663 | 0x7922 | 0x7961 => {
                WifiFamily::MediaTek
            }
            _ => WifiFamily::Other,
        },
        0x168c => WifiFamily::Atheros,
        0x14e4 => match device {
            0x43a0 | 0x43b1 | 0x4464 | 0x449d | 0x43dc | 0x43ec => WifiFamily::Broadcom,
            _ => WifiFamily::Other,
        },
        _ => WifiFamily::Other,
    }
}

/// Stable list of wired NIC families this kernel claims to support.
pub const SUPPORTED_WIRED_FAMILIES: [WiredNic; 2] = [WiredNic::E1000e, WiredNic::R8169];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_wired_nics() {
        assert_eq!(classify_wired(0x8086, 0x10d3), WiredNic::E1000e);
        assert_eq!(classify_wired(0x8086, 0x15f3), WiredNic::Igc);
        assert_eq!(classify_wired(0x8086, 0x1563), WiredNic::Ixgbe);
        assert_eq!(classify_wired(0x8086, 0x100e), WiredNic::E1000);
        assert_eq!(classify_wired(0x10ec, 0x8168), WiredNic::R8169);
        assert_eq!(classify_wired(0x10ec, 0x8125), WiredNic::R8169);
        assert_eq!(classify_wired(0x1d6a, 0x00b1), WiredNic::Atlantic);
        assert_eq!(classify_wired(0x14e4, 0x1656), WiredNic::Tigon3);
        assert_eq!(classify_wired(0x1234, 0x5678), WiredNic::Other);
        assert_eq!(WiredNic::E1000e.as_str(), "e1000e");
        assert!(WiredNic::E1000e.is_implemented());
        assert!(WiredNic::R8169.is_implemented());
        assert!(!WiredNic::Igc.is_implemented());
        assert_eq!(SUPPORTED_WIRED_FAMILIES.len(), 2);
    }

    #[test]
    fn classifies_common_wifi_radios() {
        assert_eq!(classify_wifi(0x8086, 0x2723), WifiFamily::Intel);
        assert_eq!(classify_wifi(0x8086, 0x51f0), WifiFamily::Intel);
        assert_eq!(classify_wifi(0x14c3, 0x7961), WifiFamily::MediaTek);
        assert_eq!(classify_wifi(0x10ec, 0x8852), WifiFamily::Realtek);
        assert_eq!(classify_wifi(0x168c, 0x003e), WifiFamily::Atheros);
        assert_eq!(classify_wifi(0x14e4, 0x43a0), WifiFamily::Broadcom);
        assert_eq!(classify_wifi(0x9999, 0x0001), WifiFamily::Other);
        assert_eq!(WifiFamily::Intel.as_str(), "iwlwifi");
        assert!(WifiFamily::Intel.requires_firmware());
        assert!(!WifiFamily::Intel.is_implemented());
    }
}
