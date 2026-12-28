//! Intel GM965 (Crestline) northbridge driver.
//!
//! This is the GM965/X61 counterpart to the Pineview northbridge driver.  It
//! performs the bootblock/romstage chipset setup that has to happen before the
//! ICH8-M southbridge and LPC-attached console can be used:
//!
//! - enable ECAM by programming PCIEXBAR through legacy CF8/CFC;
//! - map MCHBAR, DMIBAR and EPBAR;
//! - open the PAM shadow ranges;
//! - enable the integrated graphics functions used by the board;
//! - apply the early MCH/DMI tweaks from coreboot's GM965 port.

mod fields;
mod peg;
pub mod raminit;

use self::fields::*;

use fstart_core::mmio::{read32, write32};

use crate::gma::types::{Cpu, PciAddress};
use crate::gmch::{panel, poll};
use fstart_core::mmio::{BarReg, MmioReadWrite, MmioWindow};
use fstart_core::services::ServiceError;
use fstart_core::services::memory_detect::{
    E820Entry, E820Kind, MemoryDetector, build_pc_compatible_e820,
};
use fstart_pci::PciRootInfo;
use fstart_pci::ecam;
use fstart_pci::pci_type0_config;
use tock_registers::LocalRegisterCopy;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

/// GM965 host bridge PCI configuration register offsets and bit definitions.
pub mod hostbridge {
    /// Host bridge: bus 0, device 0, function 0.
    pub const HOST_DEV: u8 = 0;
    pub const HOST_FUNC: u8 = 0;

    pub const EPBAR_LO: u16 = 0x40;
    pub const EPBAR_HI: u16 = 0x44;
    pub const GGC: u16 = 0x52;
    pub const MCHBAR_LO: u16 = 0x48;
    pub const MCHBAR_HI: u16 = 0x4c;
    pub const DEVEN: u16 = 0x54;
    pub const PCIEXBAR_LO: u8 = 0x60;
    pub const PCIEXBAR_HI: u8 = 0x64;
    pub const DMIBAR_LO: u16 = 0x68;
    pub const DMIBAR_HI: u16 = 0x6c;
    pub const PAM0: u16 = 0x90;
    pub const REMAPBASE: u16 = 0x98;
    pub const REMAPLIMIT: u16 = 0x9a;
    pub const SMRAM: u16 = 0x9d;
    pub const ESMRAMC: u16 = 0x9e;
    pub const TOM: u16 = 0xa0;
    pub const TOUUD: u16 = 0xa2;
    pub const TOLUD: u16 = 0xb0;
    pub const CAPID0: u16 = 0xe0;
    pub const SKPD: u16 = 0xdc;

    pub const PCI_COMMAND: u16 = 0x04;
    pub const PCI_CMD_MEMORY: u16 = 1 << 1;
    pub const PCI_CMD_MASTER: u16 = 1 << 2;

    pub const DEVEN_D0F0: u32 = 1 << 0;
    pub const DEVEN_D1F0: u32 = 1 << 1;
    pub const DEVEN_D2F0: u32 = 1 << 3;
    pub const DEVEN_D2F1: u32 = 1 << 4;

    pub const PEG_DEV: u8 = 1;
    pub const PEG_FUNC: u8 = 0;
    pub const IGD_DEV: u8 = 2;
    pub const IGD_FUNC: u8 = 0;
    pub const IGD_ALT_FUNC: u8 = 1;
    pub const IGD_BAR0_GTTMMADR: u16 = 0x10;
    pub const IGD_BAR2_GMADR: u16 = 0x18;
    pub const IGD_BSM: u16 = 0x5c;
    pub const IGD_MSAC: u16 = 0x62;
    pub const IGD_SWSCI: u16 = 0xe8;
    pub const IGD_GDRST: u16 = 0xc0;
    pub const IGD_DISPLAY_CLOCK: u16 = 0xcc;
    pub const IGD_ASLS: u16 = 0xfc;
    pub const GCFGC: u16 = 0xf0;

    pub const DEFAULT_ECAM_BASE: usize = 0xe000_0000;
}

/// IGD (D2:F0) device ID from coreboot `northbridge/intel/gm965/gma.c`.
/// Func1 (`0x2a03`) is the display controller sibling; the fixed flow only
/// drives the primary graphics function.
pub const GM965_IGD_ID: u16 = 0x2a02;

/// Pure policy: does `(vendor, device)` identify a Crestline IGD?
///
/// No hardware access; unit-tested below. Mirrors the i945/Pineview
/// platform match so a misconfigured board fails closed to headless.
#[must_use]
pub const fn gm965_igd_id_matches(vendor: u16, device: u16) -> bool {
    super::igd::igd_id_matches(vendor, device, &[GM965_IGD_ID])
}

/// MCHBAR register offsets used by early init and memory-size readback.
pub mod mchbar {
    pub const FSBPMC3: u32 = 0x0040;
    pub const PM_CTRL0: u32 = 0x0040;
    pub const PM_CTRL1: u32 = 0x0044;
    pub const PM_NOCARB: u32 = 0x0090;
    pub const FSBPMC5: u32 = 0x0094;
    pub const PM_NOCARB_HI: u32 = 0x0094;
    pub const DCC: u32 = 0x0200;
    pub const DCC2: u32 = 0x0204;
    pub const CLKCROSS_DATA3: u32 = 0x0208;
    pub const CLKCROSS_DATA2: u32 = 0x020c;
    pub const CLKCROSS_DATA1: u32 = 0x0210;
    pub const WRITE_CTRL: u32 = 0x0218;
    pub const MMARB0: u32 = 0x0220;
    pub const MMARB1: u32 = 0x0224;
    pub const SBTEST: u32 = 0x0230;
    pub const POST_JEDEC_TIM0: u32 = 0x0238;
    pub const POST_JEDEC_TIM1: u32 = 0x023c;
    pub const RCOMP_CTRL: u32 = 0x0400;
    pub const RCOMP_STATUS: u32 = 0x0404;
    pub const RCOMP_CFG: u32 = 0x040c;
    pub const RCOMP_CFG2: u32 = 0x0414;
    pub const RCOMP_CFG3: u32 = 0x0418;
    pub const RCOMP_CFG4: u32 = 0x041c;
    pub const RCOMP_ODT0: u32 = 0x04d0;
    pub const RCOMP_ODT1: u32 = 0x04d4;
    pub const RCOMP_TABLES: u32 = 0x0680;
    pub const PM_SCHED: u32 = 0x0b00;
    pub const PM_SCHED_B90: u32 = 0x0b90;
    pub const IGD_HSYNC_VSYNC: u32 = 0x0bd0;
    pub const PM_BD8: u32 = 0x0bd8;
    pub const HPLLVCO: u32 = 0x0c0f;
    pub const CLKCFG: u32 = 0x0c00;
    pub const CLKCFG_C14: u32 = 0x0c14;
    pub const CLKCFG_C16: u32 = 0x0c16;
    pub const CLKCFG_C20: u32 = 0x0c20;
    pub const HGIPMC2_LO: u32 = 0x0c38;
    pub const HGIPMC2_HI: u32 = 0x0c3a;
    pub const MCHBAR_FFC: u32 = 0x0ffc;
    pub const C2C3TT: u32 = 0x0f00;
    pub const C3C4TT: u32 = 0x0f04;
    pub const PM_F08: u32 = 0x0f08;
    pub const PM_F10: u32 = 0x0f10;
    pub const PMSTS: u32 = 0x0f14;
    pub const PM_F60: u32 = 0x0f60;
    pub const PM_F80: u32 = 0x0f80;
    pub const GIPMC1: u32 = 0x0fb0;
    pub const FSBPMC1: u32 = 0x0fb8;
    pub const UPMC3: u32 = 0x0fc0;
    pub const IOSCHED_190: u32 = 0x1190;
    pub const IOSCHED_19E: u32 = 0x119e;
    pub const IO_INIT_CFG: u32 = 0x1400;
    pub const IO_INIT_CLK_DEP: u32 = 0x140c;
    pub const IO_INIT_CFG2: u32 = 0x1414;
    pub const IO_INIT_CFG3: u32 = 0x1418;
    pub const IO_INIT_CFG4: u32 = 0x141c;
    pub const IO_INIT_CFG5: u32 = 0x142c;
    pub const DRAM_TYPE_SELECT: u32 = 0x1434;
    pub const IO_INIT_CFG6: u32 = 0x1438;
    pub const IO_INIT_CFG7: u32 = 0x1440;
    pub const IO_RCOMP_CLK_EN: u32 = 0x1444;
    pub const THERMAL_ENABLE: u32 = 0x10ef;
    pub const SSKPD: u32 = 0x0c1c;

    pub const fn cx_drby(ch: usize, rank: usize) -> u32 {
        0x1200 + (ch as u32) * 0x100 + ((rank as u32) / 2) * 4
    }
    pub const fn cx_dra(ch: usize) -> u32 {
        0x1208 + (ch as u32) * 0x100
    }
    pub const fn cx_dra_hi(ch: usize) -> u32 {
        0x120a + (ch as u32) * 0x100
    }
    pub const fn cx_dclkdis(ch: usize) -> u32 {
        0x120c + (ch as u32) * 0x100
    }
    pub const fn cx_drt0(ch: usize) -> u32 {
        0x1210 + (ch as u32) * 0x100
    }
    pub const fn cx_drt1(ch: usize) -> u32 {
        0x1214 + (ch as u32) * 0x100
    }
    pub const fn cx_drt2(ch: usize) -> u32 {
        0x1218 + (ch as u32) * 0x100
    }
    pub const fn cx_drt3(ch: usize) -> u32 {
        0x121c + (ch as u32) * 0x100
    }
    pub const fn cx_drt4(ch: usize) -> u32 {
        0x1220 + (ch as u32) * 0x100
    }
    pub const fn cx_drt5(ch: usize) -> u32 {
        0x1224 + (ch as u32) * 0x100
    }
    pub const fn cx_drt6(ch: usize) -> u32 {
        0x1228 + (ch as u32) * 0x100
    }
    pub const fn cx_drc0(ch: usize) -> u32 {
        0x1230 + (ch as u32) * 0x100
    }
    pub const fn cx_drc1(ch: usize) -> u32 {
        0x1234 + (ch as u32) * 0x100
    }
    pub const fn cx_drc2(ch: usize) -> u32 {
        0x1238 + (ch as u32) * 0x100
    }
    pub const fn cx_odt_low(ch: usize) -> u32 {
        0x1248 + (ch as u32) * 0x100
    }
    pub const fn cx_odt_high(ch: usize) -> u32 {
        0x124c + (ch as u32) * 0x100
    }
    pub const fn cx_ait_lo(ch: usize) -> u32 {
        0x1250 + (ch as u32) * 0x100
    }
    pub const fn cx_ait_hi(ch: usize) -> u32 {
        0x1254 + (ch as u32) * 0x100
    }
    pub const fn cx_odt_misc(ch: usize) -> u32 {
        0x1260 + (ch as u32) * 0x100
    }
    pub const fn cx_odt_timing(ch: usize) -> u32 {
        0x1268 + (ch as u32) * 0x100
    }
    pub const fn cx_pwr_throttle1(ch: usize) -> u32 {
        0x1274 + (ch as u32) * 0x100
    }
    pub const fn cx_odt_ctrl(ch: usize) -> u32 {
        0x12a0 + (ch as u32) * 0x100
    }
    pub const fn train_enable(ch: usize) -> u32 {
        0x12a4 + (ch as u32) * 0x100
    }
    pub const fn cx_train_cfg(ch: usize) -> u32 {
        0x1484 + (ch as u32) * 0x100
    }
    pub const fn cx_train_pi(ch: usize) -> u32 {
        0x1490 + (ch as u32) * 0x100
    }
    pub const fn rec_dqs_level(ch: usize) -> u32 {
        0x14ac + (ch as u32) * 0x100
    }
    pub const fn rec_coarse_low(ch: usize) -> u32 {
        0x14b0 + (ch as u32) * 0x100
    }
    pub const fn rw_ptr_ctrl(ch: usize) -> u32 {
        0x14f0 + (ch as u32) * 0x100
    }
}

