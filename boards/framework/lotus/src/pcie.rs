// SPDX-License-Identifier: MIT OR Apache-2.0
//! The lotus PCIe ports in package lanes, as they train on the laptop: L1
//! substates on the SSD and WLAN ports but not the x8 expansion port.
//!
//! The expansion bay is one x8 port (a dGPU module or none) or two x4
//! ports (the dual-M.2 module), as the EC reports in its memory map at
//! 0xF50 bits 7:6 (00: x8; 01, 10: x4 x4).
use fstart_driver_amd::dxio::phx::{ClkReq, ClockRequest, Port};

const fn port(
    start: u8,
    end: u8,
    device: u8,
    function: u8,
    line: ClkReq,
    l1_substates: bool,
) -> Port {
    Port {
        start,
        end,
        device,
        function,
        // The vendor firmware lists every port for it.
        skip_s0i3_retrain: true,
        clock: ClockRequest::Line { line, l1_substates },
        // What the vendor's firmware leaves every port at, the M.2 slots
        // too.
        slot_power_w: Some(75),
    }
}

/// M.2 2230 SSD: lanes 8-11 at 01.2, CLKREQ1.
pub const SSD_2230: Port = port(8, 11, 1, 2, ClkReq::Line1, true);
/// M.2 WLAN: lane 15 at 02.2, CLKREQ6.
pub const WLAN: Port = port(15, 15, 2, 2, ClkReq::Line6, true);
/// M.2 2280 SSD: lanes 16-19 at 02.4, CLKREQ4.
pub const SSD_2280: Port = port(16, 19, 2, 4, ClkReq::Line4, true);

/// On-board PCIe ports without the expansion bay (used when dGPU power-up fails).
pub const ONBOARD_ONLY: [Port; 3] = [SSD_2230, WLAN, SSD_2280];

/// The bay as one x8 port: lanes 0-7 at 01.1, CLKREQ0.
pub const GPU: Port = port(0, 7, 1, 1, ClkReq::Line0, false);
pub const BAY_X8: [Port; 4] = [GPU, SSD_2230, WLAN, SSD_2280];

pub const BAY_SSD1: Port = port(0, 3, 1, 5, ClkReq::Line0, true);
pub const BAY_SSD2: Port = port(4, 7, 1, 4, ClkReq::Line2, true);

/// The bay as two x4 ports for the dual-M.2 module: lanes 0-3 at 01.5 with
/// CLKREQ0, lanes 4-7 at 01.4 with CLKREQ2.
pub const BAY_X4X4: [Port; 5] = [BAY_SSD1, BAY_SSD2, SSD_2230, WLAN, SSD_2280];

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_driver_amd::dxio::phx::Plan;

    /// What MPIO took when these ports trained on the laptop: the PHY
    /// lanes of the ports.
    #[test]
    fn the_x8_bay_plan_is_the_one_that_trained() {
        let plan = Plan::new(&BAY_X8, [false; 2]).unwrap();
        let phy: std::vec::Vec<_> = plan.engines().iter().map(|e| e.phy).collect();
        assert_eq!(phy, [(7, 0), (16, 19), (23, 23), (24, 27)]);
    }

    #[test]
    fn x4x4_bay_fits_the_die() {
        assert!(Plan::new(&BAY_X4X4, [false; 2]).is_ok());
    }
}
