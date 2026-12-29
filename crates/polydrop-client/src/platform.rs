//! Choose a nearby device's icon without changing its advertised type.

use polydrop_dbus::{AIRDROP, Device, QUICK_SHARE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Android,
    IPhone,
    IPad,
    Windows,
    MacOs,
    Linux,
    Other,
}

impl Platform {
    pub fn of(device: &Device) -> Self {
        platform(&device.kind, &device.name, &device.protocol)
    }

    /// A white 20 by 20 icon, or none when only the form factor is known.
    pub fn svg(self) -> Option<&'static [u8]> {
        Some(match self {
            Self::Android => include_bytes!("../assets/devices/android.svg"),
            Self::IPhone => include_bytes!("../assets/devices/iphone.svg"),
            Self::IPad => include_bytes!("../assets/devices/ipad.svg"),
            Self::Windows => include_bytes!("../assets/devices/windows.svg"),
            Self::MacOs => include_bytes!("../assets/devices/macos.svg"),
            Self::Linux => include_bytes!("../assets/devices/linux.svg"),
            Self::Other => return None,
        })
    }
}

fn platform(kind: &str, name: &str, protocol: &str) -> Platform {
    // Quick Share advertises a form factor, without an OS. Look for whole
    // words in the name so that e.g. "Mackenzie" doesn't imply a Mac.
    let name = name.to_ascii_lowercase();
    for word in std::iter::once(kind).chain(name.split(|c: char| !c.is_alphabetic())) {
        match word {
            "iphone" | "ios" => return Platform::IPhone,
            "ipad" | "ipados" => return Platform::IPad,
            "mac" | "macos" | "macbook" | "macbookpro" | "macbookair" | "imac" | "macmini" => {
                return Platform::MacOs;
            }
            "windows" | "win" => return Platform::Windows,
            "linux" | "arch" | "archlinux" | "ubuntu" | "debian" | "fedora" | "manjaro"
            | "nixos" | "opensuse" => return Platform::Linux,
            "android" | "galaxy" | "pixel" => return Platform::Android,
            _ => {}
        }
    }

    // Default Windows hostnames often look like DESKTOP-A1B2C3D.
    if let Some(("desktop" | "laptop", suffix)) = name.split_once('-')
        && suffix.len() == 7
        && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Platform::Windows;
    }

    match (protocol, kind) {
        (QUICK_SHARE, "phone" | "tablet") => Platform::Android,
        (AIRDROP, "phone") => Platform::IPhone,
        (AIRDROP, "tablet") => Platform::IPad,
        (AIRDROP, "laptop" | "desktop") => Platform::MacOs,
        _ => Platform::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_can_identify_a_platform_across_protocols() {
        for (name, expected) in [
            ("Ana’s iPhone 16", Platform::IPhone),
            ("IPAD-Pro", Platform::IPad),
            ("Office-Windows11", Platform::Windows),
            ("DESKTOP-A1B2C3D", Platform::Windows),
            ("LAPTOP-office", Platform::Other),
            ("MacBookPro18,1", Platform::MacOs),
            ("fedora-workstation", Platform::Linux),
            ("Pixel 9", Platform::Android),
            ("Mackenzie's laptop", Platform::Other),
        ] {
            assert_eq!(platform("unknown", name, QUICK_SHARE), expected, "{name}");
        }
    }

    #[test]
    fn generic_names_use_the_protocol_and_form_factor() {
        assert_eq!(
            platform("phone", "Sam's S25 Ultra", QUICK_SHARE),
            Platform::Android
        );
        assert_eq!(platform("phone", "iPhone", QUICK_SHARE), Platform::IPhone);
        assert_eq!(platform("tablet", "Tab", QUICK_SHARE), Platform::Android);
        assert_eq!(platform("phone", "Personal", AIRDROP), Platform::IPhone);
        assert_eq!(platform("tablet", "Studio", AIRDROP), Platform::IPad);
        assert_eq!(platform("laptop", "Work", AIRDROP), Platform::MacOs);
        assert_eq!(platform("laptop", "Work", QUICK_SHARE), Platform::Other);
        assert_eq!(platform("phone", "Work", "unknown"), Platform::Other);
    }
}