/// DMIBAR register offsets used by DMI link init.
pub mod dmibar {
    pub const DMIPVCCAP1: u32 = 0x004;
    pub const DMIVC0RCTL: u32 = 0x014;
    pub const DMIVC1RCAP: u32 = 0x01c;
    pub const DMIVC1RCTL: u32 = 0x020;
    pub const DMIVC1RSTS: u32 = 0x026;
    pub const VC1NP: u8 = 1 << 1;
    pub const DMIESD: u32 = 0x044;
    pub const DMILE1D: u32 = 0x050;
    pub const DMILE1A: u32 = 0x058;
    pub const DMILE2D: u32 = 0x060;
    pub const DMILE2A: u32 = 0x068;
    pub const DMILCAP: u32 = 0x084;
    pub const DMILCTL: u32 = 0x088;
    pub const DMILCTL2: u32 = 0x0204;
}

/// EPBAR register offsets used by DMI/egress init.
pub mod epbar {
    pub const EPPVCCAP1: u32 = 0x004;
    pub const EPVC0RCTL: u32 = 0x014;
    pub const EPVC1RCAP: u32 = 0x01c;
    pub const EPVC1RCTL: u32 = 0x020;
    pub const EPVC1RSTS: u32 = 0x026;
    pub const EPVC1MTS: u32 = 0x028;
    pub const EPESD: u32 = 0x044;
    pub const EPLE1D: u32 = 0x050;
    pub const EPLE1A: u32 = 0x058;
    pub const EPLE2D: u32 = 0x060;
    pub const EPLE2A: u32 = 0x068;

    pub const fn portarb(idx: u32) -> u32 {
        0x100 + 4 * idx
    }
}

/// Thin MCHBAR accessor with typed register descriptors.
#[derive(Clone, Copy)]
pub struct MchBar(fstart_core::mmio::MmioWindow);

impl MchBar {
    pub(crate) const DCC: BarReg<u32, DCC_REG::Register> = BarReg::new(mchbar::DCC);
    pub(crate) const CLKCFG: BarReg<u32, CLKCFG_REG::Register> = BarReg::new(mchbar::CLKCFG);
    pub(crate) const CLKCFG_LOW: BarReg<u16, CLKCFG_LOW_REG::Register> =
        BarReg::new(mchbar::CLKCFG);
    pub(crate) const FSBPMC5: BarReg<u32, FSBPMC5_REG::Register> = BarReg::new(mchbar::FSBPMC5);
    pub(crate) const PMSTS: BarReg<u32, PMSTS_REG::Register> = BarReg::new(mchbar::PMSTS);
    pub(crate) const RCOMP_CTRL: BarReg<u32, RCOMP_CTRL_REG::Register> =
        BarReg::new(mchbar::RCOMP_CTRL);
    pub(crate) const SSKPD: BarReg<u16> = BarReg::new(mchbar::SSKPD);

    pub(crate) const fn drc0(ch: usize) -> BarReg<u32, DRC0_REG::Register> {
        BarReg::new(mchbar::cx_drc0(ch))
    }
    pub(crate) const fn drc1(ch: usize) -> BarReg<u32, DRC1_REG::Register> {
        BarReg::new(mchbar::cx_drc1(ch))
    }
    pub(crate) const fn drc2(ch: usize) -> BarReg<u32, DRC2_REG::Register> {
        BarReg::new(mchbar::cx_drc2(ch))
    }

    /// # Safety
    /// `base` must point to the mapped 16 KiB GM965 MCHBAR aperture.
    pub(crate) const unsafe fn new(base: usize) -> Self {
        // SAFETY: forwarded from caller.
        Self(unsafe { fstart_core::mmio::MmioWindow::new(base, 0x4000) })
    }

    #[inline]
    fn set_non_isoch_decode_mode_b(&self) {
        self.0
            .reg(Self::FSBPMC5)
            .modify(FSBPMC5_REG::NON_ISOCH_DECODE.val(0b10));
    }
}

impl core::ops::Deref for MchBar {
    type Target = fstart_core::mmio::MmioWindow;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Thin DMIBAR accessor (4 KiB) with typed register descriptors.
#[derive(Clone, Copy)]
pub struct DmiBar(fstart_core::mmio::MmioWindow);

impl DmiBar {
    const PVCCAP1: BarReg<u8, PVCCAP1_REG::Register> = BarReg::new(dmibar::DMIPVCCAP1);
    const VC0_LO: BarReg<u8, VC_MAP_LO::Register> = BarReg::new(dmibar::DMIVC0RCTL);
    const VC1_LO: BarReg<u8, VC_MAP_LO::Register> = BarReg::new(dmibar::DMIVC1RCTL);
    const VC1RCTL: BarReg<u32, VC1RCTL_REG::Register> = BarReg::new(dmibar::DMIVC1RCTL);
    const VC1RSTS: BarReg<u8, VC1RSTS_REG::Register> = BarReg::new(dmibar::DMIVC1RSTS);
    const ESD: BarReg<u32, ESD_REG::Register> = BarReg::new(dmibar::DMIESD);
    const LCAP: BarReg<u32, DMILCAP_REG::Register> = BarReg::new(dmibar::DMILCAP);
    const LCTL: BarReg<u8, DMILCTL_REG::Register> = BarReg::new(dmibar::DMILCTL);
    const MISC200: BarReg<u32, DMI200_REG::Register> = BarReg::new(0x0200);
    const LCTL2: BarReg<u32, DMILCTL2_REG::Register> = BarReg::new(dmibar::DMILCTL2);

    /// # Safety
    /// `base` must point to the mapped 4 KiB GM965 DMIBAR aperture.
    pub(crate) const unsafe fn new(base: usize) -> Self {
        // SAFETY: forwarded from caller.
        Self(unsafe { fstart_core::mmio::MmioWindow::new(base, 0x1000) })
    }

    #[inline]
    fn clear_link_deemphasis_equalization(&self) {
        self.0
            .reg(Self::LCTL2)
            .modify(DMILCTL2_REG::DEEMPH_EQ.val(0));
    }
}

impl core::ops::Deref for DmiBar {
    type Target = fstart_core::mmio::MmioWindow;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Thin EPBAR accessor (4 KiB) with typed register descriptors.
#[derive(Clone, Copy)]
pub struct EpBar(fstart_core::mmio::MmioWindow);

impl EpBar {
    const PVCCAP1: BarReg<u8, PVCCAP1_REG::Register> = BarReg::new(epbar::EPPVCCAP1);
    const VC0_LO: BarReg<u8, VC_MAP_LO::Register> = BarReg::new(epbar::EPVC0RCTL);
    const VC1RCAP: BarReg<u32, EPVC1RCAP_REG::Register> = BarReg::new(epbar::EPVC1RCAP);
    const VC1_LO: BarReg<u8, VC_MAP_LO::Register> = BarReg::new(epbar::EPVC1RCTL);
    const VC1RCTL: BarReg<u32, VC1RCTL_REG::Register> = BarReg::new(epbar::EPVC1RCTL);
    const VC1RSTS: BarReg<u8, VC1RSTS_REG::Register> = BarReg::new(epbar::EPVC1RSTS);
    const ESD: BarReg<u32, ESD_REG::Register> = BarReg::new(epbar::EPESD);

