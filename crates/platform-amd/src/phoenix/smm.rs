// SPDX-License-Identifier: MIT OR Apache-2.0
//! SMM on Phoenix: the PSP's SMM info and P2C mailbox (`crate::smm::psp`)
//! alongside the FCH's ACPI-mode, sleep and power-button SMI handling.
//!
//! Sending `SmmInfo` from the SMM handler on [`crate::smm::sw::PSP_SMM_INFO`]
//! places the 8 KiB P2C buffer (initialized with `p2c::READY`) and 4 KiB C2P
//! page in the handler's own SMRAM statics, passes the raw `SMM_MASK`, and
//! answers any P2C SMI the PSP raises (including during or after `BootDone`).

/// SPI100 addressing mode probed before SMM install.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpiMode {
    Disabled = 0,
    Addr3Byte = 1,
    Addr4Byte = 2,
}

/// The Phoenix part of [`crate::smm::SmmConfig`].
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhoenixSmm {
    /// Die 0's PSP BAR, below 4 GiB.
    pub psp_bar: u32,
    /// Where the handler reports `SmmInfo` ([`crate::smm::status`]): a word in
    /// the firmware's reserved DRAM below 4 GiB.
    pub smm_info: u64,
    /// `PSP_NVRAM` flash extent `[offset, size]` from the PSP directory (0 if absent).
    pub nvram: [u32; 2],
    /// `PSP_RPMC_NVRAM` flash extent `[offset, size]` from the PSP directory (0 if absent).
    pub rpmc_nvram: [u32; 2],
    /// JEDEC SFDP RPMC parameters probed before SMM install.
    pub rpmc: fstart_driver_amd::fch::spi::RpmcCaps,
    /// SPI100 addressing mode probed before SMM install.
    pub spi_mode: SpiMode,
}

#[cfg(feature = "smm")]
pub use handler::{handle, handle_with_acpi};

#[cfg(feature = "smm")]
mod handler {
    use super::{PhoenixSmm, SpiMode};
    use crate::smm::{Ecam, SmmConfig, SmmContext, SmmFch, psp as smm_psp, sw};
    use fstart_core::mmio::write32;
    use fstart_driver_amd::ccx::tsc::Tsc;
    use fstart_driver_amd::fch::FchHw;
    use fstart_driver_amd::fch::smi::{self, Pending, source};
    use fstart_driver_amd::fch::spi::smm::{ERASE_SIZE, Error as SpiError, SmmFlash};
    use fstart_driver_amd::fch::sx;
    use fstart_driver_amd::psp::Variant;
    use fstart_driver_amd::psp::command::SmmInfo;
    use fstart_driver_amd::psp::mailbox::{Mailbox, MmioTransport};
    use fstart_driver_amd::psp::p2c::{self, SpiNv, SpiTarget};
    use fstart_driver_amd::smu::Smu;

    /// The Phoenix SMI handler for a board without board-specific SMI hooks.
    pub fn handle(ctx: &mut SmmContext<'_>, config: &SmmConfig<PhoenixSmm>) {
        handle_with_acpi(ctx, config, |_, _| {}, |_, _| {});
    }

