//! Pieces of the `nvgpu` driver that do not touch hardware, so they can be
//! tested on the host: telling the chip apart from its boot registers.
//!
//! Written for FoddiOS from NVIDIA's published register headers (ADR-0049);
//! the register definitions themselves are generated into [`regs`].

#![no_std]

pub mod firmware;
pub mod regs;

/// Extracts bit field `(high, low)` from `value`.
pub const fn field(value: u32, (high, low): (u32, u32)) -> u32 {
    let width = high - low + 1;
    let mask = if width == 32 { u32::MAX } else { (1 << width) - 1 };
    (value >> low) & mask
}

/// A GPU generation, by the architecture number in the boot registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Maxwell,
    Pascal,
    Volta,
    Turing,
    Ampere,
    Hopper,
    Ada,
    Blackwell,
    Rubin,
    Unknown,
}

impl Family {
    fn from_architecture(arch: u32) -> Family {
        use regs::*;
        match arch {
            a if a == PMC_BOOT_42_ARCHITECTURE_GM100 || a == PMC_BOOT_42_ARCHITECTURE_GM200 => {
                Family::Maxwell
            }
            a if a == PMC_BOOT_42_ARCHITECTURE_GP100 => Family::Pascal,
            a if a == PMC_BOOT_42_ARCHITECTURE_GV100 || a == PMC_BOOT_42_ARCHITECTURE_GV110 => {
                Family::Volta
            }
            a if a == PMC_BOOT_42_ARCHITECTURE_TU100 => Family::Turing,
            a if a == PMC_BOOT_42_ARCHITECTURE_GA100 => Family::Ampere,
            a if a == PMC_BOOT_42_ARCHITECTURE_GH100 => Family::Hopper,
            a if a == PMC_BOOT_42_ARCHITECTURE_AD100 => Family::Ada,
            a if a == PMC_BOOT_42_ARCHITECTURE_GB100 || a == PMC_BOOT_42_ARCHITECTURE_GB200 => {
                Family::Blackwell
            }
            a if a == PMC_BOOT_42_ARCHITECTURE_GR100 => Family::Rubin,
            _ => Family::Unknown,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Family::Maxwell => "Maxwell",
            Family::Pascal => "Pascal",
            Family::Volta => "Volta",
            Family::Turing => "Turing",
            Family::Ampere => "Ampere",
            Family::Hopper => "Hopper",
            Family::Ada => "Ada",
            Family::Blackwell => "Blackwell",
            Family::Rubin => "Rubin",
            Family::Unknown => "unknown",
        }
    }

    /// Whether the card has a GSP that runs the GPU's firmware, the only
    /// kind `nvgpu` drives (Turing and later).
    pub fn has_gsp(self) -> bool {
        matches!(
            self,
            Family::Turing
                | Family::Ampere
                | Family::Hopper
                | Family::Ada
                | Family::Blackwell
                | Family::Rubin
        )
    }
}

/// What the boot registers say about the chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip {
    /// Architecture number (`0x17` for Ampere).
    pub architecture: u32,
    /// Implementation inside the architecture (`4` for GA104).
    pub implementation: u32,
    pub family: Family,
    /// Major and minor revision (`0xa1` is printed as "A1").
    pub revision: (u32, u32),
}

impl Chip {
    /// Decodes `NV_PMC_BOOT_0` and `NV_PMC_BOOT_42`. Chips from Maxwell on
    /// fill BOOT_42 with the full chip id; BOOT_0's split architecture
    /// field is used only when BOOT_42 reads as nothing. Returns `None` for
    /// a value that cannot come from a working card (all ones: the card
    /// does not answer).
    pub fn decode(boot0: u32, boot42: u32) -> Option<Chip> {
        use regs::*;
        if boot0 == u32::MAX {
            return None;
        }
        let (architecture, implementation, revision) = if boot42 != 0 && boot42 != u32::MAX {
            (
                field(boot42, PMC_BOOT_42_ARCHITECTURE),
                field(boot42, PMC_BOOT_42_IMPLEMENTATION),
                (
                    field(boot42, PMC_BOOT_42_MAJOR_REVISION),
                    field(boot42, PMC_BOOT_42_MINOR_REVISION),
                ),
            )
        } else {
            let arch = field(boot0, PMC_BOOT_0_ARCHITECTURE_1) << 5
                | field(boot0, PMC_BOOT_0_ARCHITECTURE_0);
            if arch == PMC_BOOT_0_ARCHITECTURE_LOOK_AT_BOOT_42 {
                return None;
            }
            (
                arch,
                field(boot0, PMC_BOOT_0_IMPLEMENTATION),
                (field(boot0, PMC_BOOT_0_MAJOR_REVISION), field(boot0, PMC_BOOT_0_MINOR_REVISION)),
            )
        };
        Some(Chip {
            architecture,
            implementation,
            family: Family::from_architecture(architecture),
            revision,
        })
    }

