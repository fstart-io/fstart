// SPDX-License-Identifier: MIT OR Apache-2.0
//! Measured boot on a discrete TPM, for every SoC
//! ([`crate::board::Board::DISCRETE_TPM`], `fstart-tcg`).
//!
//! The reset image is the static root of trust: the PSP copies it from the
//! booted flash (BIOS directory entry `0x62`) and releases x86 into it, so
//! it measures itself (PFP §3.3.4.1, no H-CRTM): its version and the flash
//! copy the PSP loaded, then the SMM handler it installs
//! ([`crate::tseg::install`]). Payload launchers measure the rest. The TCG
//! event log lives in the reserved early region and ACPI points the OS at
//! it (`TPM2`/`TCPA`).

use fstart_core::services::Timer;
use fstart_driver_amd::psp::{
    self, C2pTransport,
    ftpm::{self, Ftpm},
};
use fstart_driver_tpm::{
    Transport,
    crb::Crb,
    tis::{self, Tis},
};
use fstart_tcg::event::EV_S_CRTM_CONTENTS;
use spin::mutex::{SpinMutex, SpinMutexGuard};

/// The event log area (LAML), as EDK2 sizes it.
const LOG_SIZE: usize = 0x1_0000;

/// `fstart_driver_tpm::Transport` adapter over an initialized AMD PSP fTPM CRB.
struct FtpmTransport {
    ftpm: Ftpm,
    clock: fstart_driver_amd::ccx::tsc::Tsc,
}

impl Transport for FtpmTransport {
    fn transmit(
        &mut self,
        command: &[u8],
        response: &mut [u8],
    ) -> Result<usize, fstart_driver_tpm::Error> {
        self.ftpm
            .transmit(&self.clock, command, response)
            .ok_or(fstart_driver_tpm::Error::Timeout)
    }

    fn wait_ms(&mut self, ms: u32) {
        self.clock.delay_ms(ms.into());
    }
}

enum Slot {
    Tis(Tis<fstart_arch::x86::Udelay>),
    Crb(Crb<fstart_arch::x86::Udelay>),
    AmdFtpm(FtpmTransport),
}

#[derive(Clone, Copy)]
enum TpmKind {
    Fifo,
    Crb,
    AmdFtpm {
        control_area: u64,
        cmd_addr: u32,
        cmd_size: u32,
        rsp_addr: u32,
        rsp_size: u32,
    },
}

/// Taken for good by the first [`start`]: the TPM it finds is lent to
/// measured boot for the rest of the boot.
static TRANSPORT: SpinMutex<Option<Slot>> = SpinMutex::new(None);
/// The started TPM's interface kind, for ACPI.
static KIND: SpinMutex<Option<TpmKind>> = SpinMutex::new(None);

/// Start measured boot on the discrete TPM (FIFO/TIS or CRB at `FED4_0000h`),
/// if one answers, and measure the flash copy of the reset image the PSP
/// loaded, `image`. `server`: the TCG platform class of the event log.
pub fn start(image: Option<&'static [u8]>, server: bool) -> Result<(), &'static str> {
    let Some(transport) = TRANSPORT.try_lock().map(SpinMutexGuard::leak) else {
        return Err("TPM already started");
    };
    // SAFETY: the FCH decodes FED4_0xxx to the discrete TPM (FIFO/TIS or CRB);
    // the lock taken for good above makes this the only driver of it.
    let tis = unsafe { Tis::new(tis::BASE, fstart_arch::x86::Udelay) };
    let (id, kind, slot) = if tis.is_crb() {
        // SAFETY: same exclusive FED4_0xxx window, speaking CRB.
        let crb = unsafe { Crb::new(tis::BASE, fstart_arch::x86::Udelay) };
        let Some(id) = crb.probe() else {
            fstart_log::info!("tpm: no CRB TPM at {:#x}", tis::BASE);
            return Ok(());
        };
        (id, TpmKind::Crb, Slot::Crb(crb))
    } else {
        let Some(id) = tis.probe() else {
            fstart_log::info!("tpm: no TPM at {:#x}", tis::BASE);
            return Ok(());
        };
        (id, TpmKind::Fifo, Slot::Tis(tis))
    };
    *KIND.lock() = Some(kind);
    let label = if matches!(kind, TpmKind::Crb) {
        "CRB"
    } else {
        "FIFO"
    };
    fstart_log::info!(
        "tpm: {} {:#x}:{:#x} revision {} at {:#x}",
        label,
        id.vendor,
        id.device,
        id.revision,
        tis::BASE
    );
    let transport: &'static mut (dyn Transport + Send) = match transport.insert(slot) {
        Slot::Tis(tis) => tis,
        Slot::Crb(crb) => crb,
        Slot::AmdFtpm(_) => unreachable!(),
    };
    let _ = start_tcg(transport, image, server)?;
    Ok(())
}

