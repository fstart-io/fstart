//! Client DXE environment tasks.

use tock_registers::interfaces::{ReadWriteable, Readable};

use crate::fch::acpimmio::{
    self, AoacDevice, GPIO, MISC, PM, PM_ACPI_CONFIG, PM_DECODE, PM_S_STATE_CONTROL,
    PM_S5_RESET_STATUS, SStateControl,
};
use crate::fch::tasks::env::{self, PowerFailState};
use crate::fch::{FchHw, alink, lpc};
use crate::window::{Window, update};

use super::Die;

/// Board reference-clock policy shared by both client clock paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockPolicy {
    /// Enable reference-clock spread on the clock path the die uses.
    pub spread_spectrum: bool,
    /// Controls the rest of the AOAC shadow table on dies that have it.
    pub shadow_sram: ShadowSram,
}

/// AOAC shadow SRAM programming (FchHuashanDxe RVA 0x483c).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowSram {
    /// Write only entry 1ch, not the optional table and control fields.
    Index1cOnly,
    /// Write the full table and set AOACx90[28].
    Full,
    /// Write the full table but leave AOACx90[28] alone. The field's
    /// hardware meaning is not documented.
    FullPreservingBit28,
}

/// DXE af5f. The client with AOAC clock shadow SRAM programs that SRAM
/// instead of updating CG1 directly.
pub(super) fn hw_acpi_pre(hw: &impl FchHw, die: Die, policy: ClockPolicy) {
    let acpi = hw.acpi();
    env::program_pre_acpi(acpi, super::tables::SCI_MAP, true, 0x08, 0x02);
    acpi.write8(PM_S5_RESET_STATUS.offset, 0x01);
    acpi.write8(PM + 0x70, 0x01);
    if die.has_aoac_shadow {
        aoac_shadow(acpi, policy);
    } else {
        acpimmio::cg1_spread_spectrum(acpi, policy.spread_spectrum);
    }
}

fn aoac_shadow(acpi: &impl Window, policy: ClockPolicy) {
    use acpimmio::AOAC;
    let write = |index, value| {
        acpi.write16(AOAC + 0x88, index);
        acpi.write32(AOAC + 0x8c, value);
    };
    write(0x1c, 0x0605_0380);
    if policy.shadow_sram == ShadowSram::Index1cOnly {
        return;
    }
    for (index, value) in [(1, 0x3926_0100), (2, 0x1613_0180), (4, 0x5c41_0200)] {
        write(index, value);
    }
    let espi = acpi
        .at(acpimmio::aoac_control(AoacDevice::ESPI.0))
        .is_set(acpimmio::AoacControl::POWER);
    if espi {
        write(0x1b, 0x1310_0300);
    }
    acpi.write32(AOAC + 0x90, 0x16);
    if espi {
        update::<u32, _>(acpi, AOAC + 0x90, 1 << 27, 1 << 27);
    }
    if policy.shadow_sram == ShadowSram::Full {
        update::<u32, _>(acpi, AOAC + 0x90, 1 << 28, 1 << 28);
    }
    if !policy.spread_spectrum {
        update::<u32, _>(acpi, AOAC + 0x90, 1 << 4, 0);
    }
    acpi.write32(AOAC + 0x9c, 3);
    acpi.write32(0x1110, 9);
}

/// Board policy of FchHuashanDxe's client HW ACPI environment task.
#[derive(Debug, Clone, Copy)]
pub struct AcpiPolicy<'a> {
    pub power_fail: PowerFailState,
    pub lpc_gating: bool,
    pub native_pcie_wake: bool,
    /// Assert SLP_S3# for at least one second.
    pub long_slp_s3: bool,
    pub hpet: HpetPolicy,
    pub sci_overrides: &'a [(u8, u8)],
}

/// HPET decode/MSI action of af50.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HpetPolicy {
    Retain,
    Enable,
    EnableMsi,
}

/// DXE af50 on client Huashan (FchHuashanDxe RVA 0x31b8).
pub(super) fn hw_acpi(hw: &impl FchHw, policy: &AcpiPolicy<'_>, smbus_ssid: u32) {
    let acpi = hw.acpi();
    env::smbus_function(hw, 1, 6);
    if smbus_ssid != 0 {
        hw.smbus().write32(0x2c, smbus_ssid);
    }
    acpi.at(PM_S_STATE_CONTROL)
        .modify(SStateControl::LONG_SLP_S3.val(policy.long_slp_s3.into()));
    update::<u8, _>(acpi, PM + 0xed, 0x02, u8::from(policy.lpc_gating) << 1);
    update::<u8, _>(acpi, PM + 0xbb, 0x40, 0);
    update::<u8, _>(
        acpi,
        PM_ACPI_CONFIG.offset + 3,
        0x0b,
        0x08 | u8::from(policy.native_pcie_wake),
    );
    update::<u8, _>(acpi, MISC + 0x6e, 0xa0, 0xa0);
    update::<u32, _>(acpi, GPIO + 4 * 120, 0x30_0000, 0x10_0000);
    env::restore_ac_power(hw, policy.power_fail);
    for &(source, gpe) in policy.sci_overrides {
        assert!((0x40..0x80).contains(&source) && gpe < 32);
        acpi.write8(acpimmio::SMI + u32::from(source), gpe);
    }
    if policy.hpet != HpetPolicy::Retain {
        update::<u8, _>(acpi, PM_DECODE.offset, 0, 0x40);
        update::<u32, _>(
            acpi,
            PM_DECODE.offset,
            1 << 29,
            u32::from(policy.hpet == HpetPolicy::EnableMsi) << 29,
        );
    }
    env::uart_and_mux(hw);
    alink::modify(hw.io(), alink::MISC_CTL, 1 << 3, 0);
}

/// DXE af52 (client LPC) followed by af55 (legacy SD off) and SSIDs.
/// The SSID takes the native `device:vendor` PCI dword layout.
pub(super) fn lpc_sd(hw: &impl FchHw, ssid: u32) {
    lpc::program_env(hw, false);
    if ssid != 0 {
        hw.lpc().write32(0x2c, ssid);
    }
    acpimmio::legacy_sd_off(hw.acpi());
    let smn = hw.smn_window();
    if ssid != 0 {
        for reg in [0x1084_304c, 0x1074_304c] {
            smn.write32(reg, ssid);
        }
    }
    update::<u32, _>(&smn, 0x13e0_004c, 0, 0x10);
}