    /// # Safety
    /// `base` must point to the mapped 4 KiB GM965 EPBAR aperture.
    pub(crate) const unsafe fn new(base: usize) -> Self {
        // SAFETY: forwarded from caller.
        Self(unsafe { fstart_core::mmio::MmioWindow::new(base, 0x1000) })
    }
}

impl core::ops::Deref for EpBar {
    type Target = fstart_core::mmio::MmioWindow;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Integrated graphics configuration.
#[derive(Debug, Clone, Copy)]
pub struct Gm965IgdConfig {
    /// Enable the integrated VGA function (D2:F0).
    pub enable_vga: bool,
    /// Enable the secondary display function (D2:F1).
    pub enable_pipe_b: bool,
    /// IGD stolen memory size in MiB. GM965 supports 1, 4, 8, 16, 32, 48, or 64 MiB.
    pub stolen_memory_mb: u16,
    /// Where the VBT for the OpRegion comes from.
    pub vbt: super::igd::VbtSource,
    /// Panel power-up delay in 100us units.
    pub panel_power_up_delay: u16,
    /// Panel power-down delay in 100us units.
    pub panel_power_down_delay: u16,
    /// Panel backlight-on delay in 100us units.
    pub panel_backlight_on_delay: u16,
    /// Panel backlight-off delay in 100us units.
    pub panel_backlight_off_delay: u16,
    /// Panel power-cycle delay in 100ms units.
    pub panel_power_cycle_delay: u8,
    /// Default backlight PWM frequency in Hz. Zero uses the coreboot fallback.
    pub default_pwm_freq: u16,
    /// Initial duty cycle percentage.
    pub duty_cycle: u8,
    /// Board display policy. `None` leaves the display engine untouched.
    ///
    /// Board code, not chipset metadata, so it is deliberately outside any
    /// serialized form.
    pub display: Option<super::igd::IgdDisplayPolicy>,
}

impl Gm965IgdConfig {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            enable_vga: true,
            enable_pipe_b: true,
            stolen_memory_mb: 32,
            vbt: super::igd::VbtSource::LEGACY,
            panel_power_up_delay: 2000,
            panel_power_down_delay: 2000,
            panel_backlight_on_delay: 2000,
            panel_backlight_off_delay: 2000,
            panel_power_cycle_delay: 6,
            default_pwm_freq: 0,
            duty_cycle: 100,
            display: None,
        }
    }
}

impl Default for Gm965IgdConfig {
    fn default() -> Self {
        Self::new()
    }
}

const IGD_GTTMMADR_SIZE: u32 = 1024 * 1024;
/// Crestline fixes the page-table half of GTTMMADR at 512 KiB; unlike GM45,
/// GM965 has no configurable GGMS stolen-memory field.
const GM965_GTT_PAGE_TABLE_OFFSET: usize = 512 * 1024;
const GM965_GTT_PAGE_TABLE_SIZE: usize = 512 * 1024;
/// GM965 northbridge configuration.
#[derive(Debug, Clone, Copy)]
pub struct IntelGm965Config {
    /// MCHBAR base address. X61 uses `0xfed14000`.
    pub mchbar: u64,
    /// DMIBAR base address.
    pub dmibar: u64,
    /// EPBAR base address.
    pub epbar: u64,
    /// ECAM (PCIEXBAR) base address. Default: `0xe0000000`.
    pub ecam_base: u64,
    /// Number of buses decoded by PCIEXBAR (256, 128, or 64).
    pub ecam_buses: u16,
    /// Enable the PEG root port (D1:F0). X61 has no discrete GPU, so this is off by default.
    pub enable_peg: bool,
    /// Optional integrated graphics function enables.
    pub igd: Gm965IgdConfig,
    /// SPD EEPROM addresses in GM965 slot order: ch0 slot0/1, ch1 slot0/1.
    /// The board's wiring; `new()` wires none.
    pub spd_addresses: [u8; 4],
}

impl IntelGm965Config {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            mchbar: 0xFED1_4000,
            dmibar: 0xFED1_8000,
            epbar: 0xFED1_9000,
            ecam_base: hostbridge::DEFAULT_ECAM_BASE as u64,
            ecam_buses: 64,
            enable_peg: false,
            igd: Gm965IgdConfig::new(),
            spd_addresses: [0; 4],
        }
    }
}

impl Default for IntelGm965Config {
    fn default() -> Self {
        Self::new()
    }
}

/// Intel GM965 northbridge driver.
///
/// Holds its config by `&'static` reference so early stages keep the config
/// in `.rodata` instead of copying it onto the tiny CAR stack.
pub struct IntelGm965 {
    config: &'static IntelGm965Config,
    /// The user options over the board config.
    options: crate::igd::options::Options,
    detected_size: u64,
    boot_path: crate::BootPath,
    s3_enabled: bool,
    /// Selected before DRAM allocation; the IGD stays visible for clock setup.
    peg_display: bool,
    /// PCI mmio32 window derived from the e820 map after memory detection.
    /// Where PCI MMIO starts below 4 GiB, once memory is detected.
    low_dram_end: Option<u64>,
    /// Framebuffer programmed by the shared GMA layer, if the board asked for it.
    display: super::igd::IgdDisplay,
    /// IGD windows as PCI enumeration assigned them; read in the mainstage.
    igd_bars: Option<super::igd::IgdBars>,
    /// Slot inventory recorded by DRAM init for SMBIOS.
    memory_info: Option<fstart_core::memory_info::MemoryInfo>,
}

#[cfg(not(target_os = "none"))]
impl IntelGm965 {
    /// Populate assigned IGD BARs for host-side ACPI checks.
    pub fn set_host_igd_bars(&mut self, igd_bars: Option<super::igd::IgdBars>) {
        self.igd_bars = igd_bars;
    }
}

// SAFETY: firmware performs chipset init on the BSP before concurrency exists.
unsafe impl Send for IntelGm965 {}
// SAFETY: the struct contains only immutable config and hardware register bases.
unsafe impl Sync for IntelGm965 {}

pci_type0_config! {
    /// GM965 host bridge PCI configuration space.
    pub struct Gm965HostBridgePciConfig {
        (0x40 => pub epbar_lo: MmioReadWrite<u32>),
        (0x44 => pub epbar_hi: MmioReadWrite<u32>),
        (0x48 => pub mchbar_lo: MmioReadWrite<u32>),
        (0x4c => pub mchbar_hi: MmioReadWrite<u32>),
        (0x50 => _reserved_hb0),
        (0x52 => pub ggc: MmioReadWrite<u16, GGC_REG::Register>),
        (0x54 => pub deven: MmioReadWrite<u32, DEVEN_REG::Register>),
        (0x58 => _reserved_hb1),
        (0x68 => pub dmibar_lo: MmioReadWrite<u32>),
        (0x6c => pub dmibar_hi: MmioReadWrite<u32>),
        (0x70 => _reserved_hb2),
        (0x90 => pub pam: [MmioReadWrite<u8>; 7]),
        (0x97 => _reserved_hb3),
        (0x98 => pub remapbase: MmioReadWrite<u16>),
        (0x9a => pub remaplimit: MmioReadWrite<u16>),
        (0x9c => _reserved_hb4),
        (0x9d => pub smram: MmioReadWrite<u8>),
        (0x9e => pub esmramc: MmioReadWrite<u8>),
        (0x9f => _reserved_hb5),
        (0xa0 => pub tom: MmioReadWrite<u16>),
        (0xa2 => pub touud: MmioReadWrite<u16>),
        (0xa4 => _reserved_hb6),
        (0xb0 => pub tolud: MmioReadWrite<u16>),
        (0xb2 => _reserved_hb7),
        (0xdc => pub skpd: MmioReadWrite<u32>),
        (0xe0 => pub capid0: MmioReadWrite<u32>),
        (0xe4 => pub capid0_hi: MmioReadWrite<u32>),
        (0xe8 => @END),
    }
}