/// Start `fstart-tcg` on `transport`, measure the CRTM version and the flash
/// copy of the reset `image` into PCR 0, and return `true` if measured boot
/// is active.
fn start_tcg(
    transport: &'static mut (dyn Transport + Send),
    image: Option<&'static [u8]>,
    server: bool,
) -> Result<bool, &'static str> {
    let log = crate::memory::dma_alloc(LOG_SIZE, 0x1000)?;
    let uefi = fstart_payload::SELECTED == fstart_payload::Selected::Uefi;
    let class = if server {
        fstart_tcg::PlatformClass::Server
    } else {
        fstart_tcg::PlatformClass::Client
    };
    if let Err(error) = fstart_tcg::start(transport, log, class, uefi) {
        error.report();
        match error.remedy() {
            fstart_tcg::Remedy::Halt => return Err("TPM protection"),
            // A reset would fail the same way; hidden instead (no ACPI).
            fstart_tcg::Remedy::Reset => fstart_log::error!("tpm: wrong startup locality, hidden"),
            fstart_tcg::Remedy::Hide | fstart_tcg::Remedy::None => {}
        }
        return Ok(false);
    }
    fstart_tcg::measure_crtm_version(fstart_stage::tcg::CRTM_VERSION);
    // The PSP copied the stage to DRAM, where it already ran and changed its
    // data: the root of trust measures the image where the flash maps it.
    match image.map(fstart_stage::boot::InPlace::mapped) {
        Some(image) => {
            let event = fstart_stage::boot::Event {
                pcr: 0,
                kind: EV_S_CRTM_CONTENTS,
                description: "fstart reset image",
                base: image.address(),
            };
            image.measure(&fstart_stage::boot::Measurement {
                log: &fstart_tcg::Tcg,
                event,
            });
        }
        None => {
            fstart_log::error!("tpm: no reset image entry to measure");
            fstart_tcg::measurement_error();
        }
    }
    Ok(true)
}

/// The SMM handler, before it is installed.
pub fn measure_smm(image: &'static [u8]) {
    use fstart_tcg::event::{EV_POST_CODE2, post_code};
    fstart_tcg::measure_blob(
        0,
        EV_POST_CODE2,
        post_code::SMM_CODE,
        image.as_ptr() as u64,
        image,
    );
}

/// Whether measured boot is active on a started discrete TPM.
pub fn active() -> bool {
    fstart_tcg::log().is_some()
}

