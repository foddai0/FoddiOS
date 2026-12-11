//! The Geist fonts bundled with every graphical program (SIL OFL 1.1, see
//! `assets/fonts/OFL.txt`), rasterized at the sizes the UI uses.

use crate::Font;

macro_rules! ffnt {
    ($name:literal) => {
        include_bytes!(concat!("../../../assets/fonts/", $name, ".ffnt"))
    };
}

/// All bundled sizes, parsed once by the program.
pub struct Fonts {
    pub regular14: Font,
    pub regular16: Font,
    pub medium14: Font,
    pub medium16: Font,
    pub medium20: Font,
    pub medium28: Font,
    pub medium44: Font,
    pub semibold16: Font,
    pub semibold18: Font,
    /// Digits and ':' only, for the lock screen clock.
    pub clock112: Font,
}

impl Fonts {
    pub fn load() -> Fonts {
        Fonts {
            regular14: Font::parse(ffnt!("geist-regular-14")),
            regular16: Font::parse(ffnt!("geist-regular-16")),
            medium14: Font::parse(ffnt!("geist-medium-14")),
            medium16: Font::parse(ffnt!("geist-medium-16")),
            medium20: Font::parse(ffnt!("geist-medium-20")),
            medium28: Font::parse(ffnt!("geist-medium-28")),
            medium44: Font::parse(ffnt!("geist-medium-44")),
            semibold16: Font::parse(ffnt!("geist-semibold-16")),
            semibold18: Font::parse(ffnt!("geist-semibold-18")),
            clock112: Font::parse(ffnt!("geist-semibold-112-digits")),
        }
    }
}