impl IntelGm965 {
    fn hostbridge_regs(&self) -> &'static Gm965HostBridgePciConfig {
        let hb = ecam::EcamDevice::new(0, hostbridge::HOST_DEV, hostbridge::HOST_FUNC);
        // SAFETY: GM965 host bridge is fixed at 00:00.0 and ECAM is live
        // before callers use the overlay.
        unsafe { hb.regs::<Gm965HostBridgePciConfig>() }
    }

    fn mchbar(&self) -> MchBar {
        // SAFETY: MCHBAR is enabled at this 16 KiB base by early init.
        unsafe { MchBar::new(self.config.mchbar as usize) }
    }

    fn dmibar(&self) -> DmiBar {
        // SAFETY: DMIBAR is enabled at this 4 KiB base by early init.
        unsafe { DmiBar::new(self.config.dmibar as usize) }
    }

    fn epbar(&self) -> EpBar {
        // SAFETY: EPBAR is enabled at this 4 KiB base by early init.
        unsafe { EpBar::new(self.config.epbar as usize) }
    }

    fn pciexbar_length_bits(&self) -> u32 {
        match self.config.ecam_buses {
            256 => 0 << 1,
            128 => 1 << 1,
            _ => 2 << 1,
        }
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn enable_ecam(&self) {
        let value = (self.config.ecam_base as u32) | self.pciexbar_length_bits() | 1;
        // SAFETY: one-time legacy PCI config write to enable ECAM before the
        // ECAM MMIO accessor can be used.
        unsafe {
            fstart_pci::cf8::write32(0, 0, 0, hostbridge::PCIEXBAR_HI, 0);
            fstart_pci::cf8::write32(0, 0, 0, hostbridge::PCIEXBAR_LO, value);
        }
        ecam::init(self.config.ecam_base as usize);
        fstart_log::info!("gm965: ECAM enabled at {:#x}", self.config.ecam_base);
    }

    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    fn enable_ecam(&self) {
        ecam::init(self.config.ecam_base as usize);
        fstart_log::info!("gm965: ECAM enable (stub, non-x86)");
    }

    fn setup_bars_and_pam(&self) {
        let hb = self.hostbridge_regs();

        hb.mchbar_lo.set((self.config.mchbar as u32) | 1);
        hb.mchbar_hi.set(0);
        hb.dmibar_lo.set((self.config.dmibar as u32) | 1);
        hb.dmibar_hi.set(0);
        hb.epbar_lo.set((self.config.epbar as u32) | 1);
        hb.epbar_hi.set(0);

        hb.pam[0].set(0x30);
        for pam in &hb.pam[1..] {
            pam.set(0x33);
        }
    }

    /// Make both candidates visible only while DRAM/IGD clocks are initialized.
    fn enable_bootblock_devices(&self) {
        let hb = self.hostbridge_regs();
        let mut deven = hostbridge::DEVEN_D0F0;
        if self.config.enable_peg {
            deven |= hostbridge::DEVEN_D1F0;
        }
        if self.config.igd.enable_vga {
            deven |= hostbridge::DEVEN_D2F0;
        }
        if self.config.igd.enable_pipe_b {
            deven |= hostbridge::DEVEN_D2F1;
        }
        hb.deven.set(deven);
    }

    fn igd_ggc(&self) -> u16 {
        if !self.config.igd.enable_vga || self.peg_display {
            fstart_log::info!("gm965 IGD: disabled, GGC=0x0002");
            return 0x0002;
        }

        let (stolen_mb, gms) = match self.options.uma_mb {
            1 => (1, 1),
            4 => (4, 2),
            8 => (8, 3),
            16 => (16, 4),
            32 => (32, 5),
            48 => (48, 6),
            64 => (64, 7),
            size => {
                fstart_log::error!(
                    "gm965 IGD: unsupported stolen_memory_mb={}, using 32 MiB",
                    size as u32
                );
                (32, 5)
            }
        };
        let ggc = (gms as u16) << 4;
        fstart_log::info!(
            "gm965 IGD: stolen={} MiB GMS={} GGC={:#06x}",
            stolen_mb as u32,
            gms as u32,
            ggc as u32
        );
        ggc
    }

    fn early_mch_dmi_tweaks(&self) {
        self.mchbar().set_non_isoch_decode_mode_b();
        self.dmibar().clear_link_deemphasis_equalization();
    }

    fn tom(&self) -> u64 {
        let hb = self.hostbridge_regs();
        (u64::from(hb.tom.get() & 0x01ff)) << 27
    }

    fn touud(&self) -> u64 {
        let hb = self.hostbridge_regs();
        u64::from(hb.touud.get()) << 20
    }

    fn tolud(&self) -> u32 {
        let hb = self.hostbridge_regs();
        (u32::from(hb.tolud.get() & 0xfff0)) << 16
    }

    fn igd_stolen_base(&self) -> u32 {
        let hb = self.hostbridge_regs();
        if (hb.deven.get() & hostbridge::DEVEN_D2F0) == 0 || hb.ggc.get() & 0x70 == 0 {
            return 0;
        }
        ecam::EcamDevice::new(0, hostbridge::IGD_DEV, hostbridge::IGD_FUNC)
            .read32(hostbridge::IGD_BSM)
    }

    fn tseg_size(&self) -> u32 {
        let esmramc = self.hostbridge_regs().esmramc.get();
        super::gmch::tseg_size_bytes(esmramc).unwrap_or_else(|| {
            fstart_log::error!("gm965: bad TSEG size encoding");
            0
        })
    }

    fn tseg_base(&self) -> u32 {
        let top_reserved = match self.igd_stolen_base() {
            0 => self.tolud(),
            bsm => bsm,
        };
        top_reserved.saturating_sub(self.tseg_size())
    }

    fn usable_low_memory_top(&self) -> u32 {
        let mut top = self.tolud();
        let bsm = self.igd_stolen_base();
        if bsm != 0 {
            top = top.min(bsm);
        }
        let tseg = self.tseg_base();
        if tseg != 0 {
            top = top.min(tseg);
        }
        top
    }

    fn smm_region(&self) -> (u32, u32) {
        (self.tseg_base(), self.tseg_size())
    }

    fn write_smram(&self, val: u8) {
        self.hostbridge_regs().smram.set(val);
    }

    fn init_egress(&self) -> Result<(), ServiceError> {
        let ep = self.epbar();
        ep.reg(EpBar::VC0_LO).modify(VC_MAP_LO::TC_VC_MAP.val(0));
        ep.reg(EpBar::PVCCAP1)
            .modify(PVCCAP1_REG::EXTENDED_VC_COUNT.val(1));
        ep.write32(epbar::EPVC1MTS, 0x0a0a_0a0a);
        ep.reg(EpBar::VC1RCAP)
            .modify(EPVC1RCAP_REG::VC1_MTS.val(0x0a));
        ep.reg(EpBar::VC1RCTL).modify(VC1RCTL_REG::VC_ID.val(1));
        ep.reg(EpBar::VC1_LO).modify(VC_MAP_LO::TC_VC_MAP.val(0x40));
        for idx in 0..7 {
            ep.write32(epbar::portarb(idx), 0x5555_5555);
        }
        ep.write32(epbar::portarb(7), 0x0000_5555);
        ep.reg(EpBar::VC1RCTL).modify(VC1RCTL_REG::ARB_LOAD::SET);
        poll::wait_clear(&ep.reg(EpBar::VC1RSTS), VC1RSTS_REG::ARB_STATUS, 0x7_ffff)?;

        ep.reg(EpBar::VC1RCTL).modify(VC1RCTL_REG::VC_EN::SET);
        poll::wait_clear(
            &ep.reg(EpBar::VC1RSTS),
            VC1RSTS_REG::NEGOTIATION_PENDING,
            0x7_ffff,
        )?;
        Ok(())
    }

    fn init_dmi(&self) -> Result<(), ServiceError> {
        let dmi = self.dmibar();
        dmi.reg(DmiBar::VC0_LO).modify(VC_MAP_LO::TC_VC_MAP.val(0));
        dmi.reg(DmiBar::PVCCAP1)
            .modify(PVCCAP1_REG::EXTENDED_VC_COUNT.val(1));
        dmi.reg(DmiBar::VC1RCTL).modify(VC1RCTL_REG::VC_ID.val(1));
        dmi.reg(DmiBar::VC1_LO)
            .modify(VC_MAP_LO::TC_VC_MAP.val(0x40));
        dmi.reg(DmiBar::VC1RCTL).modify(VC1RCTL_REG::VC_EN::SET);

        poll::wait_clear(
            &dmi.reg(DmiBar::VC1RSTS),
            VC1RSTS_REG::NEGOTIATION_PENDING,
            0x7_ffff,
        )?;

        dmi.setbits32(0x0200, 3 << 13);
        dmi.clrbits32(0x0200, 1 << 21);
        dmi.reg(DmiBar::MISC200).modify(DMI200_REG::TOPO.val(2));
        dmi.write32(0x002c, 0x8600_0040);
        dmi.setbits32(0x00fc, (1 << 0) | (1 << 1) | (1 << 4));
        if self.stepping() < 0x02 {
            dmi.setbits32(0x00fc, 1 << 11);
        } else {
            dmi.clrbits32(0x00fc, 1 << 11);
        }
        dmi.clear_link_deemphasis_equalization();
        dmi.clrbits32(0x00f4, 1 << 4);
        dmi.setbits32(0x00f0, 3 << 24);
        for off in [0x0f04, 0x0f44, 0x0f84, 0x0fc4] {
            dmi.write32(off, 0x0705_0880);
        }
        for off in [0x0308, 0x0314, 0x0324, 0x0328, 0x0334, 0x0338] {
            dmi.setbits32(off, 0);
        }
        Ok(())
    }

    fn setup_rcrb(&self) {
        let ep = self.epbar();
        let dmi = self.dmibar();
        ep.reg(EpBar::ESD).modify(ESD_REG::COMPONENT_ID.val(1));
        ep.clrsetbits32(epbar::EPLE1D, 0xff << 16, (1 << 16) | 1);
        ep.write32(epbar::EPLE1A, self.config.dmibar as u32);

        let peg = ecam::EcamDevice::new(0, hostbridge::PEG_DEV, hostbridge::PEG_FUNC);
        if peg.read8(0) != 0xff {
            ep.clrsetbits32(epbar::EPLE2D, 0xff << 16, (1 << 16) | 1);
            peg.modify32(0x0144, !(0xff << 16), 1 << 16);
            peg.write32(0x0158, self.config.epbar as u32);
            peg.modify32(0x0150, !(0xff << 16), (1 << 16) | 1);
        }

        dmi.reg(DmiBar::ESD).modify(ESD_REG::COMPONENT_ID.val(1));
        dmi.write32(dmibar::DMILE1A, 0xfed1_c000);
        dmi.clrsetbits32(dmibar::DMILE1D, 0xffff << 16, (2 << 16) | 1);
        dmi.write32(dmibar::DMILE2A, self.config.epbar as u32);
        dmi.clrsetbits32(dmibar::DMILE2D, 0xff << 16, (1 << 16) | 1);
    }

    fn setup_aspm(&self) {
        let dmi = self.dmibar();
        dmi.setbits8(0x0e1c, 1);
        dmi.setbits16(0x0f00, 3 << 8);
        dmi.setbits16(0x0f00, 7 << 3);
        dmi.clrbits32(0x0f14, 1 << 17);
        dmi.clrbits16(0x0e1c, 1 << 8);
        if self.stepping() >= 0x02 {
            dmi.write32(0x0e2c, 0x88d0_7333);
        }
        dmi.reg(DmiBar::LCTL).modify(DMILCTL_REG::ASPM_CTRL.val(3));
        dmi.reg(DmiBar::LCAP)
            .modify(DMILCAP_REG::L0S_EXIT_LAT.val(2) + DMILCAP_REG::L1_EXIT_LAT.val(2));
        dmi.write8(0x0208 + 3, 0);
        dmi.clrbits32(0x0208, 3 << 20);
    }

    fn gm965_dmi_init(&self) -> Result<(), ServiceError> {
        self.init_egress()?;
        self.init_dmi()?;
        self.setup_rcrb();
        self.setup_aspm();
        fstart_log::info!("intel-gm965: DMI/egress link init complete");
        Ok(())
    }

    fn stepping(&self) -> u8 {
        ecam::EcamDevice::new(0, hostbridge::HOST_DEV, hostbridge::HOST_FUNC).read8(0x08)
    }

    fn fsb_clock(&self) -> raminit::FsbClock {
        raminit::FsbClock::from_mch(&self.mchbar())
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn cpu_supports_slfm(&self) -> bool {
        // SAFETY: MSR 0xee is the Intel Core/Core2 extended config MSR used by
        // coreboot to detect SLFM support on this platform.
        let value = unsafe { fstart_arch::x86::msr::rdmsr(0x00ee) };
        LocalRegisterCopy::<u64, IA32_EXT_CONFIG::Register>::new(value)
            .is_set(IA32_EXT_CONFIG::SLFM_SUPPORTED)
    }

    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    fn cpu_supports_slfm(&self) -> bool {
        false
    }

    fn gm965_pm_init(&self) {
        struct FsbPmValues {
            hgipmc2_hi: u16,
            hgipmc2_lo: u16,
            clkcfg_c16: u8,
            c2c3tt: u32,
            c3c4tt: u32,
        }

        let mch = self.mchbar();
        let fsb = self.fsb_clock();
        let pm = match fsb {
            raminit::FsbClock::Fsb533 => FsbPmValues {
                hgipmc2_hi: 0x0c3d,
                hgipmc2_lo: 0x0bb8,
                clkcfg_c16: 0x0b,
                c2c3tt: 0x0000_0480,
                c3c4tt: 0x0000_1780,
            },
            raminit::FsbClock::Fsb800 => FsbPmValues {
                hgipmc2_hi: 0x125c,
                hgipmc2_lo: 0x1194,
                clkcfg_c16: 0x10,
                c2c3tt: 0x0000_0700,
                c3c4tt: 0x0000_2380,
            },
            raminit::FsbClock::Fsb667 => FsbPmValues {
                hgipmc2_hi: 0x0f4c,
                hgipmc2_lo: 0x0ea6,
                clkcfg_c16: 0x0d,
                c2c3tt: 0x0000_0600,
                c3c4tt: 0x0000_1d80,
            },
        };
        let stepping = self.stepping();
        let peg = ecam::EcamDevice::new(0, hostbridge::PEG_DEV, hostbridge::PEG_FUNC);

        mch.write16(mchbar::CLKCFG_C14, 0x0010);
        if peg.read8(0) == 0xff {
            mch.setbits16(mchbar::CLKCFG_C14, 0x21);
        }
        mch.write16(mchbar::CLKCFG_C20, 0x0001);
        mch.write32(
            mchbar::UPMC3,
            match stepping {
                0x00 => 0x041f_06fd,
                0x01 => 0x041f_0efd,
                _ => 0x061f_0efd,
            },
        );
        mch.write8(mchbar::GIPMC1, 0x03);
        mch.setbits8(mchbar::PM_F10, 1 << 1);
        mch.write16(mchbar::HGIPMC2_HI, pm.hgipmc2_hi);
        mch.clrsetbits8(mchbar::CLKCFG_C16, 0x7f, pm.clkcfg_c16);
        mch.write8(mchbar::FSBPMC1, 0x03);
        mch.write16(mchbar::HGIPMC2_LO, pm.hgipmc2_lo);
        mch.setbits8(mchbar::PM_F10, 1 << 5);
        mch.clrsetbits16(mchbar::CLKCFG_C16, !0xc3ffu16, 0x3400);
        mch.write32(mchbar::PM_F60, 0x0103_0419);
        mch.write32(mchbar::C2C3TT, pm.c2c3tt);
        mch.write32(mchbar::C3C4TT, pm.c3c4tt);
        mch.write16(mchbar::PM_F08, 0x730f);
        mch.setbits32(mchbar::PM_F80, 1 << 31);
        mch.clrsetbits32(
            mchbar::PM_CTRL0,
            (1 << 19) | (1 << 13),
            (1 << 21) | (1 << 9) | (1 << 2),
        );
        let mut ctrl1 = mch.read32(mchbar::PM_CTRL1) & 0xfeff_ffff;
        ctrl1 |= 0x4220_0020;
        if stepping != 0 {
            ctrl1 |= 0x10;
        }
        mch.write32(mchbar::PM_CTRL1, ctrl1);
        mch.clrsetbits16(mchbar::PM_NOCARB, 0x07, 0x04);
        mch.clrbits32(mchbar::PM_NOCARB_HI, 1 << 18);
        mch.setbits32(
            mchbar::PM_NOCARB_HI,
            (1 << 29) | (1 << 13) | (1 << 11) | (1 << 8),
        );
        if stepping > 0x01 {
            mch.setbits32(mchbar::PM_NOCARB_HI, (1 << 5) | (1 << 4));
        }
        mch.setbits16(mchbar::PM_SCHED, 1);
        mch.clrbits32(mchbar::PM_SCHED_B90, (1 << 23) | (1 << 7));
        mch.setbits32(mchbar::PM_BD8, 0x0c);

        let clkcfg_low = mch.reg(MchBar::CLKCFG_LOW);
        if self.cpu_supports_slfm() {
            clkcfg_low.modify(CLKCFG_LOW_REG::NO_SLFM::CLEAR);
            clkcfg_low.modify(CLKCFG_LOW_REG::SLFM::SET);
            mch.setbits32(mchbar::PM_CTRL1, 1 << 31);
        } else {
            clkcfg_low.modify(CLKCFG_LOW_REG::SLFM::CLEAR);
            clkcfg_low.modify(CLKCFG_LOW_REG::NO_SLFM::SET);
            mch.clrbits32(mchbar::PM_CTRL1, 1 << 31);
        }

        fstart_log::info!(
            "intel-gm965: PM init complete stepping={} fsb_idx={}",
            stepping as u32,
            fsb as u32,
        );
    }

    fn thermal_sensor_init(
        &self,
        info: &raminit::RaminitInfo,
        smbus: &mut dyn fstart_core::services::SmBus,
    ) {
        const TSE2004_CAPABILITY: u8 = 0x00;
        const TSE2004_CONFIG: u8 = 0x01;
        const TSE2004_ALARM_HIGH: u8 = 0x02;
        const TSE2004_ALARM_LOW: u8 = 0x03;
        const TSE2004_CRITICAL: u8 = 0x04;
        const TSE2004_SLAVE_BASE: u8 = 0x18;

        let mut found = false;
        for (slot, dimm) in info.dimms.iter().enumerate() {
            if !dimm.present {
                continue;
            }
            let slave = TSE2004_SLAVE_BASE + slot as u8;
            if smbus.read_word(slave, TSE2004_CAPABILITY).is_err() {
                continue;
            }
            let _ = smbus.write_word(slave, TSE2004_ALARM_HIGH, 0x0a80);
            let _ = smbus.write_word(slave, TSE2004_CRITICAL, 0x0c80);
            let _ = smbus.write_word(slave, TSE2004_ALARM_LOW, 0x0000);
            let _ = smbus.write_word(slave, TSE2004_CONFIG, 0x0060);
            found = true;
        }

        self.mchbar()
            .write8(mchbar::THERMAL_ENABLE, if found { 0xd0 } else { 0 });
        if found {
            fstart_log::info!("intel-gm965: DIMM thermal sensors enabled");
        }
    }

    fn igd(&self) -> ecam::EcamDevice {
        ecam::EcamDevice::new(0, hostbridge::IGD_DEV, hostbridge::IGD_FUNC)
    }

    /// Visibility is needed for clock setup even when PEG owns the display.
    fn igd_visible(&self) -> bool {
        self.config.igd.enable_vga
            && (ecam::EcamDevice::new(0, hostbridge::HOST_DEV, hostbridge::HOST_FUNC)
                .read32(hostbridge::DEVEN)
                & hostbridge::DEVEN_D2F0)
                != 0
            && self.igd().is_present()
    }

    fn igd_enabled(&self) -> bool {
        let ggc = self.hostbridge_regs().ggc.get();
        // Never build a GTT inside TSEG when no graphics memory was reserved.
        ggc & 2 == 0 && ggc & 0x70 != 0 && self.igd_visible()
    }

    fn hide_unused_igd(&self) {
        let hb = self.hostbridge_regs();
        if hb.ggc.get() & 2 != 0 {
            hb.deven
                .set(hb.deven.get() & !(hostbridge::DEVEN_D2F0 | hostbridge::DEVEN_D2F1));
        }
    }

    fn igd_matches_platform(&self) -> bool {
        let igd = self.igd();
        gm965_igd_id_matches(igd.vendor_id(), igd.device_id())
    }

    /// Program the hardware GTT base register.
    ///
    /// Crestline keeps the GTT page table at the top of stolen memory
    /// (`TOLUD - 512 KiB`), which is where the vendor BIOS and Linux's GMCH
    /// layer expect it. Without `PGETBL_CTL` the display engine cannot resolve
    /// framebuffer addresses, so this must precede the modeset.
    fn gtt_setup(&self, bars: &super::igd::IgdBars) {
        let tolud = self.tolud();
        if tolud < 512 * 1024 {
            fstart_log::error!("intel-gm965: TOLUD too low for a GTT page table");
            return;
        }
        let gtt_base = tolud - 512 * 1024;
        // SAFETY: GTTMMADR was assigned by PCI enumeration and memory decoding
        // was enabled in `gma_non_display_init`.
        let gtt_mmio = unsafe { MmioWindow::new(bars.gtt_mmio as usize, IGD_GTTMMADR_SIZE) };
        super::igd::program_gtt_base(gtt_mmio, gtt_base, super::igd::PGETBL_ENABLED);
    }

    /// Hand the IGD to the shared GMA layer for the actual modeset.
    ///
    /// Best effort: a panel that will not come up leaves the machine booting
    /// headless rather than aborting the stage, matching coreboot.
    fn gma_display_init(&mut self, vbt: Option<&[u8]>) {
        let Some(bars) = self.igd_bars else {
            return;
        };
        let igd = self.igd();
        if !self.igd_matches_platform() {
            fstart_log::error!(
                "intel-gm965: unexpected IGD {:04x}:{:04x}, skipping display",
                igd.vendor_id(),
                igd.device_id()
            );
            return;
        }
        let stolen_base = self.igd_stolen_base();
        let addresses = super::igd::IgdAddresses {
            pci_bdf: PciAddress::new(0, 0, hostbridge::IGD_DEV, hostbridge::IGD_FUNC),
            gtt_mmio_base: bars.gtt_mmio,
            gtt_mmio_size: IGD_GTTMMADR_SIZE,
            gtt_pte_base: None,
            gmadr_base: Some(bars.gmadr),
            gmadr_size: super::igd::gmadr_size_from_msac(igd.read8(hostbridge::IGD_MSAC)),
            stolen_base: u64::from(stolen_base),
            stolen_size: self.tolud().saturating_sub(stolen_base),
            gtt_size: GM965_GTT_PAGE_TABLE_SIZE as u32,
            gcfgc: Some(igd.read16(hostbridge::GCFGC)),
        };
        self.display.initialize::<crate::gma::G45>(
            Cpu::Gm965,
            self.config.igd.display.as_ref(),
            &addresses,
            vbt,
        );
    }

    fn get_cdclk(&self) -> u32 {
        const CL_VCO_KHZ: [u32; 7] = [
            3_200_000, 4_000_000, 5_333_333, 6_400_000, 3_333_333, 3_566_667, 4_266_667,
        ];
        const DIV_3200: [u32; 3] = [16, 10, 8];
        const DIV_4000: [u32; 3] = [20, 12, 10];
        const DIV_5333: [u32; 3] = [24, 16, 14];
        let hpll_idx = (self.mchbar().read8(0x0c0f) & 7) as usize;
        let gcfgc = self.igd().read16(hostbridge::GCFGC);
        let cdclk_sel = ((gcfgc >> 8) & 0x1f).saturating_sub(1) as usize;
        if hpll_idx >= CL_VCO_KHZ.len() || cdclk_sel > 2 {
            return 200_000_000;
        }
        let vco = CL_VCO_KHZ[hpll_idx];
        let div = match vco {
            3_200_000 => DIV_3200[cdclk_sel],
            4_000_000 => DIV_4000[cdclk_sel],
            5_333_333 => DIV_5333[cdclk_sel],
            _ => return 200_000_000,
        };
        (vco / div) * 1000
    }

    fn freq_to_blc_pwm_ctl(&self, pwm_freq: u16, duty_perc: u8) -> u32 {
        let blc_mod = self.get_cdclk() / (128 * pwm_freq as u32);
        let duty = if duty_perc <= 100 {
            duty_perc as u32
        } else {
            100
        };
        (blc_mod << 16) | (blc_mod * duty / 100)
    }

    fn gma_pm_init_post_vbios(&self, gtt_mmio: MmioWindow) {
        let conf = &self.config.igd;
        if gtt_mmio.reg(panel::PP_ON_DELAYS).get() == 0 {
            gtt_mmio.reg(panel::PP_ON_DELAYS).write(
                panel::PpOnDelays::POWER_UP.val(u32::from(conf.panel_power_up_delay))
                    + panel::PpOnDelays::BACKLIGHT_ON.val(u32::from(conf.panel_backlight_on_delay)),
            );
        }
        if gtt_mmio.reg(panel::PP_OFF_DELAYS).get() == 0 {
            gtt_mmio.reg(panel::PP_OFF_DELAYS).write(
                panel::PpOffDelays::POWER_DOWN.val(u32::from(conf.panel_power_down_delay))
                    + panel::PpOffDelays::BACKLIGHT_OFF
                        .val(u32::from(conf.panel_backlight_off_delay)),
            );
        }
        if conf.panel_power_cycle_delay != 0 {
            gtt_mmio.reg(panel::PP_DIVISOR).write(
                panel::PpDivisor::REF_DIVISOR.val(self.get_cdclk() / 20_000 - 1)
                    + panel::PpDivisor::POWER_CYCLE.val(u32::from(conf.panel_power_cycle_delay)),
            );
        }
        gtt_mmio
            .reg(panel::BLC_PWM_CTL2)
            .write(panel::BlcPwmCtl2::ENABLE::SET);
        let ctl = if conf.default_pwm_freq == 0 {
            0x0610_0610
        } else {
            self.freq_to_blc_pwm_ctl(conf.default_pwm_freq, conf.duty_cycle)
        };
        gtt_mmio.reg(panel::BLC_PWM_CTL).set(ctl);
    }

    fn clear_gtt_table(gtt_mmio: MmioWindow) {
        // Match coreboot's non-libgfxinit GM965 path. GTTMMADR BAR0 is
        // 1 MiB total on Crestline: the lower 512 KiB is display MMIO and the
        // upper 512 KiB is the CPU-visible GTT page table. Clear the table so
        // stale firmware entries do not leak into the OS handoff before
        // gtt_setup() enables PGETBL_CTL for native modesetting.
        super::igd::clear_gtt_table(gtt_mmio.subwindow(
            GM965_GTT_PAGE_TABLE_OFFSET as u32,
            GM965_GTT_PAGE_TABLE_SIZE as u32,
        ));
    }

    fn gm965_igd_init(&self) {
        if !self.igd_visible() {
            return;
        }

        // Match coreboot gm965/igd.c, which mirrors the Phoenix BIOS IGD init
        // after GM965 PM/PEG setup. X61 normally takes the IGD-only path; keep
        // the PEG+IGD path for completeness.
        let hb = ecam::EcamDevice::new(0, hostbridge::HOST_DEV, hostbridge::HOST_FUNC);
        let deven = hb.read32(hostbridge::DEVEN);
        let peg = ecam::EcamDevice::new(0, hostbridge::PEG_DEV, hostbridge::PEG_FUNC);
        let peg_enabled = (deven & hostbridge::DEVEN_D1F0) != 0 && peg.is_present();
        fstart_log::info!(
            "gm965 IGD init: DEVEN={:#010x} PEG {}",
            deven,
            if peg_enabled { "present" } else { "absent" }
        );
        let mch = self.mchbar();
        if peg_enabled {
            mch.setbits8(mchbar::PM_F10, 1 << 0);
            if (mch.read8(mchbar::HPLLVCO) & 0x80) == 0 {
                mch.setbits32(mchbar::IOSCHED_190, 1 << 14);
                mch.setbits16(mchbar::IOSCHED_19E, (1 << 15) | (1 << 12));
            }
        } else {
            mch.write32(mchbar::IGD_HSYNC_VSYNC, 0xfd00_0000);
            mch.write8(mchbar::IGD_HSYNC_VSYNC + 4, 0xfd);

            let igd = self.igd();
            let gcfgc = igd.read16(hostbridge::GCFGC);
            let hpllvco = mch.read8(mchbar::HPLLVCO);
            let vco_field = ((gcfgc >> 8) & 0x1f) as usize;
            let fsb_bits = (hpllvco & 0x07) as usize;
            const DISPLAY_CLOCK_TABLE: [[u16; 4]; 3] =
                [[200, 200, 222, 0], [320, 333, 333, 0], [400, 400, 381, 0]];
            if (1..=3).contains(&vco_field) && fsb_bits <= 3 {
                let clock = DISPLAY_CLOCK_TABLE[vco_field - 1][fsb_bits];
                if clock != 0 {
                    let cc = (igd.read16(hostbridge::IGD_DISPLAY_CLOCK) & 0xfc00) | clock;
                    igd.write16(hostbridge::IGD_DISPLAY_CLOCK, cc);
                }
            }

            mch.setbits32(mchbar::PM_CTRL0, 1 << 31);
        }
    }

    fn gma_non_display_init(&self, bars: &super::igd::IgdBars) {
        let igd = self.igd();
        igd.or16(
            hostbridge::PCI_COMMAND,
            hostbridge::PCI_CMD_MEMORY | hostbridge::PCI_CMD_MASTER,
        );
        igd.and8_or8(hostbridge::IGD_MSAC, !0x3, 0x2);
        igd.write8(hostbridge::IGD_GDRST, 1);
        fstart_arch::x86::udelay(50);
        igd.write8(hostbridge::IGD_GDRST, 0);
        let mut timeout = 1_000_000u32;
        while (igd.read8(hostbridge::IGD_GDRST) & 1) != 0 && timeout != 0 {
            timeout -= 1;
            core::hint::spin_loop();
        }
        // SAFETY: GTTMMADR was assigned by PCI enumeration and memory decoding
        // is enabled above.
        let gtt_mmio = unsafe { MmioWindow::new(bars.gtt_mmio as usize, IGD_GTTMMADR_SIZE) };
        Self::clear_gtt_table(gtt_mmio);
        if self.config.igd.enable_pipe_b {
            let igd_alt = ecam::EcamDevice::new(0, hostbridge::IGD_DEV, hostbridge::IGD_ALT_FUNC);
            if igd_alt.is_present() {
                igd_alt.or16(hostbridge::PCI_COMMAND, hostbridge::PCI_CMD_MASTER);
            }
        }
        self.gma_pm_init_post_vbios(gtt_mmio);
        fstart_log::info!("intel-gm965: IGD non-display init complete");
    }

    /// Program the MCHBAR DMA-remap bars (coreboot `init_iommu()`).
    ///
    /// Without these, DMA from the ME, IGD, and other VC0 sources aborts on
    /// the remap registers' power-on state. The "IOMMU" bases are fixed
    /// scratch windows below the TOLUD area, not a real VT-d engine — this
    /// chipset has none.
    fn init_dma_remap_bars(&self) {
        const IOMMU_BASE_VC1: u32 = 0xfed9_0000; // HDA @ 0:1b.0
        const IOMMU_BASE_GFX: u32 = 0xfed9_1000; // IGD @ 0:2.0-1
        const IOMMU_BASE_ME: u32 = 0xfed9_2000; // ME @ 0:3.0-3
        const IOMMU_BASE_VC0: u32 = 0xfed9_3000; // all other DMA sources

        let mch = self.mchbar();
        // VC1 remap always points at the fixed IOMMU window.
        mch.write32(0x28, IOMMU_BASE_VC1 | 1);
        // The official B2-stepping workaround is an SMI every 64 ms; locking
        // the GFX remap off is the saner choice, like coreboot.
        if self.stepping() == 6 {
            mch.write32(0x18, 0);
        } else {
            mch.write32(0x18, IOMMU_BASE_GFX | 1);
        }
        // ME remap on only when the ME device is present.
        let me_active = ecam::EcamDevice::new(0, 3, 0).read8(0x0a) != 0xff;
        mch.write32(0x10, if me_active { IOMMU_BASE_ME | 1 } else { 0 });
        mch.write32(0x20, IOMMU_BASE_VC0 | 1);

        if self.stepping() == 7 {
            mch.setbits8(0xffc, 1 << 4);
            let peg = ecam::EcamDevice::new(0, hostbridge::PEG_DEV, hostbridge::PEG_FUNC);
            if peg.read8(0) != 0xff {
                peg.or32(0xfc, 1 << 15);
            }
        }

        // Final enable.
        mch.setbits8(0x94, 1 << 3);
        fstart_log::info!("intel-gm965: DMA remap bars initialized");
    }

    /// Mark the northbridge scratchpad the same way coreboot does after
    /// GM965 romstage completion. Useful for detecting a warm path later.
    pub fn write_coreboot_scratchpad_marker(&self) {
        self.mchbar().write16(mchbar::SSKPD, 0xcafe);
    }
}

/// The stolen-memory sizes the GMS field encodes, in MiB.
const UMA_SIZES: &[fstart_options::Choice] = &[
    fstart_options::Choice::new(1, "1 MiB"),
    fstart_options::Choice::new(4, "4 MiB"),
    fstart_options::Choice::new(8, "8 MiB"),
    fstart_options::Choice::new(16, "16 MiB"),
    fstart_options::Choice::new(32, "32 MiB"),
    fstart_options::Choice::new(48, "48 MiB"),
    fstart_options::Choice::new(64, "64 MiB"),
];

impl IntelGm965 {
    /// The fixed identity of the PCI root bridge, for its description and
    /// the MCFG.
    fn root_info(&self) -> PciRootInfo {
        PciRootInfo {
            segment: 0,
            ecam_base: self.config.ecam_base,
            bus_start: 0,
            bus_end: self.config.ecam_buses.saturating_sub(1).min(255) as u8,
        }
    }
}

impl crate::IntelNorthbridgeDriver for IntelGm965 {
    type Config = IntelGm965Config;
    const ACPI_PCI_ROOT_NAME: &'static str = "PCI0";
    const ACPI_IGD_NAME: &'static str = "GFX0";

    fn pci_root(&self) -> Result<fstart_pci::PciRoot, fstart_pci::PciEcamError> {
        use fstart_pci::PciRole::Own;
        let config = self.config;
        // What the chipset decodes itself, on top of what every host
        // bridge forwards.
        let chipset = [
            Own.mmio(config.ecam_base, u64::from(config.ecam_buses) << 20),
            Own.mmio(0xfed1_c000, 0x4000), // RCBA
            Own.mmio(config.mchbar, 0x4000),
            Own.mmio(config.dmibar, 0x1000),
            Own.mmio(config.epbar, 0x1000),
            // TXT, and the chipset's reserved block above the TPM.
            Own.mmio(0xfed2_0000, 0x2_0000),
            Own.mmio(0xfed4_5000, 0x4_b000),
        ];
        fstart_pci::PciRoot::new(
            self.root_info(),
            (crate::host_bridge::forwarded(self.low_dram_end, None).into_iter()).chain(chipset),
        )
    }

    type Options = crate::igd::options::Options;
    const KNOBS: &'static [fstart_options::Knob<Self::Options>] =
        &[crate::igd::options::uma(UMA_SIZES)];

    fn board_options(config: &Self::Config) -> Self::Options {
        crate::igd::options::Options::new(config.igd.enable_vga, config.igd.stolen_memory_mb)
    }

    fn options(&self) -> Self::Options {
        self.options
    }

    fn set_options(&mut self, options: Self::Options) {
        self.options = options;
    }

    fn new_from_config(config: &'static Self::Config) -> Result<Self, ServiceError> {
        Ok(Self {
            config,
            options: Self::board_options(config),
            detected_size: 0,
            boot_path: crate::BootPath::Normal,
            s3_enabled: false,
            peg_display: false,
            low_dram_end: None,
            display: super::igd::IgdDisplay::new(),
            igd_bars: None,
            memory_info: None,
        })
    }

    fn config(&self) -> &'static Self::Config {
        self.config
    }

    fn pre_console_init(&mut self) -> Result<(), ServiceError> {
        self.enable_ecam();
        Ok(())
    }

    fn early_init(&mut self) -> Result<(), ServiceError> {
        self.setup_bars_and_pam();
        self.enable_bootblock_devices();
        self.early_mch_dmi_tweaks();
        if self.config.enable_peg {
            self.peg_display = peg::has_display();
            if !self.peg_display {
                let deven = &self.hostbridge_regs().deven;
                deven.set(deven.get() & !hostbridge::DEVEN_D1F0);
            }
        }
        fstart_log::info!("intel-gm965: early init complete");
        Ok(())
    }

    fn ramstage_early_init(&mut self) -> Result<(), ServiceError> {
        self.setup_bars_and_pam();
        self.early_mch_dmi_tweaks();
        // DEVEN/GGC already describe the selection used by the memory map.
        // In particular, never re-probe PEG or re-enable a no-stolen-memory IGD.
        self.peg_display = self.hostbridge_regs().deven.get() & hostbridge::DEVEN_D1F0 != 0;
        self.hide_unused_igd();
        Ok(())
    }

    fn set_boot_path(&mut self, boot: crate::BootPath) {
        self.boot_path = boot;
    }
    fn set_s3_enabled(&mut self, enabled: bool) {
        self.s3_enabled = enabled;
    }
    fn memory_info(&self) -> Option<fstart_core::memory_info::MemoryInfo> {
        self.memory_info
    }
    fn supports_s3_replay(&self) -> bool {
        // Enable the implemented retained-memory path for hardware testing.
        // Training identity/frequency and retained-stage checks still apply.
        true
    }
    fn prepare_resume_reset(&self) {
        raminit::prepare_resume_reset(&self.mchbar());
    }

    fn training_identity(&self) -> Option<[u8; 32]> {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        {
            let hb = self.hostbridge_regs();
            Some(crate::generic::training::identity(
                b"gm965-raminit-v2",
                &self.config.spd_addresses,
                self.igd_ggc(),
                LocalRegisterCopy::<u32, CLKCFG_REG::Register>::new(u32::from(
                    self.mchbar().read8(mchbar::CLKCFG),
                ))
                .read(CLKCFG_REG::FSB) as u8,
                crate::generic::training::HardwareIdentity {
                    vendor_id: hb.vendor_id.get(),
                    device_id: hb.device_id.get(),
                    revision_id: hb.revision_id.get(),
                    capabilities: [hb.capid0.get(), hb.capid0_hi.get()],
                    cpu_signature: fstart_arch::x86::cpuid(1).0,
                },
            ))
        }
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        {
            None
        }
    }

    fn early_post_dram_init(&mut self) -> Result<(), ServiceError> {
        self.gm965_dmi_init()
    }

    fn finish_early_post_dram_init(&mut self) -> Result<(), ServiceError> {
        self.gm965_pm_init();
        self.gm965_igd_init();
        // Only now hide the unused IGD: raminit and PM setup use its clocks.
        self.hide_unused_igd();
        self.write_coreboot_scratchpad_marker();
        Ok(())
    }

    fn post_dram_init(&mut self) -> Result<(), ServiceError> {
        // PCI-facing DMA-remap setup stays in ramstage, not DMI/DRAM PM.
        self.init_dma_remap_bars();
        if self.hostbridge_regs().deven.get() & hostbridge::DEVEN_D1F0 != 0 {
            peg::init();
        }
        Ok(())
    }

    /// Ramstage: bring the IGD and, when the board asked for it, the display up.
    ///
    /// coreboot runs the IGD device init here (`gma_func0_init`), and the
    /// OpRegion needs the mainstage heap, so neither belongs in the bootblock.
    fn resume_init(&mut self, opregion: Option<u32>) -> Result<(), ServiceError> {
        self.enable_ecam();
        // Coreboot intel_gma_restore_opregion(); the OS restores the display.
        if let Some(address) = opregion.filter(|_| self.igd_enabled()) {
            super::igd::register_opregion(&self.igd(), super::igd::OpRegionSci::Swsci, address);
        }
        Ok(())
    }

    fn stage_local_init(&mut self) -> Result<(), ServiceError> {
        self.enable_ecam();
        if self.config.igd.display.is_some() && self.igd_enabled() {
            // Consume the windows PCI enumeration assigned; never re-program them.
            self.igd_bars = super::igd::assigned_bars(&self.igd(), false);
            match &self.igd_bars {
                Some(bars) => {
                    self.gma_non_display_init(bars);
                    self.gtt_setup(bars);
                }
                None => fstart_log::error!("intel-gm965: IGD windows unassigned, skipping display"),
            }
        }
        Ok(())
    }

    fn post_verify_init(
        &mut self,
        opregion: super::igd::OpRegionMemory<'_>,
    ) -> Result<(), ServiceError> {
        // The OpRegion embeds the VBT out of the verified boot media, and the
        // modeset reads the same bytes for its panel and DDC policy.
        if !self.igd_enabled() {
            return Ok(());
        }
        let vbt = super::igd::publish_opregion(
            &self.igd(),
            super::igd::OpRegionSci::Swsci,
            &self.config.igd.vbt,
            opregion,
        );
        if self.config.igd.display.is_some() {
            self.gma_display_init(vbt);
        }
        Ok(())
    }

    fn framebuffer_info(&self) -> Option<fstart_core::services::FramebufferInfo> {
        self.display.framebuffer_info()
    }

    fn memory_detected(&mut self, e820: &fstart_core::services::memory_detect::E820State) {
        self.low_dram_end = crate::host_bridge::low_dram_end(e820);
    }
}

