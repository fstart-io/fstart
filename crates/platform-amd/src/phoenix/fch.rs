// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix FCH after the console, as hooks for the flow:
//!
//! - [`init`], in [`crate::soc::Init::init_fch`] before the board's
//!   early GPIOs: the vendor's reset tasks, SMBus, the I2C/I3C devices,
//!   SD, HPET and the SPI BAR; [`espi_link`] after them, the board's eSPI
//!   link;
//! - [`usb_before_training`], before MPIO, and [`usb_after_training`],
//!   after it (openSIL `InitializeFchUsbTcTp1` and
//!   `FchUsbAfterPcieTrainingDoneTc`);
//! - [`ready_to_boot`] and [`memory_restore_signoff`], the vendor's
//!   ReadyToBoot work;
//! - [`smi_config`], the FCH SMI setup for [`crate::soc::DieInit::smi`].
use super::{Config, Phoenix};
use crate::soc::{Ctx, Soc as _};
use fstart_driver_amd::{
    ccx::tsc::Tsc,
    fch::{
        FchHw, SPI_BASE, espi, lpc, smi, sx,
        tacoma::{late, reset, usb},
    },
    smn::Smn,
    smu::{Smu, v13_0_4},
    window::Window,
};
use fstart_log::Hex;
use fstart_pci::ecam::GlobalEcam;
use tock_registers::interfaces::{ReadWriteable, Readable};

fn smu(ctx: &Ctx<'_, Phoenix>) -> Smu<GlobalEcam, Tsc> {
    Smu::new(
        ctx.hw.dies[0].smn(),
        Phoenix::SMU,
        ctx.clock,
        v13_0_4::MESSAGE_COUNT,
    )
}

fn smn(ctx: &Ctx<'_, Phoenix>) -> Smn<GlobalEcam> {
    ctx.hw.dies[0].smn()
}

/// Before the board's early GPIOs, as the vendor's reset tasks run before
/// its GPIO table (which wins a pad both set): tasks 0, 1 and 3 (PM
/// bits, A-Link index, the board's ACPI I/O and the SMBus decode),
/// SMBus, the I2C/I3C devices the board uses and their pads, SD off,
/// HPET and IOAPIC decode, the SPI BAR. Logs `phoenix: SMBus at b00`.
pub fn init(ctx: &Ctx<'_, Phoenix>) -> Result<(), &'static str> {
    let fch = &ctx.hw.fch;
    let (acpi, io) = (fch.acpi(), fch.io());
    let config = &ctx.config.fch;
    let mut delay = ctx.clock;
    reset::early(acpi);
    fstart_driver_amd::fch::tasks::reset::ab_bar(fch);
    reset::acpi_io(acpi, io, &config.acpi);
    if let Some(state) = reset::waking_from(io, &config.acpi.ports) {
        fstart_log::info!("phoenix: waking from S{}", state);
    }
    let smbus = reset::smbus(acpi);
    fstart_log::info!("phoenix: SMBus at {}", Hex(smbus.into()));
    if let Some(mask) = config.i2c {
        reset::i2c_power(acpi, mask, &mut delay).map_err(|_| "I2C power")?;
    }
    if reset::sd_off(acpi, &mut delay).is_err() {
        fstart_log::warn!("phoenix: SD didn't power off");
    }
    reset::hpet(acpi);
    // Route legacy 8254/HPET IRQ0 to FCH IOAPIC pin 2 before programming
    // board overrides; without Misc/Misc0 Linux's IO-APIC timer check panics.
    fstart_driver_amd::fch::irq::legacy_defaults(io);
    // A board supplies overrides, not a complete routing table. Leave the
    // SCI, GPIO and other sources alone unless explicitly listed.
    use fstart_driver_amd::fch::irq::{ENTRIES, MISC, MISC2, Mode, index, write};
    if config
        .irq_routes
        .iter()
        .any(|r| r.source >= ENTRIES || (MISC..=MISC2).contains(&r.source))
    {
        return Err("PCI interrupt routing");
    }
    // Keep root-bus INTx routes in sync with the _PRT we publish.
    if let Some(lines) = super::acpi::ACPI.fch_intx_gsi {
        for (pin, gsi) in lines.into_iter().enumerate() {
            write(
                io,
                index(fstart_driver_amd::fch::irq::A + pin as u8, Mode::Apic),
                gsi,
            );
        }
    }
    for route in config.irq_routes {
        write(io, index(route.source, Mode::Pic), route.pic);
        write(io, index(route.source, Mode::Apic), route.apic);
    }
    spi_bar(fch)
}

/// After the board's GPIOs (its eSPI pads): the eSPI link to its EC or
/// Super I/O, if it has one. Logs `phoenix: eSPI link up, slave config
/// ...`; Linux later finds the Framework EC at 62h/66h and its host
/// commands at 200h/800h.
pub fn espi_link(ctx: &Ctx<'_, Phoenix>) -> Result<(), &'static str> {
    if let Some(link) = &ctx.config.fch.espi {
        // SAFETY: the SPI BAR is FEC10000, decoded UC; BSP only.
        let mut controller = unsafe { espi::Native::new(SPI_BASE as usize) };
        let slave = espi::initialize(&mut controller, &ctx.clock, link, espi::Windows::Sixteen)
            .map_err(|error| {
                let (what, status) = match error {
                    espi::Error::Window => ("windows", 0),
                    espi::Error::Unavailable => ("unavailable", 0),
                    espi::Error::BusyTimeout => ("busy", 0),
                    espi::Error::CompletionTimeout => ("no completion", 0),
                    espi::Error::Status(status) => ("status", status),
                    espi::Error::Capability => ("capability", 0),
                    espi::Error::ChannelTimeout => ("channel not ready", 0),
                };
                fstart_log::error!("phoenix: eSPI {} {}", what, Hex(status.into()));
                "eSPI link"
            })?;
        fstart_log::info!("phoenix: eSPI link up, slave config {}", Hex(slave.into()));
    }
    Ok(())
}

/// The SPI/eSPI BAR in the LPC bridge (D14F3xA0) at [`SPI_BASE`], its
/// enable bits kept (vendor task 2's first write).
fn spi_bar(fch: &impl FchHw) -> Result<(), &'static str> {
    use lpc::SpiBase;
    let bridge = fch.lpc();
    let bar = bridge.at(lpc::SPI_BASE_ADDRESS);
    if bar.get() == u32::MAX {
        return Err("LPC bridge");
    }
    bar.modify(SpiBase::BASE.val(SPI_BASE >> 8));
    if bar.read(SpiBase::BASE) != SPI_BASE >> 8 {
        return Err("SPI BAR");
    }
    Ok(())
}

/// Before MPIO: the board's xHCIs, USB4 routers and PHYs staged in the
/// SMU (BIOS-SMU 2Ch, `phoenix: USB staged, n updates`), the functions
/// it turns off hidden. Its result goes to [`usb_after_training`].
pub fn usb_before_training(ctx: &Ctx<'_, Phoenix>) -> Result<usb::Staged, &'static str> {
    let staged = usb::Usb::new(&ctx.config.fch.usb)
        .map_err(|_| "USB policy")?
        .before_training(&smn(ctx), &smu(ctx))
        .map_err(usb_error)?;
    fstart_log::info!(
        "phoenix: USB staged, {} updates, init {}",
        staged.updates(),
        Hex(staged.init()[0].into())
    );
    Ok(staged)
}

/// After MPIO trained the links: BIOS-SMU 2Bh starts the controllers.
/// Afterwards Linux enumerates the xHCIs (unit 516: c0:00.3/.4 and
/// c2:00.3/.4) and the USB4 NHIs (c2:00.5/.6).
pub async fn usb_after_training(
    ctx: &Ctx<'_, Phoenix>,
    staged: usb::Staged,
) -> Result<(), &'static str> {
    staged.after_training(&smu(ctx)).await.map_err(usb_error)?;
    fstart_log::info!("phoenix: USB up");
    Ok(())
}

fn usb_error(error: usb::Error) -> &'static str {
    match error {
        usb::Error::Policy => "USB policy",
        usb::Error::Unavailable => "USB registers",
        usb::Error::Skipped => "USB skipped by the SMU",
        usb::Error::Smu(n, _) => {
            fstart_log::error!("phoenix: USB message {} failed", n);
            "USB SMU message"
        }
    }
}

