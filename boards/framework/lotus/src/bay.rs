// SPDX-License-Identifier: MIT OR Apache-2.0
//! Expansion bay: the detected module, power sequencing and the resulting
//! lane and reset plan. ACPI sees only the prepared state.
use crate::pcie::{BAY_X4X4, BAY_X8, ONBOARD_ONLY};
use fstart_core::services::{Timer, timer::poll_until};
use fstart_driver_amd::fch::gpio::{Gpio, Pad, Pull};
use fstart_driver_amd::fch::tacoma;
use fstart_driver_amd::window::Window;
use fstart_platform_amd::phoenix::mpio::Lanes;

const GPU_PRESENT_BIT: u8 = 1 << 3;
const GPU_PCIE_MODE_SHIFT: u8 = 6;

/// Expansion bay PCIe bifurcation and dGPU presence reported by the EC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detected {
    /// Empty or non-dGPU single-x8 bay.
    Empty,
    /// Discrete GPU expansion bay module (single x8).
    Gpu { usb_c: bool },
    /// Dual-M.2 expansion bay module (dual x4).
    DualX4,
}

impl Detected {
    /// Decode EC `GPU_CONTROL` (`0xF50`): bits `[7:6]` select x8 (`00`) vs
    /// dual x4 (`01`/`10`), bit 3 marks dGPU presence. `11` is reserved/unmapped
    /// (e.g. `0xFF` if EC memmap is absent) and treated as an empty x8 bay.
    pub const fn from_gpu_control(ctl: u8, module: u8) -> Self {
        match (ctl >> GPU_PCIE_MODE_SHIFT) & 0x3 {
            0b01 | 0b10 => Self::DualX4,
            // BTYP 5 carries an extra Type-C connector.
            0b00 if ctl & GPU_PRESENT_BIT != 0 => Self::Gpu { usb_c: module == 5 },
            _ => Self::Empty,
        }
    }
}

/// Expansion bay reset pads for single-x8 mode (dGPU or empty bay).
const BAY_1X8: [Pad; 4] = [
    Pad::native(26, 0, Pull::None), // DGPU_PEX_RST# (PCIE_RST0_L)
    Pad::output(40, true),          // PEX_RST#
    Pad::output(138, false),        // EXT_SSD1_RST#
    Pad::output(156, false),        // EXT_SSD2_RST#
];

/// Expansion bay reset pads for dual-x4 mode (dual-M.2 module).
const BAY_2X4: [Pad; 4] = [
    Pad::output(26, false), // DGPU_PEX_RST# held low
    Pad::output(40, false), // PEX_RST# held low
    Pad::output(138, true), // EXT_SSD1_RST#
    Pad::output(156, true), // EXT_SSD2_RST#
];

/// Expansion bay reset pads when the bay is powered off (e.g. dGPU PWROK timeout).
const BAY_OFF: [Pad; 4] = [
    Pad::output(26, false),  // DGPU_PEX_RST# held low
    Pad::output(40, false),  // PEX_RST# held low
    Pad::output(138, false), // EXT_SSD1_RST# held low
    Pad::output(156, false), // EXT_SSD2_RST# held low
];

const DGPU_PWR_EN: u8 = 9;
const DGPU_PWROK: u8 = 154;

/// Prepared expansion bay state after power sequencing, carrying the exact
/// MPIO ports, FCH PERST# pins, and board reset pads for [`Lanes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prepared {
    /// Empty and powered GPU bays share a lane plan, but not ACPI devices.
    Empty,
    Gpu {
        usb_c: bool,
    },
    /// Dual x4 bay (dual-M.2 module): keeps `PCIE_RST0_L` (GPIO 26) low,
    /// releases `PCIE_RST1_L`, and deasserts `EXT_SSD1_RST#` / `EXT_SSD2_RST#`.
    DualX4,
    /// Bay powered off after dGPU PWROK timeout: omits the x8 bay port, keeps
    /// `PCIE_RST0_L` and all bay resets low, and releases only `PCIE_RST1_L`.
    BayOff,
}

