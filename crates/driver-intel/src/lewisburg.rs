// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Lewisburg (C620) PCH before memory init. It is a Sunrise Point-H
//! derivative and shares that PCH's sideband, LPC, PMC and TCO blocks; the
//! FSP does the rest of its silicon setup.
//!
//! Reference: coreboot `soc/intel/xeon_sp/lbg` and its bootblock.

use crate::{
    IntelSouthbridgeDriver,
    southbridge::{IoBlock, lpc::LpcGenericIoDecode, smbus::I801SmBus},
    sunrise_point::{
        dmi, early,
        gpio::{Family, Gpio, PadConfig},
        lpc::{self, DecodeConfig},
        pcr::{self, Pcr},
        pmc, tco,
    },
};
use fstart_core::services::ServiceError;
use fstart_fsp::Reset;
use fstart_pci::{PCI_COMMAND_BITS, PciFixedBar, PciFixedBarType, PciFixedBars, ecam::EcamDevice};
use tock_registers::interfaces::ReadWriteable;

/// Where the FSP expects the ACPI registers.
pub const ACPI_BASE: u16 = 0x500;

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub decodes: DecodeConfig,
    /// The board's pads, set before the FSP runs. Without them FSP-M
    /// initializes only the first socket (seen on a Tioga Pass).
    pub pads: &'static [PadConfig],
}

pub struct Lewisburg {
    config: &'static Config,
    pcr: Pcr,
}

/// Log which step failed; the flow only learns that one did.
fn step<E: core::fmt::Debug>(what: &str, result: Result<(), E>) -> Result<(), ServiceError> {
    result.map_err(|_error| {
        fstart_log::error!("Lewisburg: {} failed", what);
        ServiceError::HardwareError
    })
}

impl Lewisburg {
    fn function(func: u8) -> EcamDevice {
        EcamDevice::new(0, 0x1f, func)
    }

    /// Do the reset the FSP asked for. What the platform-specific requests
    /// mean on this PCH is not public, and coreboot does not handle them
    /// either, so those halt.
    pub fn fsp_reset(&self, reset: Reset) -> ! {
        if let Reset::Platform(request) = reset {
            fstart_log::error!("Lewisburg: unknown FSP reset request {}", request);
            fstart_log::flush();
            fstart_arch::x86::boot::halt()
        }
        // Left set, CF9 would also reset the management engine.
        if pmc::select_cf9_reset(&Self::function(2), false).is_err() {
            fstart_log::error!("Lewisburg: cannot select a host reset");
            fstart_log::flush();
            fstart_arch::x86::boot::halt()
        }
        fstart_log::flush();
        if reset == Reset::Warm {
            fstart_arch::x86::boot::system_reset(true)
        }
        fstart_arch::x86::boot::full_reset()
    }
}

impl IntelSouthbridgeDriver for Lewisburg {
    type Config = Config;
    type Options = ();
    const ACPI_LPC_NAME: &'static str = "LPCB";
    const KNOBS: &'static [fstart_options::Knob<()>] = &[];

    fn board_options(_config: &Config) {}
    fn options(&self) {}
    fn set_options(&mut self, _options: ()) {}

    fn new_from_config(config: &'static Config) -> Result<Self, ServiceError> {
        // SAFETY: the BSP owns the sideband window, which `pre_console_init`
        // opens before anything uses it.
        let pcr = unsafe { Pcr::at(pcr::DEFAULT_BASE as usize) }
            .map_err(|_| ServiceError::InvalidParam)?;
        Ok(Self { config, pcr })
    }

    fn config(&self) -> &'static Config {
        self.config
    }

    /// The decodes and pads last from the bootblock, and the FSP may have
    /// hidden or locked what sets them.
    fn pre_console_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    fn bootblock_pre_console_init(&mut self) -> Result<(), ServiceError> {
        pcr::enable_p2sb(&Self::function(1), pcr::DEFAULT_BASE)
            .map_err(|_| ServiceError::HardwareError)?;
        let gpio = Gpio {
            pcr: &self.pcr,
            family: Family::Lewisburg,
            program_itss_polarity: false,
        };
        gpio.configure_pads(self.config.pads)
            .map_err(|_| ServiceError::HardwareError)?;
        lpc::configure_decodes(&Self::function(0), &self.pcr, &self.config.decodes)
            .map_err(|_| ServiceError::HardwareError)
    }

    fn early_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// The register windows the FSP uses, and the watchdog stopped before
    /// memory training outlasts it.
    fn pre_raminit_init(&mut self) -> Result<(), ServiceError> {
        let spi = Self::function(5);
        // SAFETY: the BSP owns the SPI controller's configuration space.
        let command = unsafe { spi.register::<u16, PCI_COMMAND_BITS::Register>(4) };
        command.modify(PCI_COMMAND_BITS::MEMORY_SPACE::CLEAR + PCI_COMMAND_BITS::BUS_MASTER::CLEAR);
        spi.write32(0x10, early::SPI_BASE as u32);
        command.modify(PCI_COMMAND_BITS::MEMORY_SPACE::SET + PCI_COMMAND_BITS::BUS_MASTER::SET);
        step(
            "PMC decode",
            pmc::enable_decodes_at(&Self::function(2), &self.pcr, dmi::Kind::H, ACPI_BASE),
        )?;
        // SAFETY: the BSP owns the SMBus function and the TCO ports.
        step("TCO timer", unsafe {
            tco::configure(
                &Self::function(4),
                &self.pcr,
                false,
                tco::BaseLock::LeaveOpen,
            )
        })
    }

    fn io_blocks(&self) -> [IoBlock; 2] {
        [IoBlock::pm(ACPI_BASE), IoBlock::pm(tco::BASE)]
    }

    fn lpc_windows(&self) -> &'static [LpcGenericIoDecode] {
        self.config.decodes.generic_io
    }

    fn fixed_pci_bars(&self) -> PciFixedBars {
        [
            (
                1,
                PciFixedBarType::Memory64,
                u64::from(pcr::DEFAULT_BASE),
                pcr::WINDOW_SIZE as u64,
            ),
            (5, PciFixedBarType::Memory32, early::SPI_BASE as u64, 0x1000),
        ]
        .into_iter()
        .map(|(function, kind, base, size)| (Self::function(function), kind, base, size))
        // The FSP hides the sideband bridge.
        .filter(|(device, ..)| device.is_present())
        .map(|(device, kind, base, size)| PciFixedBar {
            address: device.address(),
            register: 0x10,
            kind,
            base,
            size,
            prefetchable: false,
        })
        .collect()
    }

    /// The FSP reads the SPDs itself.
    fn smbus_mut(&mut self) -> Option<&mut I801SmBus> {
        None
    }

    fn post_dram_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    fn finalize_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }
}