/// ReadyToBoot (vendor FchInitLate): the USB functions' NBIF straps.
/// PMxA0's board bits are not known for any board yet
/// ([`late::pm_a0`]).
pub fn ready_to_boot(ctx: &Ctx<'_, Phoenix>) -> Result<(), &'static str> {
    late::usb_straps(&smn(ctx)).map_err(|_| "USB straps")
}

/// ReadyToBoot, for an image that keeps the vendor's APCB and its
/// memory-context restore (AmdMemRestoreDxe): sign the restore off.
pub fn memory_restore_signoff(ctx: &Ctx<'_, Phoenix>) {
    late::memory_restore_signoff(ctx.hw.fch.io());
}

/// The FCH's SMI setup: the board's ACPI blocks and SMI command port
/// (PMx6A, programmed by [`init`]; the FADT's SMI_CMD), fstart's ACPI
/// enable and disable values, and the sleep path through the SMU's
/// S3Entry ([`sx::Version::Tacoma`]): x86 leaves SLP_EN clear.
pub fn smi_config(config: &Config) -> smi::Config {
    smi::Config {
        ports: config.fch.acpi.ports,
        command: config.fch.acpi.smi_command,
        acpi_enable: smi::ACPI_ENABLE,
        acpi_disable: smi::ACPI_DISABLE,
        gevents: 0,
        version: sx::Version::Tacoma,
    }
}

impl crate::soc::DieInit for Phoenix {
    fn smi(ctx: &Ctx<'_, Self>, _: &Self::State) -> smi::Config {
        smi_config(ctx.config)
    }

    fn smm_installed(
        ctx: &Ctx<'_, Self>,
        state: &mut Self::State,
        tseg: &fstart_arch::x86::cpu::amd::smm::InstalledTseg,
    ) -> Result<(), &'static str> {
        super::late::smm_installed(ctx, &mut state.late, tseg)
    }
}
