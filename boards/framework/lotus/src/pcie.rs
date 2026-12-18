// SPDX-License-Identifier: MIT OR Apache-2.0
//! The lotus PCIe ports in package lanes, as coreboot's lotus devicetree
//! (CB:89634) gives them to openSIL's MPIO and as they trained on unit 516:
//! ASPM L0s+L1 and clock PM, with L1 substates on the SSD and WLAN
//! ports but not the x8 expansion port.
//!
//! The expansion bay is one x8 port (a dGPU module or none) or two x4
//! ports (the dual-M.2 module), as the EC reports in its memory map at
//! 0xF50 bits 7:6 (00: x8; 01, 10: x4 x4; vendor 4.05 at 0x09b5659a).
use fstart_driver_amd::dxio::phx::{Aspm, Port};

const fn port(start: u8, end: u8, device: u8, function: u8, clk_req: u8, l1ss: bool) -> Port {
    Port {
        start,
        end,
        device,
        function,
        aspm: Aspm::L0sL1,
        l1ss,
        clock_pm: true,
        // Vendor 4.05's `$A33` port list names every lotus port.
        skip_s0i3_retrain: true,
        clk_req,
    }
}

/// M.2 2230 SSD: lanes 8-11 at 01.2, CLKREQ1.
const SSD_2230: Port = port(8, 11, 1, 2, 1, true);
/// M.2 WLAN: lane 15 at 02.2, CLKREQ6.
const WLAN: Port = port(15, 15, 2, 2, 6, true);
/// M.2 2280 SSD: lanes 16-19 at 02.4, CLKREQ4.
pub const SSD_2280: Port = port(16, 19, 2, 4, 4, true);

/// On-board PCIe ports without the expansion bay (used when dGPU power-up fails).
pub const ONBOARD_ONLY: [Port; 3] = [SSD_2230, WLAN, SSD_2280];

/// The bay as one x8 port: lanes 0-7 at 01.1, CLKREQ0.
pub const GPU: Port = port(0, 7, 1, 1, 0, false);
pub const BAY_X8: [Port; 4] = [GPU, SSD_2230, WLAN, SSD_2280];

pub const BAY_SSD1: Port = port(0, 3, 1, 5, 0, true);
pub const BAY_SSD2: Port = port(4, 7, 1, 4, 2, true);

/// The bay as two x4 ports for the dual-M.2 module (the vendor's
/// `bay_4x2` table: lanes 0-3 at 01.5 with CLKREQ0, lanes 4-7 at 01.4 with
/// CLKREQ2, coreboot's runtime-configured port).
pub const BAY_X4X4: [Port; 5] = [BAY_SSD1, BAY_SSD2, SSD_2230, WLAN, SSD_2280];

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_driver_amd::dxio::phx::{LaneMap, Plan, Policy, ancillary};

    /// What openSIL made of coreboot's ports on unit 516: the PHY lanes of
    /// `DxioEntryConfigDump`, the attribute size of `MpioAncDataDump` and
    /// the ASK record indices of `MpioParsePlatformTopology`.
    #[test]
    fn x8_bay_matches_the_unit_516_opensil_log() {
        let plan = Plan::new(LaneMap::Phoenix, &BAY_X8, &Policy::OPENSIL).unwrap();
        let phy: std::vec::Vec<_> = plan.engines().iter().map(|e| e.phy).collect();
        assert_eq!(phy, [(7, 0), (16, 19), (23, 23), (24, 27)]);
        let (stream, indices) = ancillary::build(&Policy::OPENSIL, plan.engines()).unwrap();
        assert_eq!(stream.len() * 4, 0x1d4);
        assert_eq!(indices, [0x1, 0x2d, 0x37, 0x6b]);
    }

    #[test]
    fn x4x4_bay_fits_the_die() {
        assert!(Plan::new(LaneMap::Phoenix, &BAY_X4X4, &Policy::OPENSIL).is_ok());
    }
}
