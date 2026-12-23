//! DXE env tasks shared by Taishan and Huashan (FCH_SP3 §3.2).

use tock_registers::interfaces::{ReadWriteable, Writeable};

use super::sci_map;
use crate::fch::acpimmio::{
    self, GPIO, IOMUX, MISC, PM, PM_ACPI_CONFIG, PM_DECODE, PM_RTC_SHADOW, PM_S5_RESET_STATUS,
    RtcShadow,
};
use crate::fch::{FchHw, alink, uart};
use crate::fch::{Huashan, Sp3};
use crate::window::{Window, apply, update};

/// What the platform does when AC power returns (PMx5B, FCH_SP3 §8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PowerFailState {
    /// Stay off (the donor default on all generations).
    #[default]
    Off,
    On,
    Previous,
}

impl PowerFailState {
    /// The option values, as coreboot's `power_on_after_fail` stores them.
    pub const CHOICES: &'static [fstart_options::Choice] = &[
        fstart_options::Choice::new(0, "Power off"),
        fstart_options::Choice::new(1, "Power on"),
        fstart_options::Choice::new(2, "Last state"),
    ];

    /// The option value ([`Self::CHOICES`]).
    pub const fn option(self) -> u32 {
        match self {
            Self::Off => 0,
            Self::On => 1,
            Self::Previous => 2,
        }
    }

    /// The state of an option value; anything unknown stays off.
    pub const fn from_option(value: u32) -> Self {
        match value {
            1 => Self::On,
            2 => Self::Previous,
            _ => Self::Off,
        }
    }
}

/// Set PMx5B's low nibble, preserving the RTC shadow's high nibble.
/// Songshan uses the same operation (S8040 V2.00 FchSongshanDxe:
/// `(old & 0xf0) | (policy & 3) | 4` at `0xfed8035b`).
pub fn restore_ac_power(hw: &impl FchHw, state: PowerFailState) {
    hw.acpi().at(PM_RTC_SHADOW).modify(
        RtcShadow::BIT3::CLEAR
            + RtcShadow::POWER_STATE::SET
            + match state {
                PowerFailState::Off => RtcShadow::POWER_FAILURE::Off,
                PowerFailState::On => RtcShadow::POWER_FAILURE::On,
                PowerFailState::Previous => RtcShadow::POWER_FAILURE::Previous,
            },
    );
}

/// Policy of [`hw_acpi`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EnvPolicy {
    pub power_fail: PowerFailState,
    /// Spread the PCIe reference clocks (Rome and Milan; [`hw_acpi_pre`]).
    /// AMD's default is on, the S8030's Milan image and the MJ11 have it
    /// off; off by default here, which keeps a clean reference clock.
    pub spread_spectrum: bool,
}

/// af5f: ACPI config, SCI map, (ZP) clock generator, Huashan PM bits and
/// the board's reference clock spread (`policy.spread_spectrum`).
/// The donor also stores a pointer to its FCH data block in CMOS RAM
/// `0x608..0x60B` for its SMM code; fstart's SMM does not use it.
///
/// Returns whether the reference clock now spreads; `None` on Naples,
/// whose clock generator table always spreads it.
pub fn hw_acpi_pre<H: FchHw>(hw: &H, version: Sp3, policy: &EnvPolicy) -> Option<bool> {
    let table = sci_map(version);
    let acpi = hw.acpi();
    if version == Sp3::Zp {
        update::<u8, _>(acpi, PM + 0xCC, 0x04, 0x03);
    }
    program_pre_acpi(acpi, table, version != Sp3::Zp, 0, 0);
    match version {
        Sp3::Zp => {
            apply(acpi, super::super::tables::CLOCK_GEN_NAPLES);
            None
        }
        Sp3::Huashan(_) => {
            // PMxC0 byte: write-1-to-clear ThermalTrip.
            acpi.write8(PM_S5_RESET_STATUS.offset, 0x01);
            if version == Sp3::Huashan(Huashan::Ssp) {
                acpi.reg::<u16, ()>(PM + 0x3C).set(0x0E80);
            }
            acpi.write8(PM + 0x70, 0x01);
            Some(acpimmio::cg1_spread_spectrum(acpi, policy.spread_spectrum))
        }
    }
}

