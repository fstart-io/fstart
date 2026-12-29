extern crate alloc;

use alloc::vec::Vec;
use fstart_driver_amd::cpu::Silicon;
use fstart_driver_amd::df::program;
use fstart_driver_amd::fch;
use fstart_driver_amd::fch::FchHw;
use fstart_driver_amd::fch::tasks::env::EnvPolicy;

use crate::silicon::hw::PrimaryFch;
use crate::silicon::{Step, psp};

#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub silicon: crate::silicon::Policy,
    pub socket: SocketPolicy,
}

#[derive(Debug, Clone, Copy)]
pub struct SocketPolicy {
    /// SMU PPTable inputs (Rome/Milan; Naples has no PPTable).
    pub power: fstart_driver_amd::smu::v11::pptable::PowerPolicy,
    pub fch_env: EnvPolicy,
    /// Per-socket AHCI policy, used consistently at reset, env and late.
    /// A secondary socket with SATA lanes must not inherit the donor's
    /// all-disabled secondary-controller policy.
    pub sata: [fstart_driver_amd::fch::huashan::sata::SataPolicy; 2],
    /// Per-socket USB policy (OC maps, optional USB2 PHY tuning and USB3
    /// force-Gen1).
    pub usb: [fstart_driver_amd::fch::huashan::usb::UsbPolicy; 2],
}

pub struct Socket {
    pub policy: SocketPolicy,
    pub resume: bool,
    pub smm_installed: bool,
    /// SMM and PSP locks were already active on entry (CPU-only retaining reset).
    pub retained_locks: bool,
}

impl Socket {
    pub fn new(policy: SocketPolicy) -> Self {
        #[cfg(target_os = "none")]
        let retained_locks = {
            use fstart_arch::x86::cpu::amd::msr::{HWCR, Hwcr};
            use fstart_arch::x86::cpu::msr::{MsrAccess, NativeMsr};
            use tock_registers::interfaces::Readable;
            // SAFETY: HWCR exists on every AMD64 CPU.
            unsafe { NativeMsr::new() }.reg(HWCR).is_set(Hwcr::SMM_LOCK)
        };
        #[cfg(not(target_os = "none"))]
        let retained_locks = false;
        Self {
            policy,
            resume: false,
            smm_installed: false,
            retained_locks,
        }
    }
}

pub type Ctx = crate::silicon::Ctx<Socket>;

pub struct NumaPlan {
    pub domains: Vec<u8>,
    pub memory: Vec<(u64, u64, u32)>,
    pub cpus: Vec<u32>,
    pub root_bridges: Vec<u32>,
}

/// The FCH IOAPIC (`FEC0_0000h`) gets the generation's ID (ACPI_SMM §3.2).
pub fn set_fch_ioapic_id(generation: Silicon) {
    // SAFETY: the FCH IOAPIC is decoded at its fixed address.
    let ioapic = unsafe { fstart_arch::x86::ioapic::IoApic::new(0xfec0_0000) };
    ioapic.set_id(fstart_driver_amd::nbio::ioapic::fch_ioapic_id(generation));
}

/// The eight PEI reset tasks on socket 0's FCH (FCH_SP3 §2.1). Returns
/// whether this is an S3 resume.
pub fn fch_reset(
    fch: &PrimaryFch,
    generation: Silicon,
    policy: &SocketPolicy,
) -> Result<bool, &'static str> {
    use fch::{Sp3, tasks::reset};
    let version = Sp3::try_from(generation).step("FCH version")?;
    reset::prelim(fch, version);
    reset::ab_bar(fch);
    fch::spi::reset(fch, version, &fch::spi::SpiPolicy::default());
    reset::hw_acpi(fch, version);
    match version {
        Sp3::Zp => fstart_driver_amd::fch::taishan::sata::reset(
            &fch.smn(),
            &mut fstart_core::services::TimerDelay(fch.timer()),
        ),
        Sp3::Huashan(version) => {
            fstart_driver_amd::fch::huashan::sata::reset(fch, version, &policy.sata[0])
        }
    }
    fch::lpc::reset(fch, version);
    reset::espi(fch, false);
    Ok(reset::resume_sleep_type(fch) == 3)
}

pub fn fch_env(ctx: &Ctx) -> Result<(), &'static str> {
    use fch::tasks::env;
    let fch = &ctx.fch;
    let version = fch::Sp3::try_from(ctx.generation).step("FCH version")?;
    let policy = &ctx.socket.policy.fch_env;
    if let Some(on) = env::hw_acpi_pre(fch, version, policy) {
        fstart_log::info!(
            "fch: PCIe reference clock spread {}",
            if on { "on" } else { "off" }
        );
    }
    env::hw_acpi(fch, version, policy);
    fch::lpc::env(fch, version);
    env::sd(fch, version);
    fch::alink::clock_gating(fch, version, &fch::alink::AbPolicy::default_for(version));
    Ok(())
}

/// ReadyToBoot (SOC_DF §3.7, PSP_APOB §3.4, FCH_SP3 §2.3): FCH late
/// tasks (the SoC's `fch_late` after the common ones), DF extended config
/// off, PSP LockDFReg, Milan DRTM off and TPM establishment reset, BootDone
/// last, all through the PSP's one [`psp`] session: a command that failed
/// may leave the PSP owning its buffer, and none follows it.
#[inline]
pub fn ready_to_boot(
    ctx: &Ctx,
    fch_late: impl FnOnce() -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    use fstart_driver_amd::psp::boot;
    let version = fch::Sp3::try_from(ctx.generation).step("FCH version")?;
    fch::tasks::late::hw_acpi(&ctx.fch, version, &[]);
    fch_late()?;
    program::ready_to_boot(&ctx.df, &ctx.topology.nodes);
    if ctx.socket.retained_locks {
        fstart_log::info!(
            "sp3: SMM/PSP locks retained across CPU-only reset; skipping PSP LockDFReg/BootDone"
        );
        return Ok(());
    }
    let mut psp = psp(ctx)?;
    boot::lock_df(&mut psp, &ctx.timer).step("PSP LockDFReg")?;
    // Milan's: a TPM answers in its locality-0 page (all-ones: none).
    // SAFETY: a read of the TPM's MMIO page.
    let tpm = ctx.generation == Silicon::Gn
        && unsafe { fstart_core::mmio::read32(0xfed4_0000 as *const u32) } != u32::MAX;
    // SAFETY: the last step before the payload; SMM is locked.
    unsafe { boot::ready_to_boot(&mut psp, &ctx.timer, tpm) }.map_err(|(what, _)| what)
}
