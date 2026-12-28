//! Sandy Bridge / Ivy Bridge IGD (coreboot `northbridge/intel/sandybridge/
//! gma.c`): GT power management (RC6, turbo, power meter weights), panel
//! power sequencing and backlight on the PCH, the OpRegion, native graphics
//! through the shared GMA library, and the graphics SWSCI.

use super::regs::{GGC, PKG_POWER_SKU, PKG_POWER_SKU_UNIT, RP_STATE_CAP};
use super::{Generation, IntelSandybridge, powermeter};
use crate::igd::IgdBars;
use fstart_core::mmio::{BarReg, MmioWindow};
use fstart_pci::ecam::EcamDevice;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::register_bitfields;

const IGD_DEV: u8 = 2;
/// IGD MSAC (PCI 00:02.0 offset 0x62, 8-bit): Aperture size control.
pub(super) const IGD_MSAC: u16 = 0x62;
/// GTTMMADR: 2 MiB MMIO plus the 2 MiB GTT.
const GTTMMADR_SIZE: u32 = 4 << 20;
const GTT_OFFSET: u32 = 2 << 20;
const GTT_SIZE: u32 = 2 << 20;
const GTT_POLL_TIMEOUT_US: u32 = 10_000;

pub use crate::igd::pch::PanelPort;

/// Board IGD policy (coreboot `northbridge_intel_sandybridge_config` GPU
/// fields and the mainboard's libgfxinit port list).
pub type SandybridgeIgdConfig = crate::igd::pch::PchIgdConfig;

register_bitfields![u32,
    /// FORCEWAKE (GTTMMADR 0xa18c, 32-bit): SNB / IVB < C0 forcewake request.
    FORCEWAKE [
        REQUEST OFFSET(0) NUMBITS(1) []
    ],
    /// FORCEWAKE_ACK (GTTMMADR 0x130090, 32-bit): SNB / IVB < C0 forcewake ack.
    FORCEWAKE_ACK [
        ACK OFFSET(0) NUMBITS(1) []
    ],
    /// ECOBUS (GTTMMADR 0xa180, 32-bit): GT ECO and forcewake MT enable.
    ECOBUS [
        FORCEWAKE_MT_ENABLE OFFSET(5) NUMBITS(1) [],
        ECO_BIT20 OFFSET(20) NUMBITS(1) [],
        ECO_BIT26 OFFSET(26) NUMBITS(1) [],
        ECO_BIT31 OFFSET(31) NUMBITS(1) []
    ],
    /// FORCEWAKE_MT (GTTMMADR 0xa188, 32-bit): IVB C0+ multi-threaded forcewake.
    FORCEWAKE_MT [
        KERNEL_REQ OFFSET(0) NUMBITS(1) [],
        CLEAR_MASK OFFSET(1) NUMBITS(16) [],
        ALL_MASK OFFSET(16) NUMBITS(16) []
    ],
    /// FORCEWAKE_MT_ACK (GTTMMADR 0x130040, 32-bit): IVB C0+ forcewake ack.
    FORCEWAKE_MT_ACK [
        ACK OFFSET(0) NUMBITS(1) []
    ],
    /// ILK_DISPLAY_CHICKEN2 (GTTMMADR 0x42004, 32-bit): SNB C1+ workaround.
    ILK_DISPLAY_CHICKEN2 [
        SNB_WORKAROUND OFFSET(14) NUMBITS(2) []
    ],
    /// GEN7_MSG_CTL (GTTMMADR 0x45010, 32-bit): IVB display reset ack.
    GEN7_MSG_CTL [
        RESET_ACK OFFSET(0) NUMBITS(2) []
    ],
    /// GT_SKU (GTTMMADR 0x911c, 32-bit): GT1 vs GT2 fuse.
    GT_SKU [
        IS_GT1 OFFSET(13) NUMBITS(1) []
    ],
    /// GEN6_UCGCTL1 (GTTMMADR 0x9400, 32-bit): SNB D2+ clock gating.
    GEN6_UCGCTL1 [
        BIT7 OFFSET(7) NUMBITS(1) []
    ],
    /// GEN6_GDRST (GTTMMADR 0x941c, 32-bit): SNB D2+ graphics device reset.
    GEN6_GDRST [
        LOW_NIBBLE OFFSET(0) NUMBITS(4) [],
        RENDER_RESET OFFSET(1) NUMBITS(1) []
    ],
    /// GEN6_MBCTL (GTTMMADR 0x907c, 32-bit): IVB memory/boot control.
    GEN6_MBCTL [
        BIT16 OFFSET(16) NUMBITS(1) []
    ],
    /// PCODE_MAILBOX (GTTMMADR 0x138124, 32-bit): GT pcode mailbox control.
    PCODE_MAILBOX [
        COMMAND OFFSET(0) NUMBITS(8) [],
        RUN_BUSY OFFSET(31) NUMBITS(1) []
    ],
    /// RPNSWREQ (GTTMMADR 0xa008, 32-bit): Normal frequency request.
    RPNSWREQ [
        TURBO_RATIO OFFSET(25) NUMBITS(7) []
    ],
    /// GTTMMADR 0x6c024 (32-bit): PM interrupt mask bits.
    PM_INT_6C024 [
        CLEAR_BITS OFFSET(6) NUMBITS(3) []
    ]
];