pub(crate) fn program_pre_acpi(
    acpi: &impl Window,
    table: &[crate::window::Op],
    program_ext_control: bool,
    pm_ba_clear: u8,
    pm_bc_clear: u8,
) {
    // AcpiCfg: DecEnAcpi, GblEnEn, RtcEnEn, TmrEnEn.
    acpi.write8(PM_ACPI_CONFIG.offset, 0x17);
    if program_ext_control {
        acpi.write8(PM_ACPI_CONFIG.offset + 2, 0x06);
    }
    // AcpiCfg[29] RtcWakeAlarm off.
    update::<u8, _>(acpi, PM_ACPI_CONFIG.offset + 3, 0x20, 0);
    update::<u8, _>(acpi, PM + 0xBA, pm_ba_clear, 0x08);
    update::<u8, _>(acpi, PM + 0xBC, pm_bc_clear, 0x02);
    apply(acpi, table);
}

/// af50: HW ACPI env: SMBus function IDs, PM and decode bits, AC-loss
/// policy, HPET.
pub fn hw_acpi<H: FchHw>(hw: &H, version: Sp3, policy: &EnvPolicy) {
    let acpi = hw.acpi();
    // D14F0x10/x11 (SMBus function; ZP leaves them 0). Unnamed.
    let (b10, b11) = match version {
        Sp3::Zp => (0, 0),
        Sp3::Huashan(_) => (1, 6),
    };
    smbus_function(hw, b10, b11);
    update::<u8, _>(acpi, PM + 0xED, 0, 0x02);
    update::<u8, _>(acpi, PM + 0xBB, 0x40, 0);
    // AcpiCfg[31:24]: PcieNative, WakePinAsGevent on; PcieWakMask (ZP also
    // RstUSBS5) off.
    match version {
        Sp3::Zp => update::<u8, _>(acpi, PM_ACPI_CONFIG.offset + 3, 0x23, 0x08),
        Sp3::Huashan(_) => update::<u8, _>(acpi, PM_ACPI_CONFIG.offset + 3, 0x22, 0x09),
    }
    // PMx02 [4:3]/[2] (Milan does this in ResetHwAcpi).
    if version != Sp3::Huashan(Huashan::Gn) {
        update::<u8, _>(acpi, PM + 0x02, 0x18, 0x04);
    }
    if version == Sp3::Zp {
        update::<u8, _>(acpi, PM + 0x81, 0, 0x18);
        acpi.write8(PM + 0x94, 0x01);
        update::<u8, _>(acpi, PM + 0x83, 0x01, 0x20);
    }
    update::<u8, _>(acpi, MISC + 0x6E, 0, 0xA0);
    if version != Sp3::Zp {
        // GPIO 120 pull-up on, pull-down off.
        update::<u32, _>(acpi, GPIO + 4 * 120, 1 << 21, 1 << 20);
    }
    restore_ac_power(hw, policy.power_fail);
    // PmDecodeEn: HPET on (64-bit width off), ASF clock switch, SMBus/ASF
    // base B00h; Rome/Naples HPET MSI on, Milan off. The contract shows the
    // low byte stored as 40h first, which would turn the legacy, CF9,
    // SMBus and IOAPIC decodes off; am4-re records PmDecodeEn = 20040BF7
    // after the same task on Huashan, so the low byte's other bits are kept
    // here (FCH_SP3 §3.2 af50, open item).
    update::<u8, _>(acpi, PM_DECODE.offset, 0, 0x40);
    let (clear, set) = match version {
        Sp3::Huashan(Huashan::Gn) => (0x2018_F400, 0x0004_0B40),
        Sp3::Huashan(Huashan::Ssp) | Sp3::Zp => (0x0018_F400, 0x2004_0B40),
    };
    update::<u32, _>(acpi, PM_DECODE.offset, clear, set);
    uart_and_mux(hw);
    if version != Sp3::Zp {
        alink::modify(hw.io(), alink::MISC_CTL, 1 << 3, 0);
    }
}

pub(crate) fn smbus_function(hw: &impl FchHw, b10: u8, b11: u8) {
    let smbus = hw.smbus();
    smbus.write8(0x10, b10);
    smbus.write8(0x11, b11);
}

