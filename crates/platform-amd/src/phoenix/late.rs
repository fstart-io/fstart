// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix from SMM installation to the payload: what the steps of
//! [`crate::soc::Init`] after MP do, for the SoC's `Init` to call with
//! the [`Late`] it keeps in its state.
//!
//! The PSP's late commands, in the FW16 vendor's order (AmdPspDxeV2Phx,
//! `silicon-dxe-smm` §4): SmmInfo (0x02) once SMM is installed and locked
//! ([`smm_installed`]), LockDFReg (0x1B) once PCI is enumerated
//! ([`after_resources`], the vendor's PciEnumerationComplete), SmmLock
//! (0x6C) with the locks ([`finalize`]) and BootDone (0x06) right before
//! the payload ([`boot_done`]). Never ROM Armor (0x50): x86 flash writes
//! would stop working. The mailbox is MMIO at the PSP BAR the IOHC has at
//! `+0x2E0` (registers at `+0x10570`).
//!
//! The vendor ignores a refused command; here each is fail-closed like the
//! other SoCs': LockDFReg needs the SMM info (the DF lock breaks device DMA
//! without it) and a refusal halts before the OS runs unlocked.
use super::{IOHC, Phoenix};
use crate::acpi::prt;
use crate::soc::Ctx;
use fstart_arch::x86::cpu::amd::smm::InstalledTseg;
use fstart_driver_amd::{
    fch::{acpimmio::AcpiPorts, smi, sx, tacoma},
    nbio::{
        ioapic::{BridgeRouting, Route, br_interrupt_routing},
        iohc::PSP_BAR,
    },
    psp::{
        self,
        boot::Psp,
        command::{BootDone, SmmLock},
    },
};
use fstart_pci::{PciEcam, ecam::GlobalEcam};
use tock_registers::interfaces::{ReadWriteable, Readable};

/// The ACPI PM blocks: what the SMM handler, the FADT and the DSDT use.
pub const ACPI_PORTS: AcpiPorts = tacoma::ACPI_PORTS;

/// The bridges an IOHC routes: NB_PROG_DEVICE_REMAP and
/// IOAPIC_BR_INTERRUPT_ROUTING each have one register per bridge.
const BRIDGES: usize = 20;
/// NB_PROG_DEVICE_REMAP of bridge 0 (openSIL `PHX_IOHC.h`
/// `IOHCx13b100b8`): the bridge's device and function.
const DEVICE_REMAP: u32 = IOHC + 0xb8;

/// What the steps after MP keep.
pub struct Late {
    /// The NBIO IOAPIC, where the NBIO early init mapped it
    /// ([`super::Routed`]'s BARs).
    pub nbio_ioapic: u32,
    /// Die 0's PSP mailbox once it took the SMM info.
    psp: Option<Psp>,
    /// The INTx routes of the bridges [`ready_to_boot`] found, for `_PRT`.
    pub routes: heapless::Vec<prt::Bridge, BRIDGES>,
}

impl Late {
    pub const fn new(nbio_ioapic: u32) -> Self {
        Self {
            nbio_ioapic,
            psp: None,
            routes: heapless::Vec::new(),
        }
    }

    fn psp(&mut self) -> Result<&mut Psp, &'static str> {
        self.psp
            .as_mut()
            .ok_or("PSP SMM info (needed for the PSP's locks)")
    }
}


/// The FCH's SMI setup: fstart's SMI command values on the ACPI blocks of
/// [`ACPI_PORTS`], the sleep path through the SMU ([`sx::Version::Tacoma`]).
pub const SMI: smi::Config = smi::Config {
    ports: ACPI_PORTS,
    acpi_enable: smi::ACPI_ENABLE,
    acpi_disable: smi::ACPI_DISABLE,
    gevents: 0,
    version: sx::Version::Tacoma,
};

/// The board's SMM handler in TSEG with the FCH as the SMI owner (the
/// ACPI blocks decoded first), then the PSP's SMM info
/// ([`smm_installed`]): `crate::flow::Soc::install_smm`.
#[cfg(all(feature = "bundle", target_os = "none"))]
pub fn install_smm(
    ctx: &Ctx<'_, Phoenix>,
    late: &mut Late,
    mp: &fstart_arch::x86::mp::MpHandle,
) -> Result<(), &'static str> {
    use crate::soc::Init as _;
    use fstart_driver_amd::fch::FchHw;
    fstart_driver_amd::fch::acpimmio::acpi_ports(ctx.hw.fch.acpi(), ACPI_PORTS);
    let smi = crate::smm::Smi {
        fch: &ctx.hw.fch,
        config: crate::smm::SmmConfig {
            fch: SMI,
            ecam_base: Phoenix::pci_segment(ctx.hw).ecam_base,
            bmc: ctx.board.bmc_sx_notify,
            soc: (),
        },
        sources: |_, _| {},
    };
    let tseg = crate::tseg::install(
        Phoenix::NAME,
        mp,
        &smi,
        ctx.memory.tseg,
        ctx.memory.tseg_size,
    )?;
    smm_installed(ctx, late, &tseg)
}

/// SMM is installed and locked in `tseg`: the PSP gets its SMM info
/// (C2P 0x02). Phoenix's PSP takes commands by Milan's rules
/// ([`psp::Variant::Gn`]): the vendor's sender (AmdPspDxeV2Phx `4d00`)
/// waits for the command byte to clear and reads the status from the low
/// 16 bits, and the PSP takes SmmLock.
///
/// The SMM info is the one the other native flows and coreboot send: the
/// mask without its low 16 bits and a 4 KiB P2C buffer. The vendor sends
/// the raw SMM_MASK and 8 KiB (AmdPspP2CmboxV2 `2468`); the buffer's size
/// is in the request, and coreboot's request is the one this unit booted
/// Linux with (LockDFReg "OK" in its log).
pub fn smm_installed(
    ctx: &Ctx<'_, Phoenix>,
    late: &mut Late,
    tseg: &InstalledTseg,
) -> Result<(), &'static str> {
    let bar = PSP_BAR
        .base_below_4g(&ctx.hw.dies[0].smn())
        .ok_or("PSP BAR")?;
    late.psp = psp::boot::notify_smm(bar, psp::Variant::Gn, tseg, &ctx.clock);
    Ok(())
}