fn gm965_ramtest_probe(addr: usize, top: usize) -> Result<(), ServiceError> {
    let addr = addr & !0x3;
    let Some(end) = addr.checked_add(core::mem::size_of::<u32>()) else {
        return Err(ServiceError::HardwareError);
    };
    if addr < 0x0010_0000 || end > top {
        return Ok(());
    }

    let p = addr as *mut u32;
    let addr_pattern = (addr as u32).rotate_left(13) ^ 0xa5a5_5a5a;
    const FIXED_PATTERNS: [u32; 4] = [0x0000_0000, 0xffff_ffff, 0x5555_5555, 0xaaaa_aaaa];

    fstart_log::info!("gm965 ramtest: testing DRAM at {:#x}", addr);
    // SAFETY: Called only after successful GM965 DRAM training. The caller
    // passes the top of fstart-usable low DRAM, so the probed address is below
    // IGD stolen memory, GTT, and TSEG reservations. The original word is
    // restored before returning.
    unsafe {
        let old = read32(p);
        for pattern in FIXED_PATTERNS
            .iter()
            .copied()
            .chain(core::iter::once(addr_pattern))
        {
            write32(p, pattern);
            let got = read32(p);
            if got != pattern {
                write32(p, old);
                fstart_log::error!(
                    "gm965 ramtest: failed at {:#x}: wrote {:#x}, read {:#x}",
                    addr,
                    pattern,
                    got
                );
                return Err(ServiceError::HardwareError);
            }
        }
        write32(p, old);
    }
    fstart_log::info!("gm965 ramtest: passed at {:#x}", addr);
    Ok(())
}

