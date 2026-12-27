//! Lenovo ThinkPad T410 SMM (coreboot `mainboard/lenovo/t410/smihandler.c`):
//! EC dock events before OSPM owns them, and EC channel/SCI routing across
//! ACPI ownership changes.

use fstart_driver_intel::southbridge::smi::{
    APM_CNT_ACPI_DISABLE, APM_CNT_ACPI_ENABLE, ICH8_GPE0, IchSmi, IchSmmConfig, PendingSmi,
};
use fstart_driver_lenovo::ec::Ec;
use fstart_driver_lenovo::h8::H8;
use fstart_platform_intel::ironlake::IBEXPEAK_PMBASE;
use fstart_platform_intel::smm::SmmContext;

use crate::config::T410_H8;
use crate::ec::{DockAction, EC_SCI_GPI, dock_disconnect, smm_dock_connected, smm_ec_event};

fn smi() -> IchSmi {
    IchSmi::new(IBEXPEAK_PMBASE, ICH8_GPE0)
}

/// coreboot `t410/smihandler.c` `mainboard_smi_handle_ec_sci()`.
fn handle_ec_event() {
    // Under ACPI the OS owns EC queries; SMM must not steal its events.
    if smi().acpi_enabled() {
        return;
    }
    let ec = Ec::new(T410_H8.resources.os);
    let Some(event) = ec.query_event() else {
        return;
    };
    match smm_ec_event(ec, event) {
        Some(DockAction::Disconnect) => {
            dock_disconnect(ec);
        }
        Some(DockAction::Connect) => smm_dock_connected(ec),
        None => {}
    }
}

/// coreboot `t410/smihandler.c` `mainboard_smi_apmc()`.
fn acpi_switch(command: u8) {
    let acpi = match command {
        APM_CNT_ACPI_ENABLE => true,
        APM_CNT_ACPI_DISABLE => false,
        _ => return,
    };
    // SAFETY: SMM rendezvous owns PCI config and decoded PM registers.
    unsafe { smi().route_gpi(EC_SCI_GPI, acpi) };
    let ports = if acpi {
        T410_H8.resources.smm()
    } else {
        T410_H8.resources.os
    };
    let _ = H8::new(Ec::new(ports)).reset_event_attention();
}

fn smi_handler(_ctx: &mut SmmContext<'_>, config: &IchSmmConfig) {
    // SAFETY: bound as the SMI handler, so it owns the rendezvous.
    let pending = unsafe { PendingSmi::take(config) };
    if let Some(command) = pending.apm {
        acpi_switch(command);
    }
    if pending.gpi & (1 << EC_SCI_GPI) != 0 {
        handle_ec_event();
    }
    pending.finish();
}

fstart_platform_intel::smm::smm_bin!(handler: smi_handler);