/// PCI is enumerated and the fabric routed: LockDFReg (0x1B), where the
/// vendor sends it. No DF write follows but [`ready_to_boot`]'s, which the
/// vendor makes after the lock too.
pub fn after_resources(ctx: &Ctx<'_, Phoenix>, late: &mut Late) -> Result<(), &'static str> {
    psp::boot::lock_df(late.psp()?, &ctx.clock).map_err(|(name, error)| {
        let (why, value) = error.parts();
        fstart_log::error!("phoenix: PSP {} failed: {} {:#x}", name, why, value);
        "PSP LockDFReg"
    })?;
    fstart_log::info!("phoenix: PSP DF registers locked");
    Ok(())
}

/// Ready to boot, before the tables: the IOAPIC IDs (FCH 0, NBIO 1), the
/// vendor's DF ReadyToBoot write (no CF8 extended configuration access,
/// D18F0x0C00 bit 0) and the bridges' INTx routes for `_PRT`, read back
/// from the IOHC: which bridge each routing register is for
/// (NB_PROG_DEVICE_REMAP) and its route. `bsp_apic` is the BSP's APIC ID.
///
/// On Phoenix a route's MAP is the bridge's own group of four IOAPIC pins
/// (the vendor's root `_PRT`: device 1 at pins 0-3, 2 at 4-7, 3 at 8-11, 4
/// at 12, 8 at 16-18, the MAPs of openSIL's table 0-4), where the server
/// NBIOs have the pin itself: [`prt::Bridge`] gets the pin of the bridge's
/// INTx in that group.
pub fn ready_to_boot(
    ctx: &Ctx<'_, Phoenix>,
    late: &mut Late,
    pci: &PciEcam,
    bsp_apic: u8,
) -> Result<(), &'static str> {
    let ioapic = late.nbio_ioapic;
    ctx.hw.init_ioapics(bsp_apic, |_| ioapic);
    // SAFETY: node 0's DF, BSP only; the register is outside the PSP's
    // lock set (the vendor writes it after LockDFReg).
    let df = unsafe { fstart_driver_amd::df::v4::Df::new(GlobalEcam, 0) };
    df.reg(fstart_driver_amd::df::DfReg::<CoreMasterAccess::Register>::new(0, 0xc00))
        .modify(CoreMasterAccess::CF8_EXTENDED::CLEAR);
    let smn = ctx.hw.dies[0].smn();
    late.routes.clear();
    for index in 0..BRIDGES {
        let devfn = smn.read32(DEVICE_REMAP + 4 * index as u32) as u8;
        let (device, function) = (devfn >> 3, devfn & 7);
        let bridge = fstart_pci::ecam::EcamDevice::from_devfn(0, devfn);
        if pci.device(bridge.address()).is_none() || bridge.read16(0x0a) != 0x0604 {
            continue;
        }
        let routing = smn.reg(br_interrupt_routing(index)).extract();
        let mut route = prt::Bridge {
            device,
            function,
            route: Route {
                group: routing.read(BridgeRouting::GROUP) as u8,
                swizzle: routing.read(BridgeRouting::SWIZZLE) as u8,
                map: 0,
            },
            internal: device >= 7,
        };
        route.route.map = 4 * routing.read(BridgeRouting::MAP) as u8 + route.intx();
        late.routes.push(route).map_err(|_| "PCI bridges")?;
    }
    Ok(())
}

/// After the last fabric write: SmmLock (0x6C). SMM was locked on every
/// CPU when it was installed.
pub fn finalize(ctx: &Ctx<'_, Phoenix>, late: &mut Late) -> Result<(), &'static str> {
    late.psp()?.send(&ctx.clock, SmmLock).map_err(|error| {
        let (why, value) = error.parts();
        fstart_log::error!("phoenix: PSP SmmLock failed: {} {:#x}", why, value);
        "PSP SmmLock"
    })?;
    fstart_log::info!("phoenix: PSP SMM locked");
    Ok(())
}

/// Right before the payload, the APs parked: BootDone (0x06), header only
/// as the vendor sends it. Afterwards the PSP takes commands from SMM
/// only. A failure is logged, as by the vendor and on Picasso: the
/// session refuses a retry, the transition may have happened, and the
/// locks are already in place.
pub fn boot_done(ctx: &Ctx<'_, Phoenix>, late: &mut Late) {
    match late.psp().map(|psp| psp.send(&ctx.clock, BootDone)) {
        Ok(Ok(_)) => fstart_log::info!("phoenix: PSP boot done"),
        Ok(Err(error)) => {
            let (why, value) = error.parts();
            fstart_log::error!("phoenix: PSP BootDone failed: {} {:#x}", why, value)
        }
        Err(what) => fstart_log::error!("phoenix: no BootDone: {}", what),
    }
}

tock_registers::register_bitfields![u32,
    /// D18F0x0C00 (DF4 CoreMasterAccessCtrl).
    CoreMasterAccess [
        /// CF8/CFC reach extended configuration space (CF8\[27:24\]).
        CF8_EXTENDED OFFSET(0) NUMBITS(1) []
    ]
];