pub(crate) fn uart_and_mux(hw: &impl FchHw) {
    uart::env(hw);
    // IOMUX 59h = 1 (pin 89 function 1).
    hw.acpi().write8(IOMUX + 0x59, 1);
}

/// af55: legacy SD off; Huashan also sets SMN 13D0004C/13E0004C bit 4
/// (the xHCI strap/SSID lock of both USB controllers, am4-re).
pub fn sd<H: FchHw>(hw: &H, version: Sp3) {
    acpimmio::legacy_sd_off(hw.acpi());
    let locks: &[u32] = match version {
        Sp3::Zp => &[],
        Sp3::Huashan(_) => &[0x13d0_004c, 0x13e0_004c],
    };
    if !locks.is_empty() {
        let smn = hw.smn_window();
        for &reg in locks {
            update::<u32, _>(&smn, reg, 0, 0x10);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fch::model::fch;

    #[test]
    fn milan_env() {
        let hw = fch();
        hw.acpi.put(PM, 4, 0x2004_0bf7);
        hw.acpi.put(MISC + 0x08, 4, 1);
        assert_eq!(
            hw_acpi_pre(&hw, Sp3::Huashan(Huashan::Gn), &EnvPolicy::default()),
            Some(false)
        );
        hw_acpi(&hw, Sp3::Huashan(Huashan::Gn), &EnvPolicy::default());
        assert_eq!(hw.acpi.get(MISC + 0x08, 4), 0, "spread off by default");
        assert_eq!(hw.acpi.get(MISC + 0x10, 4), 1 << 29);
        assert_eq!(hw.acpi.get(PM, 4), 0x0004_0bf7);
        assert_eq!(hw.acpi.get(PM + 0x5b, 1), 0x04);
        assert_eq!(hw.acpi.get(PM + 0x77, 1), 0x09);
        assert_eq!(hw.acpi.get(0x279, 1), 0, "Milan does not map 79h");
        assert_eq!(hw.acpi.get(0x270, 1), 0x09);
        assert_eq!(hw.acpi.get(MISC + 0x40, 4), 1 << 30);
        assert_eq!(hw.acpi.get(PM + 0x3c, 2), 0, "Rome only");
    }

    #[test]
    fn power_fail_previous() {
        let hw = fch();
        hw_acpi(
            &hw,
            Sp3::Huashan(Huashan::Ssp),
            &EnvPolicy {
                power_fail: PowerFailState::Previous,
                ..EnvPolicy::default()
            },
        );
        assert_eq!(hw.acpi.get(PM + 0x5b, 1), 0x07);
    }

    /// Rome's af5f: the board's spread with the internal clock, none with
    /// an external one.
    #[test]
    fn rome_spread_follows_policy_and_strap() {
        let on = EnvPolicy {
            spread_spectrum: true,
            ..EnvPolicy::default()
        };
        let hw = fch();
        hw.acpi.put(MISC + 0x82, 1, 0x02);
        hw.acpi.put(MISC + 0x10, 4, 1);
        assert_eq!(
            hw_acpi_pre(&hw, Sp3::Huashan(Huashan::Ssp), &on),
            Some(true)
        );
        let misc: Vec<(u32, u32)> = hw
            .acpi
            .writes()
            .into_iter()
            .filter(|w| (MISC..MISC + 0x100).contains(&w.0))
            .map(|w| (w.0 - MISC, w.2))
            .collect();
        assert_eq!(misc, [(0x10, 1 << 29 | 1), (0x08, 1), (0x40, 1 << 30)]);

        let external = fch();
        external.acpi.put(MISC + 0x08, 4, 1);
        assert_eq!(
            hw_acpi_pre(&external, Sp3::Huashan(Huashan::Ssp), &on),
            Some(false)
        );
        assert_eq!(external.acpi.get(MISC + 0x08, 4), 0);
    }

    #[test]
    fn sd_off_and_xhci_lock() {
        let hw = fch();
        sd(&hw, Sp3::Huashan(Huashan::Ssp));
        assert_eq!(crate::fch::model::smn(&hw.pci, 0, 0x13e0_004c), 0x10);
        assert_eq!(hw.acpi.writes_to(0x1e72), vec![0]);
    }
}
