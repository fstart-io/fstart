// SPDX-License-Identifier: MIT OR Apache-2.0
use fstart_driver_amd::fch::{smi, sx};

use fstart_driver_amd::fch::spi::{Extent, Rpmc, SpiMode};

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhoenixSmm {
    pub psp: crate::smm::PspLink,
    pub nvram: Extent,
    /// The PSP writes `PSP_RPMC_NVRAM` right after `SmmInfo` and refuses later
    /// commands (`LockDFReg`) if that write fails.
    pub rpmc_nvram: Extent,
    /// A PSP with an RPMC key increments a counter right after `SmmInfo` and
    /// halts further commands if it cannot.
    pub rpmc: Option<Rpmc>,
    pub spi_mode: Option<SpiMode>,
}

pub fn fch_smi(config: &super::Config) -> smi::Config {
    smi::Config {
        ports: config.fch.acpi.ports,
        command: config.fch.acpi.smi_command,
        acpi_enable: smi::ACPI_ENABLE,
        acpi_disable: smi::ACPI_DISABLE,
        gevents: 0,
        version: sx::Version::Tacoma,
    }
}

#[cfg(feature = "smm")]
pub use handler::{handle, handle_with_acpi};

#[cfg(feature = "smm")]
mod handler {
    use super::{Extent, PhoenixSmm, Rpmc, SpiMode};
    use crate::smm::{Ecam, PspLink, SmmConfig, SmmContext, SmmFch, psp as smm_psp, sw};
    use fstart_driver_amd::ccx::tsc::Tsc;
    use fstart_driver_amd::fch::FchHw;
    use fstart_driver_amd::fch::smi::{self, Pending, source};
    use fstart_driver_amd::fch::spi::{
        ERASE_SIZE,
        smm::{Error as SpiError, SmmFlash, SmmSpi},
    };
    use fstart_driver_amd::fch::sx;
    use fstart_driver_amd::psp::Variant;
    use fstart_driver_amd::psp::command::SmmInfo;
    use fstart_driver_amd::psp::p2c::{self, SpiNv, SpiTarget};
    use fstart_driver_amd::smu::Smu;

    pub fn handle(ctx: &mut SmmContext<'_>, config: &SmmConfig<PhoenixSmm>) {
        handle_with_acpi(ctx, config, |_, _| {});
    }

    pub fn handle_with_acpi(
        ctx: &mut SmmContext<'_>,
        config: &SmmConfig<PhoenixSmm>,
        acpi_mode: impl Fn(&SmmFch, bool),
    ) {
        crate::smm::preserving_indices(config.ecam_base, || {
            crate::smm::with(config, |fch, smu| {
                let handler = Handler {
                    fch,
                    smu,
                    config,
                    acpi_mode,
                    cpus: || ctx.cpus_held(),
                };
                smi::dispatch(
                    fch.acpi(),
                    fch.io(),
                    &config.fch.ports,
                    config.fch.command,
                    &handler,
                );
                // After the SMI's end: the PSP may send its next request.
                smm_psp::release();
            });
        });
    }

