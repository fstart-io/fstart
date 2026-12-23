// SPDX-License-Identifier: MIT OR Apache-2.0
//! The board's regulators as the vendor firmware (E7B90AMS.1G0) sets them
//! at its Setup defaults: the CPU's and SoC's protected and at the voltages
//! the CPU asks for, the others at their own. Overclocking state the vendor
//! firmware left in CMOS has no effect.
use fstart_core::services::ServiceError;
use fstart_driver_amd::{
    fch::{FchHw, smbus::Host},
    window::Window,
};
use fstart_driver_vrm::{
    nct3933::{self, Output},
    rt8894,
};

const REGULATOR: u8 = 0x20;

/// NCT3933PEI's outputs. The last one raises the current limit of the
/// regulator's 12 V input.
const ADJUSTMENTS: [(&str, u8, Output); 6] = [
    ("CPU VDDP", 0x13, Output::Out1),
    ("DRAM", 0x13, Output::Out3),
    ("DRAM VREF A", 0x14, Output::Out1),
    ("DRAM VREF B", 0x14, Output::Out2),
    ("DRAM VPP", 0x14, Output::Out3),
    ("12 V limit", 0x15, Output::Out1),
];

/// Before the cores and links draw power. A chip that doesn't answer is left
/// out; another failure ends the setup, as the bus can't be trusted then.
pub fn set_defaults<W: Window + Send + Sync>(fch: &impl FchHw<Acpi = W>) {
    let mut bus = Host::new(fch.acpi(), fch.timer());
    match rt8894::set_defaults(&mut bus, REGULATOR) {
        Ok(()) => fstart_log::info!("ms7b90: CPU and SoC regulator protected"),
        Err(error) => {
            fstart_log::error!("ms7b90: CPU regulator: {}", name(error));
            if error != ServiceError::NoDevice {
                return;
            }
        }
    }
    for (rail, address, output) in ADJUSTMENTS {
        if let Err(error) = nct3933::clear(&mut bus, address, output) {
            fstart_log::warn!("ms7b90: {} adjustment: {}", rail, name(error));
            if error != ServiceError::NoDevice {
                return;
            }
        }
    }
}

const fn name(error: ServiceError) -> &'static str {
    match error {
        ServiceError::NoDevice => "no answer",
        ServiceError::Timeout => "timeout",
        ServiceError::HardwareError => "didn't take the value",
        _ => "bus error",
    }
}
