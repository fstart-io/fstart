//! ICH9 RCBA and LPC PCI configuration register definitions.

use crate::southbridge::ich::io_trap;
use crate::southbridge::ich::{CG, DMIC, HPTC, OIC_REG, SPI_CLOCK_GATING, lpc_decode_regs};
use fstart_core::mmio::MmioBus;
use fstart_pci::type0_header;
use tock_registers::{Read, Write, register_bitfields, register_map};

register_bitfields! [u32,
    /// Virtual channel control/status registers.
    pub VCTL [
        ENABLE OFFSET(31) NUMBITS(1) [],
        VC_NEGOTIATION_PENDING OFFSET(16) NUMBITS(1) [],
        VC_ARB_SELECT OFFSET(17) NUMBITS(3) [],
        ID OFFSET(24) NUMBITS(3) [],
        TC_MAP OFFSET(1) NUMBITS(7) []
    ],
    /// Virtual channel capability register.
    pub VCAP [
        REFERENCE_CLOCK OFFSET(16) NUMBITS(7) []
    ],
    /// Function Disable register.
    pub FD [
        RAW OFFSET(0) NUMBITS(32) []
    ],
    /// General Control and Status.
    pub GCS_REG [
        BBS OFFSET(10) NUMBITS(1) [],
        BOOT_SMI_EN OFFSET(6) NUMBITS(1) [],
        NO_REBOOT OFFSET(5) NUMBITS(1) [],
        SMI_LOCK OFFSET(4) NUMBITS(1) []
    ],
    /// Function Disable SUS Well register.
    pub FDSW [
        FUNCTION_DISABLE_LOCK OFFSET(7) NUMBITS(1) [],
        LAN_DISABLE OFFSET(0) NUMBITS(1) []
    ],
    /// Root-port function-number map.
    pub RPFN [
        RAW OFFSET(0) NUMBITS(32) []
    ],
    /// DMI controls.
    pub DMC [
        MOBILE_POWER_SAVINGS OFFSET(19) NUMBITS(1) []
    ],
    pub LCAP_REG [
        ASPM_SUPPORT OFFSET(10) NUMBITS(2) []
    ],
    pub CIR5_REG [
        BIT0 OFFSET(0) NUMBITS(1) []
    ],
    pub CIR6_REG [
        BIT7 OFFSET(7) NUMBITS(1) [],
        FIELD_23_21 OFFSET(21) NUMBITS(3) []
    ],
    pub CIR8_REG [
        FIELD_1_0 OFFSET(0) NUMBITS(2) []
    ],
    pub CIR9_REG [
        FIELD_27_26 OFFSET(26) NUMBITS(2) []
    ],
    pub CIR7_REG [
        FIELD_19_16 OFFSET(16) NUMBITS(4) []
    ],
    pub CIR13_REG [
        FIELD_19_16 OFFSET(16) NUMBITS(4) []
    ],
    pub CIR10_REG [
        FIELD_17_16 OFFSET(16) NUMBITS(2) []
    ],
    pub BIOS_CNTL_REG [
        EXTENDED_CMOS_ENABLE OFFSET(2) NUMBITS(1) []
    ],
    /// LPC PMIR register.
    pub PMIR_REG [
        USB_TRANSIENT_DISCONNECT OFFSET(8) NUMBITS(2) []
    ],
];

register_bitfields! [u16,
    /// ICH9 LPC GEN_PMCON_1 (mobile and desktop bits differ).
    pub GEN_PMCON_1_REG [
        SMI_RATE OFFSET(0) NUMBITS(2) [],
        CLKRUN_EN OFFSET(2) NUMBITS(1) [],
        SPEEDSTEP_EN OFFSET(3) NUMBITS(1) [],
        CPU_SLP_EN OFFSET(5) NUMBITS(1) [],
        C4_ON_C3_EN OFFSET(7) NUMBITS(1) [],
        BIOS_PCI_EXP_EN OFFSET(10) NUMBITS(1) [],
        C5_EN OFFSET(11) NUMBITS(1) []
    ],
    /// DMI link status.
    pub LSTS [
        NEGOTIATED_WIDTH OFFSET(4) NUMBITS(6) []
    ],
    pub LCTL_REG [
        ASPM_CONTROL OFFSET(0) NUMBITS(2) []
    ],
    pub CIR_20C4_REG [
        BIT15 OFFSET(15) NUMBITS(1) []
    ],
    pub CIR_20E4_REG [
        BIT15 OFFSET(15) NUMBITS(1) []
    ],
];