/// Query the AMD PSP fTPM (`QueryCaps`, 0x05), bind reserved DRAM
/// command/response buffers in the PSP CRB register block (`psp_bar + 0x104D0`),
/// and start measured boot (`fstart-tcg`: `TPM2_Startup`, `TPM2_SelfTest`,
/// PCR 0 measurements, and TCG2 event log) so ACPI can expose `TPM2` (Start
/// Method 2) with its event log and `\_SB.TPM` to the OS.
///
/// # Safety
/// `psp_bar` must be the mapped PSP MMIO BAR for die 0.
pub unsafe fn init_amd_ftpm<T: C2pTransport>(
    psp_bar: u64,
    psp: &mut psp::Session<T>,
    clock: fstart_driver_amd::ccx::tsc::Tsc,
    image: Option<&'static [u8]>,
    server: bool,
) -> Result<(), &'static str> {
    if KIND.lock().is_some() {
        return Ok(());
    }
    let buf = crate::memory::dma_alloc(2 * ftpm::BUFFER_SIZE, 0x1000)?;
    // SAFETY: caller guarantees `psp_bar` is mapped.
    let ftpm = match unsafe { Ftpm::init(psp_bar, psp, &clock, buf) } {
        Ok(Some(ftpm)) => ftpm,
        Ok(None) => {
            fstart_log::info!("tpm: PSP fTPM not supported or inactive");
            return Ok(());
        }
        Err(err) => {
            let reason = match err {
                ftpm::InitError::Mailbox(_) => "mailbox",
                ftpm::InitError::Buffer => "buffer",
                ftpm::InitError::RegisterMismatch => "register mismatch",
            };
            fstart_log::warn!("tpm: PSP fTPM init failed ({})", reason);
            return Ok(());
        }
    };
    let Some(slot) = TRANSPORT.try_lock().map(SpinMutexGuard::leak) else {
        return Ok(());
    };
    let kind = TpmKind::AmdFtpm {
        control_area: ftpm.control_area(),
        cmd_addr: ftpm.cmd_addr(),
        cmd_size: ftpm.cmd_size(),
        rsp_addr: ftpm.rsp_addr(),
        rsp_size: ftpm.rsp_size(),
    };
    let (control_area, cmd_addr, rsp_addr) =
        (ftpm.control_area(), ftpm.cmd_addr(), ftpm.rsp_addr());
    let transport: &'static mut (dyn Transport + Send) =
        match slot.insert(Slot::AmdFtpm(FtpmTransport { ftpm, clock })) {
            Slot::AmdFtpm(ftpm) => ftpm,
            _ => unreachable!(),
        };
    if start_tcg(transport, image, server)? {
        if let Some(smm) = fstart_core::services::ffs_context::read_verified_asset(
            fstart_core::ffs::SMM_IMAGE_ASSET,
        ) {
            measure_smm(smm);
        }
        *KIND.lock() = Some(kind);
        fstart_log::info!(
            "tpm: AMD PSP fTPM control {:#x}, cmd {:#x}, rsp {:#x} (measured boot active)",
            control_area,
            cmd_addr,
            rsp_addr,
        );
    }
    Ok(())
}

/// The ACPI description of the TPM measured boot started on, or the AMD PSP
/// fTPM initialized by [`init_amd_ftpm`].
pub fn acpi() -> Option<fstart_acpi::devices::tpm::TpmTisAcpi> {
    use fstart_acpi::devices::tpm::{LogArea, TpmFamily, TpmTisAcpi};
    let kind = (*KIND.lock())?;
    let log = fstart_tcg::log();
    let (family, server) = match (log.as_ref().map(|l| l.family), kind) {
        (Some(fstart_tcg::Family::Tpm12), _) => (TpmFamily::Tpm12, true),
        (Some(fstart_tcg::Family::Tpm20), TpmKind::Crb) => (TpmFamily::Tpm20Crb, true),
        (Some(fstart_tcg::Family::Tpm20), TpmKind::Fifo) => (TpmFamily::Tpm20, true),
        (
            _,
            TpmKind::AmdFtpm {
                control_area,
                cmd_addr,
                cmd_size,
                rsp_addr,
                rsp_size,
            },
        ) => (
            TpmFamily::Tpm20AmdFtpm {
                control_area,
                cmd_addr,
                cmd_size,
                rsp_addr,
                rsp_size,
            },
            false,
        ),
        (None, _) => return None,
    };
    if let Some(ref l) = log {
        fstart_log::info!("acpi: TPM event log at {:#x}", l.base);
    }
    Some(TpmTisAcpi {
        family,
        server: log
            .as_ref()
            .map_or(server, |l| l.class == fstart_tcg::PlatformClass::Server),
        log: log.map(|l| LogArea {
            base: l.base,
            size: l.capacity as u32,
        }),
    })
}
