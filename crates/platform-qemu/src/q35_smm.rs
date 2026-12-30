//! QEMU q35 TSEG geometry and SMRAM window control.
//!
//! The install/relocation flow itself is the shared Intel gen1
//! [`IntelSmm`](fstart_arch::x86::cpu::intel::smm::IntelSmm); this module supplies
//! the chipset halves: [`SmramControl`] for the MCH (coreboot's
//! `mainboard/emulation/qemu-q35/memmap.c`) and the ICH9 PM I/O block for
//! [`IchSmi`] (`southbridge/intel/common/smi.c`).

#[cfg(feature = "stage")]
use fstart_arch::x86::cpu::intel::smm::SmramControl;
use fstart_arch::x86::cpu::intel::smm::{SmmCpu, SmrrPair, X86SaveStateFormat};
use fstart_core::mmio::{MmioBus, RegisterArrayExt as _, tock_registers};
use fstart_driver_intel::gmch::smram;
use fstart_driver_intel::southbridge::smi::{ICH8_GPE0, IchSmi};
use tock_registers::{Read, Write, register_bitfields, register_map};

use crate::q35::Q35HostBridge;
use fstart_pci::{EcamDevice, type0_header};

register_bitfields![u8,
    ESMRAMC [
        T_EN OFFSET(0) NUMBITS(1) [],
        TSEG_SIZE OFFSET(1) NUMBITS(2) [
            OneMiB = 0,
            TwoMiB = 1,
            EightMiB = 2,
            Extended = 3
        ],
        H_SMRAME OFFSET(7) NUMBITS(1) []
    ]
];

register_map! {
    #![bus(MmioBus)]
    /// Q35 MCH SMRAM configuration, sharing the GMCH SMRAM field definitions.
    q35_smram_config {
        0x00 => header: type0_header,
        0x40 => _,
        // Retain the existing low-byte then high-byte read sequence.
        0x50 => extended_tseg_mbytes: [u8; 2] { Read },
        0x52 => _,
        0x9d => smramc: smram::SMRAM::Register { Read, Write },
        0x9e => esmramc: ESMRAMC::Register { Read, Write },
        0x9f => _: 1,
    },
}

use q35_smram_config::Interface as _;

fn tseg_size(regs: q35_smram_config::Real) -> u32 {
    // Permanent SMRAM always uses TSEG: decode its configured size even
    // while T_EN is clear, then enable it after installation in close().
    match regs
        .esmramc()
        .read_as_enum(ESMRAMC::TSEG_SIZE)
        .expect("all two-bit TSEG size encodings are defined")
    {
        ESMRAMC::TSEG_SIZE::Value::OneMiB => 1 << 20,
        ESMRAMC::TSEG_SIZE::Value::TwoMiB => 2 << 20,
        ESMRAMC::TSEG_SIZE::Value::EightMiB => 8 << 20,
        ESMRAMC::TSEG_SIZE::Value::Extended => u32::from(u16::from_le_bytes([
            regs.extended_tseg_mbytes().at(0).get(),
            regs.extended_tseg_mbytes().at(1).get(),
        ]))
        .saturating_mul(1 << 20),
    }
}

fn open(regs: q35_smram_config::Real) -> bool {
    regs.smramc().set(smram::open());
    regs.esmramc().modify(ESMRAMC::T_EN::CLEAR);
    smram::is_open(regs.smramc().get())
}

fn close(regs: q35_smram_config::Real) {
    regs.smramc().set(smram::closed());
    regs.esmramc().modify(ESMRAMC::T_EN::SET);
}

fn lock(regs: q35_smram_config::Real) -> bool {
    regs.smramc().set(smram::locked());
    smram::is_locked(regs.smramc().get()) && regs.esmramc().is_set(ESMRAMC::T_EN)
}

fn mch_config() -> q35_smram_config::Real {
    // SAFETY: the verified Q35 host bridge owns 00:00.0; shared ECAM is
    // initialized before TSEG discovery and remains mapped through SMM setup.
    unsafe { EcamDevice::new(0, 0, 0).reg_map() }
}

/// ICH9 PMBASE programmed by [`Q35HostBridge::setup_ich9_pm_io`](crate::q35).
pub const Q35_PMBASE: u16 = 0x0600;