const GTT_FORCEWAKE: BarReg<u32, FORCEWAKE::Register> = BarReg::new(0xa18c);
const GTT_FORCEWAKE_ACK: BarReg<u32, FORCEWAKE_ACK::Register> = BarReg::new(0x130090);
const GTT_ECOBUS: BarReg<u32, ECOBUS::Register> = BarReg::new(0xa180);
const GTT_FORCEWAKE_MT: BarReg<u32, FORCEWAKE_MT::Register> = BarReg::new(0xa188);
const GTT_FORCEWAKE_MT_ACK: BarReg<u32, FORCEWAKE_MT_ACK::Register> = BarReg::new(0x130040);
const GTT_ILK_DISPLAY_CHICKEN2: BarReg<u32, ILK_DISPLAY_CHICKEN2::Register> = BarReg::new(0x42004);
const GTT_GEN7_MSG_CTL: BarReg<u32, GEN7_MSG_CTL::Register> = BarReg::new(0x45010);
const GTT_GT_SKU: BarReg<u32, GT_SKU::Register> = BarReg::new(0x911c);
const GTT_GEN6_UCGCTL1: BarReg<u32, GEN6_UCGCTL1::Register> = BarReg::new(0x9400);
const GTT_GEN6_GDRST: BarReg<u32, GEN6_GDRST::Register> = BarReg::new(0x941c);
const GTT_GEN6_MBCTL: BarReg<u32, GEN6_MBCTL::Register> = BarReg::new(0x907c);
const GTT_WAKE_9424: BarReg<u32> = BarReg::new(0x9424);
const GTT_PCODE_MAILBOX: BarReg<u32, PCODE_MAILBOX::Register> = BarReg::new(0x138124);
const GTT_PCODE_DATA: BarReg<u32> = BarReg::new(0x138128);
const GTT_RPNSWREQ: BarReg<u32, RPNSWREQ::Register> = BarReg::new(0xa008);
const GTT_PM_INT_6C024: BarReg<u32, PM_INT_6C024::Register> = BarReg::new(0x6c024);

/// Static RC6/RP power-management init recipe (GTTMMADR offset, value).
const GT_PM_RECIPE: [(u32, u32); 22] = [
    // RC control and wake rate limits.
    (0xa090, 0x0000_0000),
    (0xa098, 0x03e8_0000),
    (0xa09c, 0x0028_001e),
    (0xa0a0, 0x0000_001e),
    (0xa0a8, 0x0001_e848),
    (0xa0ac, 0x0000_0019),
    // Render, video and blitter idle max count.
    (0x2054, 0x0000_000a),
    (0x12054, 0x0000_000a),
    (0x22054, 0x0000_000a),
    // RC thresholds.
    (0xa0b0, 0x0000_0000),
    (0xa0b4, 0x0000_03e8),
    (0xa0b8, 0x0000_c350),
    (0xa0bc, 0x0001_86a0),
    (0xa0c0, 0x0000_fa00),
    // RP timeouts, limits and thresholds.
    (0xa010, 0x000f_4240),
    (0xa014, 0x1206_0000),
    (0xa02c, 0x0001_5f90),
    (0xa030, 0x0001_86a0),
    (0xa068, 0x0001_86a0),
    (0xa06c, 0x0004_93e0),
    (0xa070, 0x0000_000a),
    // Render standby (RC6); deep RC6 is left to the OS.
    (0xa090, 0x8804_0000),
];