    /// The Phoenix SMI handler with board-specific SMI `sources` and
    /// `acpi_mode` callback (run after the FCH's ACPI-mode switch).
    pub fn handle_with_acpi(
        _ctx: &mut SmmContext<'_>,
        config: &SmmConfig<PhoenixSmm>,
        sources: impl Fn(&SmmFch, &Pending),
        acpi_mode: impl Fn(&SmmFch, bool),
    ) {
        crate::smm::preserving_indices(config.ecam_base, || {
            crate::smm::with(config, |fch, smu| {
                let handler = Handler {
                    fch,
                    smu,
                    config,
                    sources,
                    acpi_mode,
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

    struct Handler<'a, F, A> {
        fch: &'a SmmFch,
        smu: Option<&'a Smu<Ecam, Tsc>>,
        config: &'a SmmConfig<PhoenixSmm>,
        sources: F,
        acpi_mode: A,
    }

    impl<F: Fn(&SmmFch, &Pending), A: Fn(&SmmFch, bool)> smi::Handler for Handler<'_, F, A> {
        fn command(&self, command: u8) {
            let fch = &self.config.fch;
            if command == sw::PSP_SMM_INFO {
                register_psp(&self.config.soc, &self.fch.timer);
            } else if command == fch.acpi_enable || command == fch.acpi_disable {
                let enable = command == fch.acpi_enable;
                if enable {
                    // SAFETY: SMM owns D0F0xB8/BC (`preserving_indices` restores them).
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
                let mut spi = SmmSpiNv {
                    soc: &self.config.soc,
                    timer: self.fch.timer,
                };
                let backend = (self.config.soc.spi_mode != SpiMode::Disabled).then_some(&mut spi);
                let _ = smm_psp::answer_with(self.fch.acpi(), pending, backend);
            }
            (self.sources)(self.fch, pending);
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
        timer: Tsc,
    }

    impl SmmSpiNv<'_> {
        fn extent(&self, target: SpiTarget) -> Result<(u32, u32), u32> {
            let [offset, size] = match target {
                SpiTarget::Nvram => self.soc.nvram,
                SpiTarget::RpmcNvram => self.soc.rpmc_nvram,
                SpiTarget::VmGuard => [0, 0],
            };
            if size == 0 {
                return Err(p2c::PROCESS_ERROR);
            }
            Ok((offset, size))
        }

        fn spi_status(err: SpiError) -> u32 {
            match err {
                SpiError::Busy => p2c::SPI_BUSY,
                SpiError::InvalidRange | SpiError::Timeout | SpiError::RpmcFailed => {
                    p2c::PROCESS_ERROR
                }
            }
        }

        fn open(&self, target: SpiTarget) -> Result<SmmFlash<Tsc>, u32> {
            let (offset, size) = self.extent(target)?;
            let addr_4byte = self.soc.spi_mode == SpiMode::Addr4Byte;
            // SAFETY: SMM owns all CPUs during rendezvous; SPI100 is decoded
            // at `SPI_BASE` and `(offset, size)` came from the PSP directory.
            unsafe { SmmFlash::new(self.timer, offset, size, addr_4byte) }.map_err(Self::spi_status)
        }

        fn open_rpmc(&self) -> Result<SmmFlash<Tsc>, u32> {
            if !self.soc.rpmc.is_supported() {
                return Err(p2c::SPI_UNSUPPORTED);
            }
            // SAFETY: SMM owns all CPUs during rendezvous; SPI100 is decoded at `SPI_BASE`.
            unsafe { SmmFlash::new(self.timer, 0, ERASE_SIZE, false) }.map_err(Self::spi_status)
        }
    }

    impl SpiNv for SmmSpiNv<'_> {
        fn info(&mut self, target: SpiTarget) -> Result<(u64, u64), u32> {
            // SAFETY: SPI100 is decoded at `SPI_BASE` on Phoenix.
            if unsafe { SmmFlash::<Tsc>::controller_busy() } {
                return Err(p2c::SPI_BUSY);
            }
            let (_, size) = self.extent(target)?;
            Ok((u64::from(ERASE_SIZE), u64::from(size / ERASE_SIZE)))
        }

        fn read(&mut self, target: SpiTarget, offset: u64, buf: &mut [u8]) -> Result<(), u32> {
            let offset = u32::try_from(offset).map_err(|_| p2c::PROCESS_ERROR)?;
            let flash = self.open(target)?;
            flash.read(offset, buf).map_err(|_| p2c::PROCESS_ERROR)
        }

        fn write(&mut self, target: SpiTarget, offset: u64, data: &[u8]) -> Result<(), u32> {
            let offset = u32::try_from(offset).map_err(|_| p2c::PROCESS_ERROR)?;
            let flash = self.open(target)?;
            flash.program(offset, data).map_err(|_| p2c::PROCESS_ERROR)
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
            flash.erase(offset, length).map_err(|_| p2c::PROCESS_ERROR)
        }

        fn rpmc_inc(
            &mut self,
            counter_addr: u32,
            counter_data: &[u8; 4],
            signature: &[u8; 32],
        ) -> Result<(), u32> {
            let counter_addr = u8::try_from(counter_addr).map_err(|_| p2c::PROCESS_ERROR)?;
            let flash = self.open_rpmc()?;
            flash
                .rpmc_increment(self.soc.rpmc, counter_addr, counter_data, signature)
                .map_err(|_| p2c::PROCESS_ERROR)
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
            let flash = self.open_rpmc()?;
            flash
                .rpmc_request(
                    self.soc.rpmc,
                    counter_addr,
                    tag,
                    signature,
                    out_counter,
                    out_signature,
                )
                .map_err(|_| p2c::PROCESS_ERROR)
        }
    }

    #[inline(never)]
    fn register_psp(config: &PhoenixSmm, timer: &Tsc) {
        // SAFETY: die 0's PSP BAR mapped below 4 GiB during early init.
        let mailbox = Mailbox::new(
            unsafe { MmioTransport::new(config.psp_bar.into()) },
            Variant::Gn,
        );
        let Some(registered) = smm_psp::register(&mailbox, timer, |info| SmmInfo {
            reserved: Default::default(),
            ..info
        }) else {
            return;
        };
        // SAFETY: reserved firmware DRAM word written only by this handler.
        unsafe {
            write32(
                config.smm_info as *mut u32,
                crate::smm::status::of(registered),
            );
        }
    }
}