/// SMI routing for the emulated ICH9: ICH8-style 64-bit GPE0 at 0x20.
pub(crate) const fn ich9_smi() -> IchSmi {
    IchSmi::new(Q35_PMBASE, ICH8_GPE0)
}

/// SMM facts of QEMU's emulated CPU, whatever `-cpu` model is chosen.
pub(crate) struct QemuSmmCpu;

impl SmmCpu for QemuSmmCpu {
    /// QEMU writes the AMD64 layout (revision `0x20064`) for every CPU
    /// model with long mode, like coreboot's q35 `relocation_handler`
    /// expects. For one without, such as `-cpu coreduo`, QEMU 9.0 and newer
    /// write the legacy 32-bit layout and older versions still AMD64.
    fn smm_save_state_format(&self) -> X86SaveStateFormat {
        if long_mode() {
            X86SaveStateFormat::Amd64
        } else {
            X86SaveStateFormat::Amd64OrIntelLegacy
        }
    }

    /// QEMU does not emulate SMRR.
    fn smrr_pair(&self) -> Option<SmrrPair> {
        None
    }
}

fn long_mode() -> bool {
    use fstart_arch::x86::cpuid;
    const LM: u32 = 1 << 29;
    cpuid(0x8000_0000).0 >= 0x8000_0001 && cpuid(0x8000_0001).3 & LM != 0
}

pub(crate) fn decode_tseg_size() -> u32 {
    tseg_size(mch_config())
}

#[cfg(feature = "stage")]
impl SmramControl for Q35HostBridge {
    fn tseg(&self) -> Option<(u64, u32)> {
        self.located_tseg()
    }

    fn smram_open(&self) -> bool {
        open(mch_config())
    }

    fn smram_close(&self) {
        close(mch_config());
    }

    fn smram_lock(&self) -> bool {
        lock(mch_config())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::UnsafeCell;

    #[repr(C, align(4))]
    struct ConfigBytes(UnsafeCell<[u8; 0xa0]>);

    impl ConfigBytes {
        fn regs(&self) -> q35_smram_config::Real {
            // SAFETY: aligned, initialized backing storage with interior
            // mutability; the complete overlay fits and cannot outlive it.
            unsafe { q35_smram_config::Real::new(MmioBus::from_addr(self.0.get() as usize)) }
        }

        fn byte(&self, offset: usize) -> u8 {
            // SAFETY: tests access valid offsets in this owned storage.
            unsafe { (*self.0.get())[offset] }
        }
    }

    #[test]
    fn window_control_preserves_tseg_configuration_and_neighbor_bytes() {
        let image = ConfigBytes(UnsafeCell::new([0xa5; 0xa0]));
        let regs = image.regs();
        assert!(open(regs));
        assert_eq!(image.byte(0x9d), 0x4a);
        assert_eq!(image.byte(0x9e), 0xa4);
        close(regs);
        assert_eq!(image.byte(0x9d), 0x0a);
        assert_eq!(image.byte(0x9e), 0xa5);
        assert!(lock(regs));
        assert_eq!(image.byte(0x9d), 0x1a);
        assert_eq!(image.byte(0x9e), 0xa5);
        assert_eq!(image.byte(0x9c), 0xa5);
        assert_eq!(image.byte(0x9f), 0xa5);
    }

    #[test]
    fn configured_size_is_decoded_while_tseg_is_disabled() {
        let mut image = ConfigBytes(UnsafeCell::new([0; 0xa0]));
        image.0.get_mut()[0x50..0x52].copy_from_slice(&0x0110u16.to_le_bytes());
        let regs = image.regs();
        for (size, mbytes) in [
            (ESMRAMC::TSEG_SIZE::OneMiB, 1),
            (ESMRAMC::TSEG_SIZE::TwoMiB, 2),
            (ESMRAMC::TSEG_SIZE::EightMiB, 8),
            (ESMRAMC::TSEG_SIZE::Extended, 0x0110),
        ] {
            regs.esmramc().write(size + ESMRAMC::T_EN::CLEAR);
            assert_eq!(tseg_size(regs), mbytes << 20);
            assert!(!regs.esmramc().is_set(ESMRAMC::T_EN));
        }
    }
}
