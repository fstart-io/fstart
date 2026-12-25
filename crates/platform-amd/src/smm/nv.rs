// SPDX-License-Identifier: MIT OR Apache-2.0
//! The flash service SMM gives the PSP: its non-volatile regions and the
//! part's replay-protected counters, which it asks for over the P2C mailbox
//! ([`fstart_driver_amd::psp::p2c::SpiNv`]). The firmware TPM keeps its
//! state there.
use super::PspLink;
use fstart_driver_amd::fch::spi::{Extent, Rpmc, Sharing, SpiMode};

/// What the handler of a SoC whose PSP uses the service needs: the SoC's
/// part of [`super::SmmConfig`].
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PspService {
    pub psp: PspLink,
    /// `None`: the PSP's requests are refused.
    pub nv: Option<PspNv>,
}

/// The regions and the part, as the stage found them before the handler
/// was installed ([`PspNv::probe`]).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PspNv {
    /// `PSP_NVRAM` from the PSP directory, empty if absent.
    nvram: Extent,
    /// `PSP_RPMC_NVRAM` from the PSP directory, empty if absent. The PSP
    /// writes it right after `SmmInfo` and completes no later command
    /// (LockDFReg first) if that write is refused.
    rpmc_nvram: Extent,
    /// The flash part's replay-protected counters. A PSP that has a key for
    /// them increments one right after `SmmInfo`, and stops like on a
    /// refused write if it can't.
    rpmc: Option<Rpmc>,
    /// The part's address mode.
    mode: SpiMode,
    /// How the stage and the payload share the command engine with SMM.
    sharing: Sharing,
}

#[cfg(all(feature = "bundle", target_os = "none"))]
impl PspNv {
    /// The PSP's `regions` ([`regions`]) through the command engine, which
    /// has to read `probe` (bytes and their offset in the part) as the ROM
    /// window does. `None` if the PSP gets no service.
    pub fn probe(
        name: &str,
        fch: &impl fstart_driver_amd::fch::FchHw,
        clock: fstart_driver_amd::ccx::tsc::Tsc,
        sharing: Sharing,
        [mut nvram, mut rpmc_nvram]: [Extent; 2],
        (offset, bytes): (u32, &[u8]),
    ) -> Option<Self> {
        use fstart_driver_amd::fch::{SPI_BASE, lpc, spi::flash::Flash};
        use fstart_driver_amd::window::Window;
        use tock_registers::interfaces::Readable;
        if nvram.size == 0 && rpmc_nvram.size == 0 {
            fstart_log::warn!("{}: SMM P2C SPI NV disabled (no PSP NVRAM extents)", name);
            return None;
        }
        if fch.lpc().at(lpc::SPI_BASE_ADDRESS).read(lpc::SpiBase::BASE) != SPI_BASE >> 8 {
            fstart_log::warn!(
                "{}: SMM P2C SPI NV disabled (SPI100 not decoded at fixed base)",
                name
            );
            return None;
        }
        // SAFETY: BSP only, before SMM install; probes SPI100 addressing
        // against bytes of the ROM window and reads the part's SFDP.
        let Ok((mode, rpmc)) =
            (unsafe { Flash::probe_smm(clock, sharing, &[nvram, rpmc_nvram], offset, bytes) })
        else {
            fstart_log::warn!("{}: SMM P2C SPI NV disabled (SPI100 probe failed)", name);
            return None;
        };
        // A bad directory entry leaves the other region usable.
        for extent in [&mut nvram, &mut rpmc_nvram] {
            if extent.size != 0 && !extent.writable_in(mode) {
                fstart_log::warn!(
                    "{}: skipping invalid SPI extent {:#x}+{:#x}",
                    name,
                    extent.offset,
                    extent.size
                );
                *extent = Extent::default();
            }
        }
        fstart_log::info!(
            "{}: SMM P2C SPI NV ready (NVRAM {:#x}+{:#x}, RPMC NVRAM {:#x}+{:#x}, {} counters)",
            name,
            nvram.offset,
            nvram.size,
            rpmc_nvram.offset,
            rpmc_nvram.size,
            rpmc.map_or(0, |part| part.counters),
        );
        Some(Self {
            nvram,
            rpmc_nvram,
            rpmc,
            mode,
            sharing,
        })
    }
}