    /// The chip's code name ("GA104"), or `None` for one not in the list.
    pub fn name(&self) -> Option<&'static str> {
        let names: &[(u32, &str)] = match self.family {
            Family::Turing => {
                &[(2, "TU102"), (4, "TU104"), (6, "TU106"), (7, "TU117"), (8, "TU116")]
            }
            Family::Ampere => &[
                (0, "GA100"),
                (2, "GA102"),
                (3, "GA103"),
                (4, "GA104"),
                (6, "GA106"),
                (7, "GA107"),
            ],
            Family::Hopper => &[(0, "GH100")],
            Family::Ada => &[(2, "AD102"), (3, "AD103"), (4, "AD104"), (6, "AD106"), (7, "AD107")],
            Family::Blackwell if self.architecture == regs::PMC_BOOT_42_ARCHITECTURE_GB100 => {
                &[(0, "GB100"), (2, "GB102")]
            }
            Family::Blackwell => {
                &[(2, "GB202"), (3, "GB203"), (5, "GB205"), (6, "GB206"), (7, "GB207")]
            }
            _ => &[],
        };
        names.iter().find(|(i, _)| *i == self.implementation).map(|(_, n)| *n)
    }
}

/// NVIDIA's PCI vendor id.
pub const PCI_VENDOR: u32 = 0x10de;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields() {
        assert_eq!(field(0xabcd_1234, (31, 0)), 0xabcd_1234);
        assert_eq!(field(0xabcd_1234, (7, 4)), 3);
        assert_eq!(field(0x0170_0000, (29, 20)), 0x17);
    }

    #[test]
    fn ga104_from_boot42() {
        // Architecture 0x17 (Ampere), implementation 4, revision A1.
        let boot42 = 0x17 << 24 | 4 << 20 | 0xa << 16 | 1 << 12;
        let chip = Chip::decode(0x1740_00a1, boot42).unwrap();
        assert_eq!(chip.family, Family::Ampere);
        assert_eq!(chip.name(), Some("GA104"));
        assert_eq!(chip.revision, (0xa, 1));
        assert!(chip.family.has_gsp());
    }

    #[test]
    fn turing_and_ada() {
        let tu116 = Chip::decode(0, 0x16 << 24 | 8 << 20).unwrap();
        assert_eq!((tu116.family, tu116.name()), (Family::Turing, Some("TU116")));
        let ad102 = Chip::decode(0, 0x19 << 24 | 2 << 20).unwrap();
        assert_eq!((ad102.family, ad102.name()), (Family::Ada, Some("AD102")));
        let gb202 = Chip::decode(0, 0x1b << 24 | 2 << 20).unwrap();
        assert_eq!((gb202.family, gb202.name()), (Family::Blackwell, Some("GB202")));
    }

    #[test]
    fn older_cards_from_boot0() {
        // Pascal GP104 with BOOT_42 empty: architecture 0x13 split in BOOT_0.
        let boot0 = 0x13 << 24 | 4 << 20 | 0xa1;
        let chip = Chip::decode(boot0, 0).unwrap();
        assert_eq!(chip.family, Family::Pascal);
        assert!(!chip.family.has_gsp());
        assert_eq!(chip.name(), None);
    }

    #[test]
    fn no_answer() {
        assert_eq!(Chip::decode(u32::MAX, u32::MAX), None);
        // BOOT_0 says "look at BOOT_42", which reads as nothing.
        assert_eq!(Chip::decode(1 << 8, 0), None);
    }
}