fn gm965_lower_memory_test(test_top: u32) -> Result<(), ServiceError> {
    let top = test_top as usize;
    if top <= 0x0010_0000 + core::mem::size_of::<u32>() {
        fstart_log::error!("gm965 ramtest: invalid usable top {:#x}", top);
        return Err(ServiceError::HardwareError);
    }

    gm965_ramtest_probe(0x0010_0000, top)?;

    let postcar_stack_probe = 0x0310_0000usize.saturating_sub(core::mem::size_of::<u32>());
    gm965_ramtest_probe(postcar_stack_probe, top)?;

    let high_probe = if top > 32 * 1024 * 1024 {
        top - 16 * 1024 * 1024
    } else {
        top - 4096
    };
    gm965_ramtest_probe(high_probe, top)
}

impl MemoryDetector for IntelGm965 {
    fn detect_memory(&self, entries: &mut [E820Entry]) -> Result<usize, ServiceError> {
        let MemoryBounds {
            usable_top,
            tolud,
            tom,
            touud,
            raw_touud,
        } = self.memory_bounds();

        if tom <= 0x0010_0000
            || tolud <= 0x0010_0000
            || usable_top <= 0x0010_0000
            || usable_top > tolud
        {
            fstart_log::error!(
                "gm965: invalid memory map TOM/TOUUD/TOLUD/usable {:#x}/{:#x}/{:#x}/{:#x}",
                tom,
                raw_touud,
                tolud,
                usable_top
            );
            return Err(ServiceError::HardwareError);
        }

        let count = build_pc_compatible_e820(entries, usable_top, touud, tolud)?;
        fstart_arch::x86::mtrr::set_ram_wb_ranges_from(
            entries[..count]
                .iter()
                .filter(|entry| entry.kind == E820Kind::Ram as u32)
                .map(|entry| (entry.addr, entry.size)),
        )?;
        fstart_log::info!(
            "gm965: detected memory map usable={:#x} TOLUD={:#x} TOM={:#x} TOUUD={:#x} TSEG={:#x}+{:#x}",
            usable_top,
            tolud,
            tom,
            touud,
            self.tseg_base(),
            self.tseg_size()
        );
        Ok(count)
    }