impl Prepared {
    /// The MPIO lane, reset-pad, GPP clock, and FCH PERST# plan for this bay state.
    pub const fn lanes(self) -> Lanes<'static> {
        match self {
            Self::Empty | Self::Gpu { .. } => Lanes {
                ports: &BAY_X8,
                perst: &tacoma::PCIE_RESETS,
                slot_power: None,
                reset_pads: &BAY_1X8,
                gpp_clocks: true,
            },
            Self::DualX4 => Lanes {
                ports: &BAY_X4X4,
                // Keep AGPIO26 (PCIE_RST0_L) held low; release only AGPIO27 (PCIE_RST1_L).
                perst: &tacoma::PCIE_RST1,
                slot_power: None,
                reset_pads: &BAY_2X4,
                gpp_clocks: true,
            },
            Self::BayOff => Lanes {
                ports: &ONBOARD_ONLY,
                perst: &tacoma::PCIE_RST1,
                slot_power: None,
                reset_pads: &BAY_OFF,
                gpp_clocks: true,
            },
        }
    }
}

/// Sequence expansion-bay power rails before MPIO link training, following the
/// vendor BIOS 4.05 `AmdCpmGpioInitPeim` stage-1 sequence (`DGPU_POWER_ON`:
/// set GPIO 9 high, wait for GPIO 154 `DGPU_PWROK_Q`, delay 150 ms;
/// `DGPU_POWER_OFF`: set GPIO 9 low for non-dGPU / dual-x4 bays — the EC
/// sequences the bay 3V/5V rails itself and watches GPIO 9). The vendor wait
/// is unbounded; here it is bounded to 500 ms and powers the bay off
/// (`Prepared::BayOff`) on timeout. Reset pads are held low in `GPIOS` and
/// released only in MPIO PERST# after GPP reference clocks are running.
pub fn prepare(gpio: &Gpio<impl Window>, mode: Detected, timer: &impl Timer) -> Prepared {
    match mode {
        Detected::DualX4 => {
            if gpio.set(DGPU_PWR_EN, false).is_err() {
                fstart_log::warn!("lotus: DGPU_PWR_EN low failed");
            }
            Prepared::DualX4
        }
        Detected::Empty => {
            if gpio.set(DGPU_PWR_EN, false).is_err() {
                fstart_log::warn!("lotus: DGPU_PWR_EN low failed");
            }
            Prepared::Empty
        }
        Detected::Gpu { usb_c } => {
            if gpio.set(DGPU_PWR_EN, true).is_err() {
                fstart_log::warn!("lotus: DGPU_PWR_EN high failed");
                return Prepared::BayOff;
            }
            let ready = poll_until(timer, 500_000, || {
                gpio.get(DGPU_PWROK).ok().filter(|&high| high)
            })
            .is_some();
            if !ready {
                fstart_log::warn!("lotus: dGPU PWROK timed out; powering bay off");
                if gpio.set(DGPU_PWR_EN, false).is_err() {
                    fstart_log::warn!("lotus: DGPU_PWR_EN low failed");
                }
                return Prepared::BayOff;
            }
            timer.delay_us(150_000);
            Prepared::Gpu { usb_c }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bay_mode_decodes_gpu_control_byte() {
        assert_eq!(Detected::from_gpu_control(0x00, 5), Detected::Empty);
        assert_eq!(
            Detected::from_gpu_control(0x08, 5),
            Detected::Gpu { usb_c: true }
        );
        assert_eq!(
            Detected::from_gpu_control(0x08, 0),
            Detected::Gpu { usb_c: false }
        );
        assert_eq!(Detected::from_gpu_control(0x40, 0), Detected::DualX4);
        assert_eq!(Detected::from_gpu_control(0x88, 5), Detected::DualX4);
        assert_eq!(Detected::from_gpu_control(0xff, 0xff), Detected::Empty);
    }
}