register_bitfields! [u8,
    /// LPC ACPI control register.
    pub ACPI_CNTL_REG [
        ACPI_EN OFFSET(7) NUMBITS(1) []
    ],
    /// LPC GPIO control register.
    pub GPIO_CNTL_REG [
        GPIO_EN OFFSET(4) NUMBITS(1) []
    ],
    /// LPC GEN_PMCON_3 register.
    pub GEN_PMCON_3_REG [
        STATE_AFTER_G3 OFFSET(0) NUMBITS(1) [],
        RTC_POWER_FAILED OFFSET(1) NUMBITS(1) [],
        RTC_BATTERY_DEAD OFFSET(2) NUMBITS(1) [],
        MIN_SLP_S4_ASSERT OFFSET(3) NUMBITS(1) [],
        SLP_S3_STRETCH OFFSET(4) NUMBITS(2) []
    ],
    /// LPC C-state configuration.
    pub CXSTATE_CNF_REG [
        C3_POPUP_ENABLE OFFSET(2) NUMBITS(1) [],
        BM_STS_ZERO_ENABLE OFFSET(3) NUMBITS(1) [],
        C3_POPDOWN_ENABLE OFFSET(4) NUMBITS(1) []
    ],
    /// LPC C4 timing control.
    pub C4TIMING_CNT_REG [
        VALUE OFFSET(0) NUMBITS(4) []
    ],
    /// LPC C5 exit timing.
    pub C5_EXIT_TIMING_REG [
        C5_EXIT OFFSET(0) NUMBITS(3) [],
        C6_EXIT OFFSET(3) NUMBITS(3) []
    ],
];