/// DisplayPort buffer translation defaults (GTTMMADR 0xe4f00..0xe4f28).
const DP_BUF_TRANS: [u32; 10] = [
    0x0100_030c,
    0x00b8_230c,
    0x06f8_930c,
    0x05f8_e38e,
    0x00b8_030c,
    0x0b78_830c,
    0x09f8_d3cf,
    0x01e8_030c,
    0x09f8_63cf,
    0x0ff8_03cf,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GtTier {
    Gt1,
    Gt2,
}

fn wait_gtt(condition: impl FnMut() -> bool) -> bool {
    let ok = fstart_arch::x86::wait_us(GTT_POLL_TIMEOUT_US, condition);
    if !ok {
        fstart_log::error!("sandybridge: GT init timeout");
    }
    ok
}

fn write_table(gtt: MmioWindow, table: &[(u32, u32)]) {
    for &(reg, value) in table {
        gtt.write32(reg, value);
    }
}

impl IntelSandybridge {
    fn igd(&self) -> EcamDevice {
        EcamDevice::new(0, IGD_DEV, 0)
    }

    /// coreboot only initializes a decoded IGD.
    pub(super) fn igd_enabled(&self) -> bool {
        self.config.devices.igd
            && self.host().deven.is_set(super::regs::DEVEN::IGD)
            && self.igd().is_present()
    }

    fn old_force_wake(&self) -> bool {
        self.generation() == Generation::SandyBridge || self.stepping() < 4
    }

    /// coreboot `gma_pm_init_pre_vbios`.
    fn gma_pm_init_pre_vbios(&self, gtt: MmioWindow) {
        let generation = self.generation();
        let mch = self.mch();
        if self.old_force_wake() {
            gtt.reg(GTT_FORCEWAKE).write(FORCEWAKE::REQUEST::SET);
            let _ = wait_gtt(|| gtt.reg(GTT_FORCEWAKE_ACK).is_set(FORCEWAKE_ACK::ACK));
        } else {
            gtt.reg(GTT_ECOBUS).write(ECOBUS::FORCEWAKE_MT_ENABLE::SET);
            gtt.reg(GTT_FORCEWAKE_MT)
                .write(FORCEWAKE_MT::ALL_MASK.val(0xffff) + FORCEWAKE_MT::KERNEL_REQ::SET);
            let _ = wait_gtt(|| gtt.reg(GTT_FORCEWAKE_MT_ACK).is_set(FORCEWAKE_MT_ACK::ACK));
        }
        match generation {
            Generation::SandyBridge => {
                // GTT+0x42004 [15:14] = 11 (SNB C1+).
                gtt.reg(GTT_ILK_DISPLAY_CHICKEN2)
                    .modify(ILK_DISPLAY_CHICKEN2::SNB_WORKAROUND.val(0b11));
            }
            Generation::IvyBridge => {
                // Display reset acknowledge settings.
                gtt.reg(GTT_GEN7_MSG_CTL)
                    .modify(GEN7_MSG_CTL::RESET_ACK.val(0b11));
            }
        }
        let tier = if gtt.reg(GTT_GT_SKU).is_set(GT_SKU::IS_GT1) {
            GtTier::Gt1
        } else {
            GtTier::Gt2
        };
        let pm_table: &[(u32, u32)] = match (generation, tier) {
            (Generation::SandyBridge, GtTier::Gt1) => &powermeter::SNB_PM_GT1,
            (Generation::SandyBridge, GtTier::Gt2) => &powermeter::SNB_PM_GT2,
            (Generation::IvyBridge, GtTier::Gt1) => &powermeter::IVB_PM_GT1,
            (Generation::IvyBridge, GtTier::Gt2) => {
                let unit = mch.pkg_power_sku_unit.read(PKG_POWER_SKU_UNIT::PWR_UNIT);
                let tdp = mch.pkg_power_sku.read(PKG_POWER_SKU::PKG_TDP) / (1 << unit);
                if tdp <= 17 {
                    &powermeter::IVB_PM_GT2_17W
                } else {
                    &powermeter::IVB_PM_GT2_35W
                }
            }
        };
        write_table(gtt, pm_table);
        // Gear ratio map, GFXPAUSE, dynamic EU trip control.
        write_table(
            gtt,
            &[
                (0xa004, 0x0000_0010),
                (0xa000, 0x0007_0020),
                (0xa080, 0x0000_0004),
            ],
        );
        // ECO bits; bit 20 for SNB D1+ (stepping 6) / IVB.
        let mut eco = ECOBUS::ECO_BIT26::SET + ECOBUS::ECO_BIT31::SET;
        if generation == Generation::IvyBridge || self.stepping() >= 6 {
            eco += ECOBUS::ECO_BIT20::SET;
        }
        gtt.reg(GTT_ECOBUS).modify(eco);
        // SNB D2+ (stepping 7).
        if generation == Generation::SandyBridge && self.stepping() >= 7 {
            gtt.reg(GTT_GEN6_UCGCTL1).modify(GEN6_UCGCTL1::BIT7::SET);
            let low = gtt.reg(GTT_GEN6_GDRST).read(GEN6_GDRST::LOW_NIBBLE);
            gtt.reg(GTT_GEN6_GDRST)
                .write(GEN6_GDRST::LOW_NIBBLE.val(low) + GEN6_GDRST::RENDER_RESET::SET);
            let _ = wait_gtt(|| !gtt.reg(GTT_GEN6_GDRST).is_set(GEN6_GDRST::RENDER_RESET));
        }
        match generation {
            Generation::SandyBridge => gtt.reg(GTT_WAKE_9424).set(0),
            Generation::IvyBridge => {
                gtt.reg(GTT_GEN6_MBCTL).modify(GEN6_MBCTL::BIT16::SET);
                gtt.reg(GTT_WAKE_9424).set(1);
            }
        }
        // RC6 VID through the pcode mailbox.
        let pcode_idle = || !gtt.reg(GTT_PCODE_MAILBOX).is_set(PCODE_MAILBOX::RUN_BUSY);
        if wait_gtt(pcode_idle) {
            gtt.reg(GTT_PCODE_DATA).set(0x0000_0029);
            gtt.reg(GTT_PCODE_MAILBOX)
                .write(PCODE_MAILBOX::RUN_BUSY::SET + PCODE_MAILBOX::COMMAND.val(0x04));
            if wait_gtt(pcode_idle) {
                gtt.reg(GTT_PCODE_MAILBOX)
                    .write(PCODE_MAILBOX::RUN_BUSY::SET + PCODE_MAILBOX::COMMAND.val(0x0a));
            }
            let _ = wait_gtt(pcode_idle);
        }
        write_table(gtt, &GT_PM_RECIPE);
        // Normal frequency request from MCHBAR 0x5998[22:16].
        let rpn = mch.rp_state_cap.read(RP_STATE_CAP::RPN);
        gtt.reg(GTT_RPNSWREQ).write(RPNSWREQ::TURBO_RATIO.val(rpn));
        // RP control and PM interrupts.
        gtt.write32(0xa024, 0x0000_0592);
        gtt.write32(0x4402c, 0x0300_0076);
        gtt.reg(GTT_PM_INT_6C024)
            .modify(PM_INT_6C024::CLEAR_BITS.val(0));
        // DP buffer translation defaults.
        for (i, value) in DP_BUF_TRANS.into_iter().enumerate() {
            gtt.write32(0xe4f00 + 4 * i as u32, value);
        }
    }

    /// coreboot `gma_pm_init_post_vbios`.
    fn gma_pm_init_post_vbios(&self, gtt: MmioWindow) {
        if self.old_force_wake() {
            gtt.reg(GTT_FORCEWAKE).modify(FORCEWAKE::REQUEST::CLEAR);
            let _ = wait_gtt(|| !gtt.reg(GTT_FORCEWAKE_ACK).is_set(FORCEWAKE_ACK::ACK));
        } else {
            gtt.reg(GTT_FORCEWAKE_MT)
                .write(FORCEWAKE_MT::CLEAR_MASK.val(0xffff));
            if wait_gtt(|| !gtt.reg(GTT_FORCEWAKE_MT_ACK).is_set(FORCEWAKE_MT_ACK::ACK)) {
                gtt.reg(GTT_FORCEWAKE_MT)
                    .modify(FORCEWAKE_MT::KERNEL_REQ::SET);
            }
        }
        // SW RC control.
        gtt.write32(0xa094, 0x0006_0000);
        // Hot-plug, panel power sequencing and the backlight PWMs.
        self.config.igd.init_panel(gtt);
    }

    /// coreboot `gma_func0_init` up to the OpRegion and modeset, which
    /// need verified boot media. Coreboot reruns the power-management
    /// init on S3 resume too.
    pub(super) fn igd_func0_init(&mut self) {
        if !self.igd_enabled() {
            return;
        }
        let igd = self.igd();
        self.igd_bars = crate::igd::assigned_bars(&igd, false);
        let Some(IgdBars { gtt_mmio, .. }) = self.igd_bars else {
            fstart_log::error!("sandybridge: IGD windows unassigned, skipping graphics init");
            return;
        };
        // SAFETY: GTTMMADR was assigned by enumeration.
        let gtt = unsafe { MmioWindow::new(gtt_mmio as usize, GTTMMADR_SIZE) };
        self.gma_pm_init_pre_vbios(gtt);
        // Bus master (and memory decode for the MMIO window).
        igd.or16(
            fstart_pci::PCI_COMMAND,
            fstart_pci::PCI_CMD_MEMORY | fstart_pci::PCI_CMD_BUS_MASTER,
        );
        crate::igd::clear_gtt_table(gtt.subwindow(GTT_OFFSET, GTT_SIZE));
        self.gma_pm_init_post_vbios(gtt);
        crate::igd::pch::enable_swsci(self.config.pmbase);
    }

    /// S3 resume: re-point ASLS at the cold boot's OpRegion.
    pub(super) fn igd_restore_opregion(&self, opregion: Option<u32>) {
        if self.igd_bars.is_none() {
            return;
        }
        match opregion {
            Some(address) => {
                crate::igd::register_opregion(&self.igd(), crate::igd::OpRegionSci::Swsci, address)
            }
            None => fstart_log::error!("sandybridge: no OpRegion to restore on resume"),
        }
    }

    /// The OpRegion and, when the board asked for one and legacy VGA decode
    /// is on, the native modeset (coreboot `gma_gfxinit`).
    pub(super) fn igd_publish_and_modeset(&mut self, opregion: crate::igd::OpRegionMemory<'_>) {
        let Some(bars) = self.igd_bars else {
            return;
        };
        let igd = self.igd();
        let vbt = crate::igd::publish_opregion(
            &igd,
            crate::igd::OpRegionSci::Swsci,
            &self.config.igd.vbt,
            opregion,
        );
        if self.config.igd.display.is_none() {
            return;
        }
        if self.host().ggc.is_set(GGC::IVD) {
            fstart_log::info!("sandybridge: IGD does not decode VGA, skipping native graphics");
            return;
        }
        let stolen_base = self.host().bdsm_addr();
        let ggc = self.host().ggc.extract();
        let stolen_size = u32::from(ggc.read(GGC::GMS)) * (32 << 20);
        let cpu = match self.generation() {
            Generation::SandyBridge => crate::gma::types::Cpu::Sandybridge,
            Generation::IvyBridge => crate::gma::types::Cpu::Ivybridge,
        };
        // libgfxinit reaches the GTT through GTTMMADR; PGETBL is not used
        // on this generation.
        let addresses = crate::igd::IgdAddresses {
            pci_bdf: crate::gma::types::PciAddress::new(0, 0, IGD_DEV, 0),
            gtt_mmio_base: bars.gtt_mmio,
            gtt_mmio_size: GTTMMADR_SIZE,
            gtt_pte_base: None,
            gmadr_base: Some(bars.gmadr),
            gmadr_size: crate::igd::gmadr_size_from_msac(igd.read8(IGD_MSAC)),
            stolen_base: u64::from(stolen_base),
            stolen_size,
            gtt_size: GTT_SIZE,
            gcfgc: None,
        };
        self.display.initialize::<crate::gma::Ironlake>(
            cpu,
            self.config.igd.display.as_ref(),
            &addresses,
            vbt,
        );
    }
}