    fn total_ram_bytes(&self) -> Result<u64, ServiceError> {
        Ok(self.tom())
    }
}

impl fstart_core::services::MemoryInit for IntelGm965 {
    type Input<'a> = crate::SpdTraining<'a>;
    type Output = Option<usize>;

    /// Read the SPDs, then train or replay a cached training the SPDs still
    /// match. After the memory test, program the DIMM thermal sensors and
    /// capture the training.
    fn bring_up(
        &mut self,
        crate::SpdTraining {
            smbus,
            cached,
            capture,
        }: crate::SpdTraining<'_>,
    ) -> Result<Option<usize>, ServiceError> {
        let mut info = raminit::probe_dimms(&mut *smbus, &self.config.spd_addresses, cached)?;
        self.detected_size = info.total_bytes();
        raminit::initialize(
            &mut info,
            &self.mchbar(),
            self.igd_ggc(),
            self.boot_path,
            cached,
        )?;
        self.memory_info = Some(info.memory_info(&self.config.spd_addresses));
        if self.boot_path == crate::BootPath::S3Resume {
            return Ok(None);
        }
        self.memory_test()?;
        self.thermal_sensor_init(&info, smbus);
        if capture.is_empty() {
            return Ok(None);
        }
        Ok(Some(info.capture_training(capture)?))
    }
}

