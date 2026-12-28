//! Register values shared by the GMCH-generation northbridges (i945,
//! Pineview, GM965).

/// Decode ESMRAMC TSEG size in bytes.
///
/// `Some(0)` means TSEG is disabled; `None` is a reserved size encoding.
#[must_use]
pub const fn tseg_size_bytes(esmramc: u8) -> Option<u32> {
    if esmramc & 1 == 0 {
        return Some(0);
    }

    match (esmramc >> 1) & 3 {
        0 => Some(1024 * 1024),
        1 => Some(2 * 1024 * 1024),
        2 => Some(8 * 1024 * 1024),
        _ => None,
    }
}

/// Bounded register polling helper shared by classic GMCH northbridges.
pub mod poll {
    use fstart_core::services::ServiceError;
    use tock_registers::fields::Field;
    use tock_registers::interfaces::Readable;
    use tock_registers::{RegisterLongName, UIntLike};

    /// Poll a typed register until all bits in `field` read clear.
    pub fn wait_clear<T: UIntLike, R: RegisterLongName, Reg: Readable<T = T, R = R>>(
        reg: &Reg,
        field: Field<T, R>,
        limit: u32,
    ) -> Result<(), ServiceError> {
        for _ in 0..limit {
            if !reg.is_set(field) {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(ServiceError::Timeout)
    }
}

/// Panel power-sequencing and backlight PWM registers shared by GMCH IGDs
/// (i945, GM965, GM45) inside GTTMMADR.
pub mod panel {
    use fstart_core::mmio::BarReg;
    use tock_registers::register_bitfields;

    register_bitfields![u32,
        /// Panel Power On Sequencing Delays (GTTMMADR 0x61208, 32-bit).
        pub PpOnDelays [
            BACKLIGHT_ON OFFSET(0) NUMBITS(13) [],
            POWER_UP OFFSET(16) NUMBITS(13) []
        ],
        /// Panel Power Off Sequencing Delays (GTTMMADR 0x6120c, 32-bit).
        pub PpOffDelays [
            BACKLIGHT_OFF OFFSET(0) NUMBITS(13) [],
            POWER_DOWN OFFSET(16) NUMBITS(13) []
        ],
        /// Panel Power Cycle Delay and Reference Divisor (GTTMMADR 0x61210, 32-bit).
        pub PpDivisor [
            POWER_CYCLE OFFSET(0) NUMBITS(5) [],
            REF_DIVISOR OFFSET(8) NUMBITS(24) []
        ],
        /// Backlight PWM Control 2 (GTTMMADR 0x61250, 32-bit).
        pub BlcPwmCtl2 [
            ENABLE OFFSET(31) NUMBITS(1) []
        ],
        /// Backlight PWM Control (GTTMMADR 0x61254, 32-bit, Gen4 GM965/GM45 layout).
        pub BlcPwmCtl [
            DUTY OFFSET(0) NUMBITS(16) [],
            MODULATION OFFSET(16) NUMBITS(16) []
        ]
    ];

    pub const PP_ON_DELAYS: BarReg<u32, PpOnDelays::Register> = BarReg::new(0x61208);
    pub const PP_OFF_DELAYS: BarReg<u32, PpOffDelays::Register> = BarReg::new(0x6120c);
    pub const PP_DIVISOR: BarReg<u32, PpDivisor::Register> = BarReg::new(0x61210);
    pub const BLC_PWM_CTL2: BarReg<u32, BlcPwmCtl2::Register> = BarReg::new(0x61250);
    /// Shared GTTMMADR offset for `BLC_PWM_CTL` (i945 uses a different bit layout than Gen4).
    pub const BLC_PWM_CTL_OFFSET: u32 = 0x61254;
    pub const BLC_PWM_CTL: BarReg<u32, BlcPwmCtl::Register> = BarReg::new(BLC_PWM_CTL_OFFSET);
}

/// `SMRAM` (host bridge config 0x9d) fields; bits match coreboot's
/// `cpu/intel/smm/gen1/smmrelocate.c`.
pub mod smram {
    use tock_registers::{LocalRegisterCopy, register_bitfields};

    register_bitfields![u8,
        pub SMRAM [
            C_BASE_SEG OFFSET(0) NUMBITS(3) [
                Legacy = 0b010
            ],
            G_SMRAME OFFSET(3) NUMBITS(1) [],
            D_LCK OFFSET(4) NUMBITS(1) [],
            D_CLS OFFSET(5) NUMBITS(1) [],
            D_OPEN OFFSET(6) NUMBITS(1) []
        ]
    ];

    /// Readback confirms writes from normal mode can reach SMRAM.
    pub fn is_open(value: u8) -> bool {
        LocalRegisterCopy::<u8, SMRAM::Register>::new(value)
            .matches_all(SMRAM::D_OPEN::SET + SMRAM::D_LCK::CLEAR + SMRAM::G_SMRAME::SET)
    }

    /// Readback confirms SMRAM is hidden and its configuration locked.
    pub fn is_locked(value: u8) -> bool {
        LocalRegisterCopy::<u8, SMRAM::Register>::new(value)
            .matches_all(SMRAM::D_OPEN::CLEAR + SMRAM::D_LCK::SET + SMRAM::G_SMRAME::SET)
    }

    /// SMRAM visible outside SMM during installation.
    #[must_use]
    pub fn open() -> u8 {
        (SMRAM::D_OPEN::SET + SMRAM::G_SMRAME::SET + SMRAM::C_BASE_SEG::Legacy).value
    }

    /// SMRAM hidden outside SMM.
    #[must_use]
    pub fn closed() -> u8 {
        (SMRAM::G_SMRAME::SET + SMRAM::C_BASE_SEG::Legacy).value
    }

    /// SMRAM closed and locked until reset.
    #[must_use]
    pub fn locked() -> u8 {
        (SMRAM::D_LCK::SET + SMRAM::G_SMRAME::SET + SMRAM::C_BASE_SEG::Legacy).value
    }
}

/// DSDT nodes the GMCH northbridges contribute under `\_SB.PCI0`.
pub mod acpi {
    extern crate alloc;

    use alloc::vec::Vec;
    use fstart_acpi_macros::acpi_dsl;

    /// Describe the same PCIEXBAR topology the northbridge uses for enumeration.
    pub fn mcfg(root: fstart_pci::PciRootInfo) -> Vec<u8> {
        use fstart_acpi::Aml;
        let mut table = fstart_acpi::mcfg::MCFG::new(
            fstart_acpi::OEM_ID,
            fstart_acpi::OEM_TABLE_ID,
            fstart_acpi::OEM_REVISION,
        );
        table.add_ecam(root.ecam_base, root.segment, root.bus_start, root.bus_end);
        let mut bytes = Vec::new();
        table.to_aml_bytes(&mut bytes);
        bytes
    }

    /// PCIe graphics port 0:1.0 with its 1:1 APIC `_PRT` (coreboot `peg.asl`).
    #[must_use]
    pub fn peg_node() -> Vec<u8> {
        acpi_dsl! {
            Device("PEGP") {
                Name("_ADR", 0x00010000u32);
                Name("_PRT", Package(
                    Package(0x0000FFFFu32, 0u32, 0u32, 16u32),
                    Package(0x0000FFFFu32, 1u32, 0u32, 17u32),
                    Package(0x0000FFFFu32, 2u32, 0u32, 18u32),
                    Package(0x0000FFFFu32, 3u32, 0u32, 19u32)
                ));
            }
        }
        .into()
    }

    /// Power-state methods of the integrated graphics device 0:2.0
    /// (coreboot `drivers/intel/gma/acpi/gfx.asl`), to embed in `GFX0`.
    #[must_use]
    pub fn gfx_power_methods() -> Vec<u8> {
        acpi_dsl! {
            Method("_PS0", 0, NotSerialized) { }
            Method("_PS3", 0, NotSerialized) { }
            Method("_S0W", 0, NotSerialized) { Return(3u32); }
            Method("_S3D", 0, NotSerialized) { Return(3u32); }
        }
        .into()
    }
}

#[cfg(test)]
mod acpi_tests;

#[cfg(test)]
mod tests {
    use super::tseg_size_bytes;

    #[test]
    fn smram_readback_requires_open_or_closed_locked_state() {
        use super::smram;
        assert!(smram::is_open(smram::open()));
        assert!(!smram::is_open(smram::locked()));
        assert!(smram::is_locked(smram::locked()));
        assert!(!smram::is_locked(smram::open()));
        assert!(!smram::is_locked(smram::closed()));
        assert!(!smram::is_locked(smram::locked() | (1 << 6)));
        assert!(!smram::is_locked(smram::locked() & !(1 << 3)));
    }

    #[test]
    fn tseg_size_decode_rejects_reserved_encoding() {
        assert_eq!(tseg_size_bytes(0), Some(0));
        assert_eq!(tseg_size_bytes(1), Some(1024 * 1024));
        assert_eq!(tseg_size_bytes(3), Some(2 * 1024 * 1024));
        assert_eq!(tseg_size_bytes(5), Some(8 * 1024 * 1024));
        assert_eq!(tseg_size_bytes(7), None);
    }
}
