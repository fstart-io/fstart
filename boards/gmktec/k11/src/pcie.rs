// SPDX-License-Identifier: MIT OR Apache-2.0
//! The K11 PCIe ports in package lanes: the vendor firmware's port
//! descriptors, which match the K11 enumerating with the vendor
//! BIOS: the OCuLink port at 01.1, two I226-V at 01.3 and 02.1, the WLAN
//! at 02.2 and the M.2 SSD at 02.4. Lanes 8-11 (01.2) and 0-3 (02.5) are
//! descriptors without a device on the unit.
//!
//! Which clock request line each slot has isn't recovered from the
//! descriptors, and MPIO doesn't take it: the ports say so
//! ([`ClockRequest::Unknown`]), and the clocks stay as the PSP left them.
use fstart_driver_amd::dxio::phx::{ClockRequest, Port};
use fstart_platform_amd::phoenix::mpio::{Lanes, SlotPower, SlotReset};

const fn port(start: u8, end: u8, device: u8, function: u8) -> Port {
    Port {
        start,
        end,
        device,
        function,
        // The vendor firmware lists no port for it: MPIO retrains every
        // port.
        skip_s0i3_retrain: false,
        clock: ClockRequest::Unknown,
        // What each of these slots can supply isn't known, and the network
        // chips are soldered.
        slot_power_w: None,
    }
}

/// OCuLink (PCIe 4.0 x4).
const OCULINK: Port = port(4, 7, 1, 1);
/// The two I226-V.
const LAN: [Port; 2] = [port(12, 12, 1, 3), port(13, 13, 2, 1)];
const WLAN: Port = port(14, 14, 2, 2);
/// M.2 SSD.
const SSD: Port = port(16, 19, 2, 4);

pub const PORTS: [Port; 7] = [
    OCULINK,
    port(8, 11, 1, 2),
    LAN[0],
    LAN[1],
    WLAN,
    port(0, 3, 2, 5),
    SSD,
];

/// The slots' power outputs, GPIOs 78 and 79, which the early pads hold
/// low: on after MPIO's PERST phase, then the reset lines are released.
const SLOT_POWER: SlotPower = SlotPower {
    pins: &[78, 79],
    before_power_ms: 10,
    // The vendor firmware's power-to-reset interval.
    settle_ms: 10,
    after_reset_ms: 100,
};

/// What link training takes: the ports and how their slots leave reset.
pub const LANES: Lanes<'static> = Lanes {
    ports: &PORTS,
    reset: SlotReset {
        power: Some(SLOT_POWER),
        pads: &[],
        perst: &fstart_driver_amd::fch::tacoma::PCIE_RESETS,
        s0i3_resets: [
            Some(fstart_driver_amd::fch::tacoma::PCIE_RESETS[0]),
            Some(fstart_driver_amd::fch::tacoma::PCIE_RESETS[1]),
            None,
        ],
    },
};

/// The ports with a device on the unit, for the host's ACPI baseline: the
/// stage describes the bridges it finds.
pub const FITTED: [Port; 5] = [OCULINK, LAN[0], LAN[1], WLAN, SSD];

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_driver_amd::dxio::phx::Plan;

    #[test]
    fn the_ports_fit_the_die() {
        assert!(Plan::new(&PORTS, [false; 2]).is_ok());
    }
}