register_map! {
    #![bus(MmioBus)]
    /// ICH9 LPC bridge PCI configuration space.
    pub ich9_lpc_pci_config {
        0x00 => header: type0_header,
        0x40 => pmbase: u32 { Read, Write },
        0x44 => acpi_cntl: ACPI_CNTL_REG::Register { Read, Write },
        0x45 => _,
        0x48 => gpio_base: u32 { Read, Write },
        0x4c => gpio_cntl: GPIO_CNTL_REG::Register { Read, Write },
        0x4d => _,
        0x60 => pirqa_rout: u32 { Read, Write },
        0x64 => serirq_cntl: u8 { Read, Write },
        0x65 => _,
        0x68 => pirqe_rout: u32 { Read, Write },
        0x6c => _,
        0x80 => decode: lpc_decode_regs,
        0x94 => _,
        0xa0 => gen_pmcon_1: GEN_PMCON_1_REG::Register { Read, Write },
        0xa2 => _,
        0xa4 => gen_pmcon_3: GEN_PMCON_3_REG::Register { Read, Write },
        0xa5 => _,
        0xa8 => c5_exit_timing: C5_EXIT_TIMING_REG::Register { Read, Write },
        0xa9 => cxstate_cnf: CXSTATE_CNF_REG::Register { Read, Write },
        0xaa => c4timing_cnt: C4TIMING_CNT_REG::Register { Read, Write },
        0xab => _,
        0xac => pmir: PMIR_REG::Register { Read, Write },
        0xb0 => _,
        0xb8 => gpio_rout: u32 { Read, Write },
        0xbc => _: 0xf44,
    },
    /// ICH9 Root Complex Base Address MMIO register block.
    pub rcba_regs {
        0x0000 => _,
        0x0014 => v0ctl: VCTL::Register { Read, Write },
        0x0018 => _,
        0x001c => v1cap: VCAP::Register { Read, Write },
        0x0020 => v1ctl: VCTL::Register { Read, Write },
        0x0024 => _,
        0x0026 => v1sts: u16 { Read, Write },
        0x0028 => _,
        0x0030 => pat: [u8; 64] { Read, Write },
        0x0070 => _,
        0x0088 => cir1: u32 { Read, Write },
        0x008c => _,
        0x0104 => esd: [u8; 4] { Read, Write },
        0x0108 => _,
        0x0110 => uld: [u8; 4] { Read, Write },
        0x0114 => _,
        0x0118 => ulba: u32 { Read, Write },
        0x011c => _,
        0x01a4 => lcap: LCAP_REG::Register { Read, Write },
        0x01a8 => lctl: LCTL_REG::Register { Read, Write },
        0x01aa => lsts: LSTS::Register { Read, Write },
        0x01ac => _,
        0x01f4 => cir2: u32 { Read, Write },
        0x01f8 => _,
        0x01fc => cir3: u16 { Read, Write },
        0x01fe => _,
        0x0200 => cir4: u32 { Read, Write },
        0x0204 => _,
        0x0220 => bcr: u8 { Read, Write },
        0x0221 => _,
        0x0234 => dmic: DMIC::Register { Read, Write },
        0x0238 => rpfn: RPFN::Register { Read, Write },
        0x023c => _,
        0x0f20 => cir13: CIR13_REG::Register { Read, Write },
        0x0f24 => _,
        0x1d40 => cir5: CIR5_REG::Register { Read, Write },
        0x1d44 => _,
        0x1e80 => iotr: [io_trap; 4],
        0x1ea0 => _,
        0x2010 => dmc: DMC::Register { Read, Write },
        0x2014 => _,
        0x2024 => cir6: CIR6_REG::Register { Read, Write },
        0x2028 => _,
        0x2034 => cir7: CIR7_REG::Register { Read, Write },
        0x2038 => _,
        0x20c4 => cir_20c4: CIR_20C4_REG::Register { Read, Write },
        0x20c6 => _,
        0x20e4 => cir_20e4: CIR_20E4_REG::Register { Read, Write },
        0x20e6 => _,
        0x3100 => d31ip: u32 { Read, Write },
        0x3104 => _, // Read-only: the PCI bridge has no interrupt pin.
        0x3108 => d29ip: u32 { Read, Write },
        0x310c => d28ip: u32 { Read, Write },
        0x3110 => d27ip: u32 { Read, Write },
        0x3114 => d26ip: u32 { Read, Write },
        0x3118 => d25ip: u32 { Read, Write },
        0x311c => _,
        0x3140 => d31ir: u16 { Read, Write },
        0x3142 => _, // Read-only: not a route for downstream slots.
        0x3144 => d29ir: u16 { Read, Write },
        0x3146 => d28ir: u16 { Read, Write },
        0x3148 => d27ir: u16 { Read, Write },
        0x314a => _,
        0x314c => d26ir: u16 { Read, Write },
        0x314e => _,
        0x3150 => d25ir: u16 { Read, Write },
        0x3152 => _,
        0x31ff => oic: OIC_REG::Register { Read, Write },
        0x3200 => _,
        0x3400 => bios_cntl: BIOS_CNTL_REG::Register { Read, Write },
        0x3404 => hptc: HPTC::Register { Read, Write },
        0x3408 => _,
        0x3410 => gcs: GCS_REG::Register { Read, Write },
        0x3414 => buc: u32 { Read, Write },
        0x3418 => fd: FD::Register { Read, Write },
        0x341c => cg: CG::Register { Read, Write },
        0x3420 => fdsw: FDSW::Register { Read, Write },
        0x3424 => _,
        0x3430 => cir8: CIR8_REG::Register { Read, Write },
        0x3434 => _,
        0x350c => cir9: CIR9_REG::Register { Read, Write },
        0x3510 => _,
        0x352c => cir10: CIR10_REG::Register { Read, Write },
        0x3530 => _,
        0x35f0 => map: u32 { Read, Write },
        0x35f4 => _,
        0x38c0 => spi_clock_gating: SPI_CLOCK_GATING::Register { Read, Write },
    },
}
