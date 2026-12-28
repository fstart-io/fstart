//! T410 policy around the H8 EC and PMH7 (coreboot
//! `mainboard/lenovo/t410`): EC bring-up, the Mini Dock connection
//! (`dock.c`), and the SMM EC event and ACPI-ownership handling
//! (`smihandler.c`).

use embedded_hal::digital::InputPin;

use fstart_driver_lenovo::ec::Ec;
use fstart_driver_lenovo::h8::{
    CONFIG2, CONFIG3, DOCK_LINK2, DOCK_LINK3, H8, H8DockEvent, H8Led, H8LedMode,
};
use fstart_driver_lenovo::pmh7::Pmh7;

/// Dock ID straps, GPIO3 (bit 0) to GPIO5 (bit 2); 7 means no dock.
pub const DOCK_ID_GPIOS: [u8; 3] = [3, 4, 5];
/// The EC's SCI on GPI 1 (`GPE_EC_SCI`) and its wake on GPI 13.
pub const EC_SCI_GPI: u8 = 1;
pub const EC_WAKE_GPI: u8 = 13;

/// coreboot `t410/dock.c` `dock_connect()`: set the three EC dock links.
pub fn dock_connect(ec: Ec) -> bool {
    [
        ec.modify_register(CONFIG2::DOCK_USB_POWER::SET),
        ec.modify_register(DOCK_LINK2::CONNECT::SET),
        ec.modify_register(DOCK_LINK3::CONNECT::SET),
    ]
    .into_iter()
    .all(core::convert::identity)
}

/// coreboot `t410/dock.c` `dock_disconnect()`: clear the three EC dock links.
pub fn dock_disconnect(ec: Ec) -> bool {
    [
        ec.modify_register(CONFIG2::DOCK_USB_POWER::CLEAR),
        ec.modify_register(DOCK_LINK2::CONNECT::CLEAR),
        ec.modify_register(DOCK_LINK3::CONNECT::CLEAR),
    ]
    .into_iter()
    .all(core::convert::identity)
}

/// coreboot `t410/dock.c` `dock_present()`: dock ID straps read anything but 7.
pub fn dock_present(id: &mut [impl InputPin; 3]) -> bool {
    let value = id.iter_mut().enumerate().try_fold(0u8, |acc, (bit, pin)| {
        pin.is_high().ok().map(|high| acc | (u8::from(high) << bit))
    });
    matches!(value, Some(v) if v != 7)
}

/// Runtime EC/PMH7 bring-up with the devicetree's registers and the
/// user's `options`, then `h8_mb_init()`: connect a present dock.
/// Returns whether every EC write was acknowledged.
pub fn init(
    dock_id: &mut [impl InputPin; 3],
    options: &fstart_driver_lenovo::options::Options,
    resume: bool,
) -> bool {
    let h8_config = &crate::config::T410_H8;
    Pmh7::new(h8_config.resources.pmh7_base.raw()).enable(&crate::config::T410_PMH7, options);

    let ec = Ec::new(h8_config.resources.os);
    let h8 = H8::new(ec);
    let mut acknowledged = h8.enable(h8_config, h8_config.has_bluetooth, options, resume);
    if dock_present(dock_id) {
        fstart_log::info!("t410: dock is connected");
        acknowledged &= dock_connect(ec);
    }
    acknowledged
}

/// What the board's SMI handler must change after an EC event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockAction {
    Disconnect,
    Connect,
}

/// coreboot `t410/smihandler.c` `mainboard_smi_handle_ec_sci()`.
pub fn smm_ec_event(ec: Ec, event: u8) -> Option<DockAction> {
    match H8DockEvent::from_query(event)? {
        H8DockEvent::FnF9 | H8DockEvent::AcLost | H8DockEvent::DockDisconnected => {
            ec.modify_register(CONFIG3::DOCK_LATCH::CLEAR);
            Some(DockAction::Disconnect)
        }
        H8DockEvent::DockConnected | H8DockEvent::DockConnectedAlternate => {
            ec.modify_register(CONFIG3::DOCK_LATCH::CLEAR);
            Some(DockAction::Connect)
        }
    }
}

/// The rest of a dock connect after [`smm_ec_event`]: wait for the dock,
/// connect it, latch it and light its LED (`ec_write(0x0c, 0x09)`, `0x88`).
pub fn smm_dock_connected(ec: Ec) {
    fstart_arch::udelay(250_000);
    dock_connect(ec);
    ec.modify_register(CONFIG3::DOCK_LATCH::SET);
    let h8 = H8::new(ec);
    h8.set_led(H8Led::Dock2, H8LedMode::Off);
    h8.set_led(H8Led::Dock1, H8LedMode::On);
}