/// `PSP_NVRAM` (0x04) and `PSP_RPMC_NVRAM` (0x54) of `directories`, in a
/// ROM window that shows the part from `offset`. Empty for a missing one.
#[cfg(all(feature = "bundle", target_os = "none"))]
pub fn regions(
    offset: u32,
    directories: &fstart_amdfw_format::directory::Levels<
        '_,
        fstart_amdfw_format::directory::PspEntry,
    >,
) -> [Extent; 2] {
    use fstart_amdfw_format::directory::psp;
    [psp::NVRAM, psp::RPMC_NVRAM].map(|kind| {
        directories
            .find(kind, None, None)
            .and_then(|(directory, entry)| directory.range(entry).ok())
            .map(|range| Extent {
                offset: offset + range.start as u32,
                size: range.len() as u32,
            })
            .unwrap_or_default()
    })
}

#[cfg(feature = "smm")]
pub(crate) use handler::answer;

#[cfg(feature = "smm")]
mod handler {
    use super::PspNv;
    use crate::smm::{SmmFch, hold_cpus, psp};
    use fstart_driver_amd::ccx::tsc::Tsc;
    use fstart_driver_amd::fch::FchHw;
    use fstart_driver_amd::fch::smi::{self, Pending, source};
    use fstart_driver_amd::fch::spi::{
        ERASE_SIZE, Extent, Rpmc, Sharing,
        protect::Open,
        smm::{Error as SpiError, SmmFlash, SmmSpi},
    };
    use fstart_driver_amd::psp::p2c::{self, SpiNv, SpiTarget};

    /// Answer the PSP's request, if it raised this SMI. `cpus` is the
    /// handler's `SmmContext::cpus_held`.
    pub(crate) fn answer(
        nv: Option<&PspNv>,
        fch: &SmmFch,
        cpus: impl Fn() -> Option<(u32, u32)>,
        pending: &Pending,
    ) {
        if !pending.has(source::PSP) {
            return;
        }
        // The stage is using the flash: the request raises its own SMI
        // when it is done.
        if nv.is_some_and(|nv| nv.sharing == Sharing::Deferred)
            && !smi::is_routed_to_smi(fch.acpi(), source::PSP)
        {
            pending.acknowledged(source::PSP);
            return;
        }
        // A CPU still outside SMM could be about to claim the flash
        // engine. One that never comes waits for a SIPI, as the APs
        // do before the payload, and runs nothing.
        hold_cpus(&fch.timer, cpus);
        let mut backend = nv.map(|nv| Backend {
            nv,
            fch,
            timer: fch.timer,
        });
        let _ = psp::answer_with(fch.acpi(), pending, backend.as_mut());
    }

    /// [`PspNv`] as the PSP's requests see it.
    struct Backend<'a, H: FchHw> {
        nv: &'a PspNv,
        fch: &'a H,
        timer: Tsc,
    }

    impl<H: FchHw> Backend<'_, H> {
        fn extent(&self, target: SpiTarget) -> Result<Extent, u32> {
            let extent = match target {
                SpiTarget::Nvram => self.nv.nvram,
                SpiTarget::RpmcNvram => self.nv.rpmc_nvram,
                SpiTarget::VmGuard => return Err(p2c::PROCESS_ERROR),
            };
            extent
                .writable_in(self.nv.mode)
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
            unsafe { SmmSpi::new(self.timer, self.nv.sharing) }.map_err(Self::spi_status)
        }

        fn open(&self, target: SpiTarget) -> Result<SmmFlash<Tsc>, u32> {
            let extent = self.extent(target)?;
            // SAFETY: the stage only publishes writable directory extents in this mode.
            unsafe { SmmFlash::new(self.engine()?, extent, self.nv.mode) }.map_err(Self::spi_status)
        }

        fn open_rpmc(&self) -> Result<(SmmSpi<Tsc>, Rpmc), u32> {
            let part = self.nv.rpmc.ok_or(p2c::SPI_UNSUPPORTED)?;
            Ok((self.engine()?, part))
        }
    }

    impl<H: FchHw> SpiNv for Backend<'_, H> {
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
            let _open = Open::new(self.fch).ok_or(p2c::PROCESS_ERROR)?;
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
            let _open = Open::new(self.fch).ok_or(p2c::PROCESS_ERROR)?;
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
}
