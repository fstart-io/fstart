// SPDX-License-Identifier: MIT OR Apache-2.0
//! The K11 PCIe ports in package lanes: the vendor's board descriptors
//! (AmdCpmOemInitPeim's `$A26` template with CMOS 0x82 = 0, gmktec-k11
//! `analysis/board` §MPIO), which match the K11 enumerating with the vendor
//! BIOS: the OCuLink port at 01.1, two I226-V at 01.3 and 02.1, the WLAN
//! at 02.2 and the M.2 SSD at 02.4. Lanes 8-11 (01.2) and 0-3 (02.5) are
//! descriptors without a device on the unit. The ports take the lotus's
//! policy (ASPM L0s+L1, clock PM), the one openSIL trains Phoenix with.
//!
//! The clock request lines aren't recovered from the descriptors' byte 15;
//! MPIO doesn't take them ([`Port::clk_req`]), so these are placeholders.
use fstart_driver_amd::dxio::phx::{Aspm, Port};

const fn port(start: u8, end: u8, device: u8, function: u8, clk_req: u8) -> Port {
    Port {
        start,
        end,
        device,
        function,
        aspm: Aspm::L0sL1,
        l1ss: false,
        clock_pm: true,
        // The vendor zeroes its `$A33` port list: MPIO retrains every port.
        skip_s0i3_retrain: false,
        clk_req,
    }
}

pub const PORTS: [Port; 7] = [
    // OCuLink (PCIe 4.0 x4).
    port(4, 7, 1, 1, 0),
    port(8, 11, 1, 2, 1),
    // I226-V.
    port(12, 12, 1, 3, 2),
    // I226-V.
    port(13, 13, 2, 1, 3),
    // WLAN.
    port(14, 14, 2, 2, 4),
    port(0, 3, 2, 5, 5),
    // M.2 SSD.
    port(16, 19, 2, 4, 6),
];

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_driver_amd::dxio::phx::{LaneMap, Plan, Policy};

    #[test]
    fn the_ports_fit_the_die() {
        assert!(Plan::new(LaneMap::Phoenix, &PORTS, &Policy::OPENSIL).is_ok());
    }
}