struct MemoryBounds {
    usable_top: u32,
    tolud: u32,
    tom: u64,
    touud: u64,
    raw_touud: u64,
}

impl IntelGm965 {
    /// Compute memory decode bounds from hardware registers.
    fn memory_bounds(&self) -> MemoryBounds {
        let tom = self.tom();
        let tolud = self.tolud();
        let usable_top = self.usable_low_memory_top();
        let raw_touud = self.touud();
        let max_reclaim = 0x1_0000_0000u64.saturating_sub(u64::from(tolud));
        let touud = if raw_touud > 0x1_0000_0000 && raw_touud <= tom.saturating_add(max_reclaim) {
            raw_touud
        } else {
            tom
        };
        MemoryBounds {
            usable_top,
            tolud,
            tom,
            touud,
            raw_touud,
        }
    }

    fn memory_test(&self) -> Result<(), ServiceError> {
        let bounds = self.memory_bounds();

        let mut entries = [E820Entry::zeroed(); 8];
        let count =
            build_pc_compatible_e820(&mut entries, bounds.usable_top, bounds.touud, bounds.tolud)?;
        fstart_arch::x86::mtrr::set_ram_wb_ranges_from(
            entries[..count]
                .iter()
                .filter(|entry| entry.kind == E820Kind::Ram as u32)
                .map(|entry| (entry.addr, entry.size)),
        )?;
        fstart_log::info!(
            "gm965: dynamic WB MTRR ranges set (TOLUD {:#x}, usable top {:#x})",
            bounds.tolud,
            bounds.usable_top
        );
        gm965_lower_memory_test(bounds.usable_top)
    }
}

impl fstart_arch::x86::cpu::intel::smm::SmramControl for IntelGm965 {
    fn tseg(&self) -> Option<(u64, u32)> {
        let (base, size) = self.smm_region();
        (size != 0).then_some((u64::from(base), size))
    }
    fn smram_open(&self) -> bool {
        self.write_smram(crate::gmch::smram::open());
        crate::gmch::smram::is_open(self.hostbridge_regs().smram.get())
    }
    fn smram_close(&self) {
        self.write_smram(crate::gmch::smram::closed());
    }
    fn smram_lock(&self) -> bool {
        self.write_smram(crate::gmch::smram::locked());
        crate::gmch::smram::is_locked(self.hostbridge_regs().smram.get()) && self.tseg().is_some()
    }
}

// ---------------------------------------------------------------------------
// ACPI device implementation — GM965 host bridge / PCI0
// ---------------------------------------------------------------------------

#[cfg(test)]
mod acpi_tests;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod thermal_tests;

mod acpi_impl {
    extern crate alloc;

    use crate::IntelNorthbridgeDriver;
    use alloc::vec::Vec;
    use fstart_acpi::device::AcpiDevice;
    use fstart_acpi_macros::acpi_dsl;

    use super::*;

    impl AcpiDevice for IntelGm965 {
        type Config = IntelGm965Config;

        /// Produce GM965/X61 PCI root-bridge DSDT content.
        ///
        /// The generated `PCI0` scope mirrors the coreboot GM965 namespace at
        /// a boot-critical level: host-bridge identity, MCHC PCI config field
        /// access, PDRC reserved chipset MMIO ranges, PEG/GFX device stubs,
        /// root PCI resources, `_OSC`, `_PIC`, sleep states, and CPU device
        /// objects. The platform places the ICH8's devices in this root.
        fn dsdt_aml(&self, _config: &Self::Config) -> Vec<u8> {
            // The GTTMMADR window PCI enumeration assigned; zero while the
            // IGD is absent or the mainstage has not resolved it.
            let gttmmio = self.igd_bars.map_or(0, |bars| bars.gtt_mmio);

            let mut aml: Vec<u8> = acpi_dsl! {
                Device(#{const name Self::ACPI_PCI_ROOT_NAME}) {
                    Name("_HID", EisaId("PNP0A08"));
                    Name("_CID", EisaId("PNP0A03"));
                    Name("_SEG", 0u32);
                    Name("_BBN", 0u32);
                    Name("_UID", 0u32);

                    Device("MCHC") {
                        Name("_ADR", 0x00000000u32);
                        OperationRegion("MCHP", PciConfig, 0x00u32, 0x100u32);
                        Field("MCHP", DWordAcc, NoLock, Preserve) {
                            Offset(0x40),
                            EPEN, 1,
                            , 11,
                            EPBR, 24,
                            Offset(0x48),
                            MHEN, 1,
                            , 13,
                            MHBR, 22,
                            Offset(0x54),
                            , 1,
                            PEGE, 1,
                            , 1,
                            IGDE, 1,
                            Offset(0x60),
                            PXEN, 1,
                            PXSZ, 2,
                            , 23,
                            PXBR, 10,
                            Offset(0x68),
                            DMEN, 1,
                            , 11,
                            DMBR, 24,
                            Offset(0x90),
                            , 4,
                            PM0H, 2,
                            , 2,
                            Offset(0x91),
                            PM1L, 2,
                            , 2,
                            PM1H, 2,
                            , 2,
                            Offset(0x92),
                            PM2L, 2,
                            , 2,
                            PM2H, 2,
                            , 2,
                            Offset(0x93),
                            PM3L, 2,
                            , 2,
                            PM3H, 2,
                            , 2,
                            Offset(0x94),
                            PM4L, 2,
                            , 2,
                            PM4H, 2,
                            , 2,
                            Offset(0x95),
                            PM5L, 2,
                            , 2,
                            PM5H, 2,
                            , 2,
                            Offset(0x96),
                            PM6L, 2,
                            , 2,
                            PM6H, 2,
                            , 2,
                            Offset(0xA0),
                            TOM_, 8,
                            Offset(0xB0),
                            , 4,
                            TLUD, 12,
                        }
                    }

                    Method("_OSC", 4, NotSerialized) {
                        Return(Arg3);
                    }


                    Device("PEGP") {
                        Name("_ADR", 0x00010000u32);
                        Method("_STA", 0, NotSerialized) {
                            If (#{const "\\_SB_.PCI0.MCHC.PEGE"}) { Return(0x0fu32); }
                            Return(0u32);
                        }
                        Device("DGPU") {
                            Name("_ADR", 0u32);
                            Method("_STA", 0, NotSerialized) {
                                If (#{const "\\_SB_.PCI0.MCHC.PEGE"}) { Return(0x0fu32); }
                                Return(0u32);
                            }
                        }
                        Name("_PRT", Package(
                            Package(0x0000FFFFu32, 0u32, 0u32, 16u32),
                            Package(0x0000FFFFu32, 1u32, 0u32, 17u32),
                            Package(0x0000FFFFu32, 2u32, 0u32, 18u32),
                            Package(0x0000FFFFu32, 3u32, 0u32, 19u32)
                        ));
                    }
                }
            }
            .into();

            // PCI0's `_CRS` is the platform's: from the root bridge it enumerated.
            // MCHBAR/DMIBAR/EPBAR/RCBA, HPET and the TPM are motherboard
            // resources in PDRC.
            let pci0 = crate::igd::gfx0_acpi_node::<Self>(gttmmio);
            aml.extend(
                fstart_acpi::aml_linker::scope_vec(
                    const { crate::namespace::pci_root::<Self>() }.as_str(),
                    &pci0,
                )
                .expect("GM965 PCI0 scope emission failed"),
            );

            aml.extend_from_slice(&acpi_dsl! {
                Scope("\\") {
                    Name("PICM", 0u32);
                    Method("_PIC", 1, NotSerialized) {
                        PICM = Arg0;
                    }
                    Name("_S0_", Package(0u32, 0u32, 0u32, 0u32));
                    Name("_S4_", Package(6u32, 4u32, 0u32, 0u32));
                    Name("_S5_", Package(7u32, 0u32, 0u32, 0u32));
                    // CPU power-management objects are appended below using the
                    // coreboot-derived SpeedStep/C-state generator.
                }
            });

            if self.s3_enabled {
                aml.extend_from_slice(&acpi_dsl! { Scope("\\") {
                    Name("_S3_", Package(5u32, 0u32, 0u32, 0u32));
                } });
            }

            aml.extend_from_slice(
                &fstart_acpi::aml_linker::scope_vec(
                    "\\",
                    &crate::cpu::core2_aml::cpu_devices_aml(2, &crate::cpu::CORE2_MOBILE_CSTATES),
                )
                .expect("GM965 required CPU scope emission failed"),
            );

            aml
        }

        /// Produce an MCFG table for the GM965 PCIEXBAR ECAM window.
        fn extra_tables(&self, _config: &Self::Config) -> Vec<Vec<u8>> {
            alloc::vec![crate::gmch::acpi::mcfg(self.root_info())]
        }
    }
}
