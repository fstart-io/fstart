// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix FCH after the console, as hooks for the flow:
//!
//! - [`init`], in [`crate::soc::Init::init_fch`] before the board's
//!   early GPIOs: the vendor's reset tasks, SMBus, the I2C/I3C devices,
//!   SD, HPET and the SPI BAR; [`espi_link`] after them, the board's eSPI
//!   link;
//! - [`usb_before_training`], before MPIO, and [`usb_after_training`],
//!   after it;
//! - [`ready_to_boot`], the vendor's ReadyToBoot work (xHCI PME wake routing
//!   and USB NBIF straps).
use super::{I2c, Phoenix};
use crate::soc::Ctx;
use fstart_driver_amd::{
    fch::{
        FchHw, SPI_BASE, acpimmio, espi, lpc, sx,
        tacoma::{self, late, reset, usb},
    },
    smn::Smn,
    window::Window,
};
use fstart_log::Hex;
use fstart_pci::ecam::GlobalEcam;
use tock_registers::interfaces::{ReadWriteable, Readable};

fn smn(ctx: &Ctx<'_, Phoenix>) -> Smn<GlobalEcam> {
    ctx.hw.dies[0].smn()
}

/// Before the board's early GPIOs, as the vendor's reset tasks run before
/// its GPIO table (which wins a pad both set): tasks 0, 1 and 3 (PM
/// bits, A-Link index, the board's ACPI I/O and the SMBus decode),
/// SMBus, the I2C/I3C devices the board uses and their pads, SD off,
/// HPET and IOAPIC decode, the SPI BAR. Logs `phoenix: SMBus at b00`.
#[inline]
pub fn init(ctx: &Ctx<'_, Phoenix>) -> Result<(), &'static str> {
    let fch = &ctx.hw.fch;
    let (acpi, io) = (fch.acpi(), fch.io());
    let config = &ctx.config.fch;
    let mut delay = ctx.clock;
    reset::early(acpi);
    fstart_driver_amd::fch::tasks::reset::ab_bar(fch);
    reset::acpi_io(acpi, io, &config.acpi);
    if let Some(state) = sx::waking_from(io, &config.acpi.ports) {
        fstart_log::info!("phoenix: waking from S{}", state as u32);
    }
    let smbus = fstart_driver_amd::fch::smbus::SMBUS_IO;
    fstart_log::info!("phoenix: SMBus at {}", Hex(smbus.into()));
    if let Some(controllers) = config.i2c {
        // I2C0-3 on, then each pad pair as the board has it.
        tacoma::power_devices(acpi, tacoma::aoac::I2C, 10000, &mut delay)
            .map_err(|_| "AOAC power")?;
        let buses = controllers.map(|controller| match controller {
            I2c::Off => reset::Bus::Off,
            I2c::Powered | I2c::Described(_) => reset::Bus::I2c,
        });
        reset::i2c_power(acpi, &buses, &mut delay).map_err(|_| "I2C power")?;
    }
    if config.espi.is_some() {
        tacoma::power_devices(acpi, [acpimmio::AoacDevice::ESPI], 10000, &mut delay)
            .map_err(|_| "AOAC power")?;
    }
    // Neither board has a card reader or an eMMC on the FCH's SD
    // controller, and no table of either vendor's firmware describes one.
    if reset::sd_off(acpi, &mut delay).is_err() {
        fstart_log::warn!("phoenix: SD didn't power off");
    }
    acpimmio::enable_hpet_ioapic(acpi);
    reset::clock_gating(acpi);
    reset::alink_init(fch);
    reset::aoac_shadow_and_zstate_timing(acpi);
    // Route legacy 8254/HPET IRQ0 to FCH IOAPIC pin 2 before programming
    // board overrides; without Misc/Misc0 the OS finds no timer interrupt
    // on the IOAPIC and panics.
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
    for (pin, gsi) in super::acpi::FCH_INTX_GSI.into_iter().enumerate() {
        write(
            io,
            index(fstart_driver_amd::fch::irq::A + pin as u8, Mode::Apic),
            gsi,
        );
    }
    for route in config.irq_routes {
        write(io, index(route.source, Mode::Pic), route.pic);
        write(io, index(route.source, Mode::Apic), route.apic);
    }
    spi_bar(fch)?;
    fstart_driver_amd::fch::spi::lock_hfp_rom_access(fch);
    Ok(())
}

/// After the board's GPIOs (its eSPI pads): the eSPI link to its EC or
/// Super I/O, if it has one. Logs `phoenix: eSPI link up, slave config
/// ...`.
#[inline]
pub fn espi_link(ctx: &Ctx<'_, Phoenix>) -> Result<(), &'static str> {
    if let Some(link) = &ctx.config.fch.espi {
        // SAFETY: the SPI BAR is FEC10000, decoded UC; BSP only.
        let mut controller = unsafe { espi::Native::new(SPI_BASE as usize) };
        let slave = espi::initialize(&mut controller, &ctx.clock, link, espi::Generation::Tacoma)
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
#[inline]
pub fn usb_before_training(ctx: &Ctx<'_, Phoenix>) -> Result<usb::Staged, &'static str> {
    let staged = usb::Usb::new(&ctx.config.fch.usb)
        .map_err(|_| "USB policy")?
        .before_training(&smn(ctx), &super::smu(ctx))
        .map_err(usb_error)?;
    fstart_log::info!(
        "phoenix: USB staged, {} updates, init {}",
        staged.updates(),
        Hex(staged.init()[0].into())
    );
    Ok(staged)
}

/// After MPIO trained the links: BIOS-SMU 2Bh starts the controllers.
/// Afterwards the OS finds the xHCIs (functions 3 and 4 behind the
/// bridges 8.1 and 8.3) and the USB4 host interfaces (functions 5 and 6
/// behind 8.3).
#[inline]
pub async fn usb_after_training(
    ctx: &Ctx<'_, Phoenix>,
    staged: usb::Staged,
) -> Result<(), &'static str> {
    staged
        .after_training(&super::smu(ctx))
        .await
        .map_err(usb_error)?;
    fstart_log::info!("phoenix: USB up");
    Ok(())
}

#[inline]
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

/// The FCH's reference clock outputs (`FCH::MISC::GPPCLKCNTRL`) from the
/// ports' clock requests: an output a port's line gates runs on request,
/// the others are off. The register holds every output, so it is written
/// only when the board states the line of each of `ports`.
pub fn gpp_clocks(ctx: &Ctx<'_, Phoenix>, ports: &[fstart_driver_amd::dxio::phx::Port]) {
    use fstart_driver_amd::fch::acpimmio::{GppClkMode, set_gpp_clocks};
    let mut modes = [GppClkMode::Off; 7];
    for port in ports {
        let Some(line) = port.clock.line() else {
            return;
        };
        modes[line as usize] = GppClkMode::ClkReq;
    }
    set_gpp_clocks(ctx.hw.fch.acpi(), &modes);
}

/// ReadyToBoot: the xHCIs' PME as wake events on the GPEs the tables'
/// `\_GPE._L19`/`_L1A` and `_PRW` name (XHC0/XHC1, and XHC3/XHC4 with the
/// tunnel bridges of a board with a USB4 port), then the USB functions'
/// NBIF straps.
#[inline]
pub fn ready_to_boot(ctx: &Ctx<'_, Phoenix>) -> Result<(), &'static str> {
    late::usb_wake(ctx.hw.fch.acpi(), &ctx.config.fch.usb);
    late::usb_straps(&smn(ctx)).map_err(|_| "USB straps")
}