    struct Handler<'a, A, C> {
        fch: &'a SmmFch,
        smu: Option<&'a Smu<Ecam, Tsc>>,
        config: &'a SmmConfig<PhoenixSmm>,
        acpi_mode: A,
        cpus: C,
    }

    impl<A: Fn(&SmmFch, bool), C: Fn() -> Option<(u32, u32)>> smi::Handler for Handler<'_, A, C> {
        fn command(&self, command: u8) {
            let fch = &self.config.fch;
            if command == sw::PSP_SMM_INFO {
                register_psp(&self.config.soc.psp, &self.fch.timer);
            } else if command == fch.acpi_enable || command == fch.acpi_disable {
                let enable = command == fch.acpi_enable;
                if enable {
                    // SAFETY: SMM owns D0F0xB8/BC (`crate::smm::with` restores the index).
                    let smn = unsafe { fstart_driver_amd::smn::Smn::new(Ecam) };
                    fstart_driver_amd::nbio::phx::enable_iohc_power_gating(&smn);
                }
                sx::acpi_mode(self.fch, &fch.ports, enable);
                (self.acpi_mode)(self.fch, enable);
            } else if let Some(bmc) = self.config.bmc {
                // SAFETY: the board's KCS ports; SMM owns the CPUs.
                unsafe { bmc.report(command, self.fch.timer) };
            }
        }

        fn sources(&self, pending: &Pending) {
            if pending.has(source::PSP) {
                // A CPU still outside SMM could be about to claim the flash
                // engine. One that never comes waits for a SIPI, as the APs
                // do before the payload, and runs nothing.
                crate::smm::hold_cpus(&self.fch.timer, &self.cpus);
                let mut backend = self.config.soc.spi_mode.map(|mode| SmmSpiNv {
                    soc: &self.config.soc,
                    mode,
                    timer: self.fch.timer,
                });
                let _ = smm_psp::answer_with(self.fch.acpi(), pending, backend.as_mut());
            }
        }

        fn power_button(&self) {
            let fch = &self.config.fch;
            if !sx::sci_enabled(self.fch.io(), &fch.ports) {
                sx::power_button(self.fch, &fch.ports, fch.version, self.smu);
            }
        }

        fn sleep(&self, slp_typ: u8) {
            let fch = &self.config.fch;
            sx::enter(self.fch, &fch.ports, fch.version, slp_typ, self.smu, &[]);
        }
    }

    struct SmmSpiNv<'a> {
        soc: &'a PhoenixSmm,
        mode: SpiMode,
        timer: Tsc,
    }

    impl SmmSpiNv<'_> {
        fn extent(&self, target: SpiTarget) -> Result<Extent, u32> {
            let extent = match target {
                SpiTarget::Nvram => self.soc.nvram,
                SpiTarget::RpmcNvram => self.soc.rpmc_nvram,
                SpiTarget::VmGuard => return Err(p2c::PROCESS_ERROR),
            };
            extent
                .writable_in(self.mode)
                .then_some(extent)
                .ok_or(p2c::PROCESS_ERROR)
        }

        fn spi_status(err: SpiError) -> u32 {
            match err {
                SpiError::Busy => p2c::SPI_BUSY,
                SpiError::InvalidRange
                | SpiError::Timeout
                | SpiError::Verify
                | SpiError::RpmcFailed => p2c::PROCESS_ERROR,
            }
        }

        fn engine(&self) -> Result<SmmSpi<Tsc>, u32> {
            // SAFETY: the stage found SPI100 decoded at `SPI_BASE` before it
            // published the address mode, and claims the engine as this does.
            unsafe { SmmSpi::new(self.timer) }.map_err(Self::spi_status)
        }

        fn open(&self, target: SpiTarget) -> Result<SmmFlash<Tsc>, u32> {
            let extent = self.extent(target)?;
            // SAFETY: the stage only publishes writable directory extents in this mode.
            unsafe { SmmFlash::new(self.engine()?, extent, self.mode) }.map_err(Self::spi_status)
        }

        fn open_rpmc(&self) -> Result<(SmmSpi<Tsc>, Rpmc), u32> {
            let part = self.soc.rpmc.ok_or(p2c::SPI_UNSUPPORTED)?;
            Ok((self.engine()?, part))
        }
    }

    impl SpiNv for SmmSpiNv<'_> {
        fn info(&mut self, target: SpiTarget) -> Result<(u64, u64), u32> {
            let size = self.extent(target)?.size;
            Ok((u64::from(ERASE_SIZE), u64::from(size / ERASE_SIZE)))
        }

        fn read(&mut self, target: SpiTarget, offset: u64, buf: &mut [u8]) -> Result<(), u32> {
            let offset = u32::try_from(offset).map_err(|_| p2c::PROCESS_ERROR)?;
            let flash = self.open(target)?;
            flash.read(offset, buf).map_err(Self::spi_status)
        }

        fn write(&mut self, target: SpiTarget, offset: u64, data: &[u8]) -> Result<(), u32> {
            let offset = u32::try_from(offset).map_err(|_| p2c::PROCESS_ERROR)?;
            let flash = self.open(target)?;
            flash.program(offset, data).map_err(Self::spi_status)
        }

        fn erase(&mut self, target: SpiTarget, lba: u64, num_blocks: u64) -> Result<(), u32> {
            let offset = lba
                .checked_mul(u64::from(ERASE_SIZE))
                .and_then(|v| u32::try_from(v).ok())
                .ok_or(p2c::PROCESS_ERROR)?;
            let length = num_blocks
                .checked_mul(u64::from(ERASE_SIZE))
                .and_then(|v| u32::try_from(v).ok())
                .ok_or(p2c::PROCESS_ERROR)?;
            let flash = self.open(target)?;
            flash.erase(offset, length).map_err(Self::spi_status)
        }

        fn rpmc_inc(
            &mut self,
            counter_addr: u32,
            counter_data: &[u8; 4],
            signature: &[u8; 32],
        ) -> Result<(), u32> {
            let counter_addr = u8::try_from(counter_addr).map_err(|_| p2c::PROCESS_ERROR)?;
            let (spi, part) = self.open_rpmc()?;
            spi.rpmc_increment(part, counter_addr, counter_data, signature)
                .map_err(Self::spi_status)
        }

        fn rpmc_req(
            &mut self,
            counter_addr: u32,
            tag: &[u8; 12],
            signature: &[u8; 32],
            out_counter: &mut [u8; 4],
            out_signature: &mut [u8; 32],
        ) -> Result<(), u32> {
            let counter_addr = u8::try_from(counter_addr).map_err(|_| p2c::PROCESS_ERROR)?;
            let (spi, part) = self.open_rpmc()?;
            spi.rpmc_request(
                part,
                counter_addr,
                tag,
                signature,
                out_counter,
                out_signature,
            )
            .map_err(Self::spi_status)
        }
    }

    #[inline(never)]
    fn register_psp(link: &PspLink, timer: &Tsc) {
        let mailbox = (link.mailbox(Variant::Gn)).with_flags(crate::phoenix::PSP_FLAGS);
        link.answer_registration(&mailbox, timer, |info| {
            // The P2C mailbox reads ready in DRAM before the PSP learns
            // where it is.
            // SAFETY: SMM, ring 0, caching on.
            unsafe { fstart_arch::x86::writeback_invalidate_caches() };
            SmmInfo {
                reserved: Default::default(),
                ..info
            }
        });
    }
}
