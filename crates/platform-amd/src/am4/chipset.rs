// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Promontory chipset behind one of the CPU's links: its xHCI firmware
//! from the flash, its USB and SATA configuration, and its last step before
//! the OS. A board boots from the CPU's own lanes without it, so a failure
//! is logged and not fatal.
use super::init::{Context, Die};
use fstart_core::mmio::MmioWindow;
use fstart_driver_amd::{
    dxio::{Dxio, lanes::Speed, ports::am4::EarlyLink},
    promontory::{self, BoardId, BootState, Error, Firmware, LinkSpeed, Policy, Resources},
    smu::v11,
};
use fstart_pci::{EcamDevice, PciAddress, PciEcam};

/// A board's chipset.
#[derive(Clone, Copy)]
pub struct Chipset {
    pub policy: &'static Policy,
    /// The straps that say which board this is.
    pub straps: Straps,
    /// The chipset's GPIOs the board drives before the OS, and those high.
    pub outputs: (u8, u8),
}

/// The board ID on the chipset's GPIOs 0-7.
#[derive(Debug, Clone, Copy)]
pub struct Straps {
    pub mask: u8,
    pub expected: u8,
}

/// The chipset's GPIO block, where its vendor drivers put it.
const GPIO: (usize, u32) = (0xfec3_0000, 0x1000);
/// The chipset's bus while the PCI allocator hasn't run.
const TEMPORARY_BUS: u8 = 1;
const APERTURE: u64 = 1 << 20;
/// The firmware's slot in the flash: its header and image.
const FIRMWARE_SIZE: usize = 0x1_c00c;

fn gpio() -> MmioWindow {
    // SAFETY: the chipset's GPIO block; the driver opens its decode around
    // every use.
    unsafe { MmioWindow::new(GPIO.0, GPIO.1) }
}

fn describe(error: Error) -> (&'static str, u32) {
    match error {
        Error::Resources => ("resources", 0),
        Error::ChipsetNotFound => ("no chipset", 0),
        Error::MissingFunction => ("missing function", 0),
        Error::InvalidImage => ("firmware image", 0),
        Error::Link => ("link speed", 0),
        Error::IndexBusy => ("index busy", 0),
        Error::DownloadBusy => ("download busy", 0),
        Error::DownloadAddress => ("download address", 0),
        Error::Activation => ("activation", 0),
        Error::BoardId(id) => ("board ID", id as u32),
    }
}

/// The 400-series firmware the EFS of `flash` names.
fn firmware(flash: &'static [u8]) -> Result<Firmware<'static>, Error> {
    use fstart_amdfw_format::{Flash, Profile, efs::BiosDirectorySlot::Family17hModel30};
    let (_, efs) = Flash::new(flash)
        .with_profile(Profile::for_slot(Family17hModel30))
        .efs()
        .ok_or(Error::InvalidImage)?;
    // The pointer is an address below 4 GiB or an offset: the flash is the
    // 16 MiB there, so both have the same low bits.
    let offset = efs.lp_promontory.get() as usize & (flash.len() - 1);
    flash
        .get(offset..offset + FIRMWARE_SIZE)
        .ok_or(Error::InvalidImage)
        .and_then(Firmware::parse)
}

/// With the links trained: load the chipset's firmware through its
/// early trained `link` and configure its USB and SATA ports.
pub(super) fn initialize(
    die: &mut Die,
    chipset: &Chipset,
    link: Option<EarlyLink>,
    flash: &'static [u8],
) -> Option<BootState> {
    let result = start(die, chipset, link, flash);
    match result {
        Ok(state) => {
            let how = match state {
                BootState::AlreadyRunning => "already running",
                BootState::Uploaded => "loaded",
            };
            fstart_log::info!("promontory: firmware {}", how);
        }
        Err(error) => {
            let (what, value) = describe(error);
            fstart_log::error!("promontory: {} ({:#x})", what, value);
        }
    }
    result.ok()
}

fn start(
    die: &mut Die,
    chipset: &Chipset,
    link: Option<EarlyLink>,
    flash: &'static [u8],
) -> Result<BootState, Error> {
    let link = link.ok_or(Error::ChipsetNotFound)?;
    let ctx = &mut die.ctx;
    let aperture = ctx
        .non_pci
        .first_mut()
        .and_then(|pool| pool.alloc(APERTURE))
        .ok_or(Error::Resources)?;
    let resources = Resources {
        ecam: ctx.pci_root,
        mapped_ecam_bytes: ctx.pci_root.ecam_size() as usize,
        root_port: link.bridge,
        secondary: TEMPORARY_BUS,
        // SAFETY: 1 MiB of the root bridge's MMIO reserved for the firmware.
        mmio: unsafe { MmioWindow::new(aperture as usize, APERTURE as u32) },
    };
    let enable_gpio_route = || link.enable_promontory_gpio(&die.nbio);
    let straps = BoardId {
        enable_route: &enable_gpio_route,
        window: gpio(),
        direction: 0,
        input_latch: 0,
        output_latch: 0,
        mask: chipset.straps.mask,
        expected: chipset.straps.expected,
    };
    let dxio = Dxio::new(&die.smu, v11::msg::DXIO);
    resources.initialize(
        &ctx.timer,
        firmware(flash)?,
        chipset.policy,
        Some(&straps),
        |speed| {
            let speed = match speed {
                LinkSpeed::Gen1 => Speed::Gen1,
                LinkSpeed::Restore => link.speed,
            };
            fstart_core::task::block_on(dxio.set_link_speed(speed, link.engine))
                .map_err(|_| Error::Link)
        },
    )
}

/// The chipset's function `function` as `pci` enumerated it.
fn function(ctx: &Context, pci: &PciEcam, function: u8) -> Option<EcamDevice> {
    let xhci = pci.devices().find(|&address| {
        pci.device(address)
            .is_some_and(|device| matches!(device.read32(0), 0x43d0_1022..=0x43d8_1022))
    })?;
    let address = PciAddress::new(xhci.segment(), xhci.bus(), xhci.device(), function);
    EcamDevice::from_root(ctx.pci_root, ctx.pci_root.ecam_size() as usize, address)
}

/// Before the OS, after enumeration: the board's chipset outputs, and the
/// chipset's end of boot.
pub(super) fn finish(ctx: &Context, chipset: &Chipset, pci: &PciEcam, state: BootState) {
    let result = (|| {
        let (pins, high) = chipset.outputs;
        let gpio_function = function(ctx, pci, 2).ok_or(Error::MissingFunction)?;
        promontory::set_gpio_outputs(&gpio_function, gpio(), pins, high)?;
        let xhci = function(ctx, pci, 0).ok_or(Error::MissingFunction)?;
        let bar = xhci.read32(0x10) & !0xf;
        if bar == 0 {
            return Err(Error::Resources);
        }
        // SAFETY: the BAR the PCI allocator assigned.
        let mmio = unsafe { MmioWindow::new(bar as usize, 0x8000) };
        promontory::finish_boot(&xhci, mmio, &ctx.timer, state)
    })();
    if let Err(error) = result {
        let (what, value) = describe(error);
        fstart_log::error!("promontory: end of boot: {} ({:#x})", what, value);
    }
}
