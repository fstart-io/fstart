//! The two AHCI functions on IOHC window 3.

use fstart_core::services::{TimerDelay, poll_tries};

use crate::fch::huashan::sata::{
    self, Ports, UNLOCK, abar, base, finish_port_count, port_present, reg,
};
use crate::fch::{FchHw, irq};
use crate::nbio::nbif::func_strap0;
use crate::smu::{Error as SmuError, SmuMessages};
use crate::window::{Window, update};

use super::Die;

pub const CONTROLLERS: usize = 2;

const PHY_GATE: [u32; CONTROLLERS] = [0x13e3_9404, 0x13e3_9804];
const PCI: [u32; CONTROLLERS] = [0x1084_8000, 0x1085_0000];

fn nbif(c: usize) -> u32 {
    0x1080_0000 + func_strap0(1 + c as u8, 0)
}

/// The two AHCI controllers on client Huashan. Board policy chooses
/// whether to leave each visible with no detected drive (e.g. hot-plug).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub controllers: [Option<Enabled>; CONTROLLERS],
    /// Packed `device:vendor` AHCI subsystem ID. Zero preserves the existing ID.
    pub ssid: u32,
}

/// The no-drive action belongs to the controller, not a parallel array.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Enabled {
    pub ports: Ports,
    pub when_empty: EmptyController,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmptyController {
    KeepVisible,
    PowerDown,
}

/// Enabled controllers left in service by DXE af57, for use by af77.
#[must_use]
pub struct Active([Option<Ports>; CONTROLLERS]);

/// PEI af47 on client Huashan (FchHuashanPei 0x09dc84e3). The
/// optional V11 SATA activity LED request precedes the controller writes.
pub(super) fn reset(
    hw: &impl FchHw,
    smu: &(impl SmuMessages + ?Sized),
    policy: &Policy,
    activity_led: bool,
) -> Result<(), SmuError> {
    if activity_led {
        smu.send(0x31, &mut [0; 6])?;
    }
    let smn = hw.smn_window();
    for (c, ctl) in policy.controllers.iter().enumerate() {
        update::<u32, _>(&smn, base(c) + reg::CONTROL, 1, 0);
        update::<u32, _>(&smn, base(c) + reg::CONTROL, 1 << 11, 0);
        update::<u32, _>(&smn, base(c) + reg::PORT_CONTROL, 1 << 8, 0);
        if ctl.is_some() {
            update::<u32, _>(&smn, PHY_GATE[c], 7, 0);
        }
    }
    Ok(())
}

/// Errors surfaced by the client DXE SATA task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    SgpioTimeout,
    Smu(SmuError),
}

/// DXE af57 on client Huashan (FchHuashanDxe RVA 0x360c). Vermeer's
/// V11 SMU also needs the mask of PHY groups that were disabled.
pub(super) fn environment(
    hw: &impl FchHw,
    smu: &(impl SmuMessages + ?Sized),
    die: Die,
    policy: &Policy,
) -> Result<Active, Error> {
    let smn = hw.smn_window();
    let mut disabled = 0;
    let mut active = [None; CONTROLLERS];
    for (c, entry) in policy.controllers.iter().enumerate() {
        if let Some(entry) = entry {
            let ports = entry.ports;
            if !sata::env_controller(
                hw,
                &ENV,
                c,
                nbif(c),
                ports,
                (policy.ssid != 0).then_some((PCI[c] + 0x4c, policy.ssid)),
            ) {
                return Err(Error::SgpioTimeout);
            }
            if entry.when_empty == EmptyController::KeepVisible
                || ports.esp_ports != 0
                || ports.keep_ports != 0
                || (0..8).any(|n| port_present(&smn, abar(c), n))
            {
                active[c] = Some(ports);
                continue;
            }
        }
        update::<u32, _>(&smn, base(c) + reg::PORT_CONTROL, 0, 1 << 8);
        update::<u32, _>(&smn, base(c) + reg::CONTROL, 0, 1 << 11);
        update::<u32, _>(&smn, base(c) + reg::CONTROL, 0, 1);
        update::<u32, _>(&smn, PHY_GATE[c], 0, 7);
        disabled |= 1 << (8 * c);
    }
    if die.report_sata_shutdown && disabled != 0 {
        smu.send(0x46, &mut [disabled, 0, 0, 0, 0, 0])
            .map_err(Error::Smu)?;
    }
    irq::update(hw.io(), irq::MISC, 0, 0xf0);
    Ok(Active(active))
}

const ENV: sata::EnvProgram = sata::EnvProgram {
    port_clear_masks: [1, 2, 4, 8, 0x10, 0x20, 0x40, 0x80],
    control_clear_masks: [0x4, 0x8, 0x2, 0x0100_0000],
    misc_810: (0x0300, 0x0200_c004),
    empty_esp_fc: (1 << 20, 0),
    empty_esp_810: (1 << 29, 0),
    lock: (UNLOCK, 0),
};

/// DXE af77 on controllers that stayed enabled. A failed quiesce does not
/// gate a port that is still active; unlock is cleared on either outcome.
pub(super) fn late(hw: &impl FchHw, active: &Active) -> bool {
    let smn = hw.smn_window();
    let mut ok = true;
    for (c, ctl) in active
        .0
        .iter()
        .enumerate()
        .filter_map(|(c, ctl)| ctl.map(|ctl| (c, ctl)))
    {
        let a = abar(c);
        update::<u32, _>(&smn, a + reg::LOCK, 0, UNLOCK);
        update::<u32, _>(&smn, a + reg::PI, 0, ctl.keep_ports.into());
        let retained = ctl.keep_ports | ctl.esp_ports;
        let mut delay = TimerDelay(hw.timer());
        for n in (0..8).filter(|n| retained & (1 << n) == 0) {
            if port_present(&smn, a, n) {
                continue;
            }
            let port = a + reg::port(n);
            let cmd = port + reg::PX_CMD;
            if smn.read32(cmd) & 0x10 != 0 {
                update::<u32, _>(&smn, cmd, 0x10, 0);
                if poll_tries(&mut delay, 200, 1, || {
                    (smn.read32(cmd) & 0x10 == 0).then_some(())
                })
                .is_none()
                {
                    ok = false;
                    continue;
                }
            }
            update::<u32, _>(&smn, port + reg::PX_SCTL, 0xb, 4);
            if poll_tries(&mut delay, 200, 10, || {
                (smn.read32(port + reg::PX_SSTS) & 0xf == 4).then_some(())
            })
            .is_none()
            {
                ok = false;
                continue;
            }
            update::<u32, _>(&smn, a + reg::LOCK, 0, 1 << (16 + n));
            update::<u32, _>(&smn, a + reg::PI, 1 << n, 0);
        }
        finish_port_count(&smn, a, |_, pi| pi);
        // FchHuashanDxe 0x3ddf–0x3e37: copy the live PCI A0h bits 19:17
        // to SATAx08 bits 26:24 for the configured AHCI function.
        let shadow = (smn.read32(PCI[c] + 0xa0) >> 17) & 7;
        update::<u32, _>(&smn, base(c) + reg::CTL_0008, 7 << 24, shadow << 24);
        update::<u32, _>(&smn, a + reg::LOCK, UNLOCK, 0);
    }
    ok
}
