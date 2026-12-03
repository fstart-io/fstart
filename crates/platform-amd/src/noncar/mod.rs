// SPDX-License-Identifier: MIT OR Apache-2.0
//! The SoCs made of dies with one root complex each (Picasso, Zeppelin) on
//! the flow ([`crate::flow`]): what the flow's services are for them
//! ([`DieSoc`]), their reset image's layout and their host plan. A SoC
//! module ([`crate::zeppelin`], [`crate::picasso`]) says what differs.
pub mod acpi;
#[cfg(all(feature = "stage-runtime", target_os = "none"))]
pub mod boot;
#[cfg(feature = "host")]
pub mod host;
pub mod smbios;

#[cfg(all(
    feature = "stage-runtime",
    target_os = "none",
    feature = "payload-uefi-basic"
))]
pub use crate::flow::Peripherals;
#[cfg(all(feature = "stage-runtime", target_os = "none"))]
pub use crate::flow::{
    Chipset, Console, Cpus, Early, Enumerated, FchUp, Published, Ready, Stage, Trained, fail,
};
pub use crate::flow::{Ctx, Devices, Memory, Silicon, Tables};
pub use crate::soc::Hw;

use crate::acpi::SocAcpi;
use crate::layout::{Layout, Region};
use crate::smbios::SocSmbios;
use fstart_amdfw_format::efs::BiosDirectorySlot;
use fstart_driver_amd::df::Die;
use fstart_pci::ecam::GlobalEcam;

/// The most dies the flow handles: two sockets of four.
pub const MAX_DIES: usize = 8;

/// TSEG, at the top of the DRAM below 4 GiB: 8 MiB.
pub const TSEG_SIZE: u32 = 8 << 20;

/// The bridge of the port the board's DXIO descriptors attach its onboard
/// display to, on the root bus of its die in `pci`
/// ([`crate::soc::Init::display_port`]).
pub fn display_port<S: DieSoc>(
    config: &S::Config,
    pci: &fstart_pci::PciEcam,
) -> Option<fstart_pci::PciAddress> {
    let roots: alloc::vec::Vec<(u16, u8)> = pci
        .roots()
        .iter()
        .map(|root| (root.info().segment, *root.buses().start()))
        .collect();
    crate::soc::display_port(&smbios::ports(S::descriptors(config), &roots))
}

/// A SoC made of dies ([`Hw`]): what the flow needs to know of it beyond
/// its silicon init, and what its tables differ in from the other such
/// SoCs'. The flow's services ([`crate::flow::Soc`]) are the same for all
/// of them.
pub trait DieSoc: crate::soc::DieInit {
    const LAYOUT: Layout;
    /// Where the PSP writes the APOB.
    const APOB: Region;
    /// The native EFI settings store in the ROM window, outside the FFS.
    const NVRAM: Option<Region> = None;
    /// Warm-reset-preserved RAM buffer for CrabEFI deferred runtime variable
    /// writes, inside `LAYOUT.early` and disjoint from stack, heap, and APOB.
    const DEFERRED_BUFFER: Option<Region> = None;
    /// Where the PSP finds the BIOS directory.
    const BIOS_DIRECTORY: BiosDirectorySlot;
    /// A server SoC: the TCG platform class of its measured boot.
    const SERVER: bool;
    /// What the SMBIOS tables say of the package and its memory.
    const SMBIOS: SocSmbios;
    /// What the SoC's ACPI tables differ in.
    const ACPI: &'static SocAcpi;

    /// The NBIO IOAPIC of `die`.
    fn ioapic(state: &Self::State, die: u8) -> u32;
    /// The DXIO engines of each die, in die order: what the board
    /// attaches to the PCIe ports.
    fn descriptors(_config: &Self::Config) -> &[&'static [fstart_driver_amd::dxio::Descriptor]] {
        &[]
    }
    /// The SoC's own controllers for the tables, once the silicon init is
    /// done: the enabled fixed-address devices and further `\_SB` AML (FCH
    /// controllers and the devices behind them).
    fn acpi_devices(
        _config: &Self::Config,
        _state: &Self::State,
    ) -> Result<(Devices, alloc::vec::Vec<u8>), &'static str> {
        Ok((Devices::new(), alloc::vec::Vec::new()))
    }
    /// The IOMMU requesters of those controllers that are not PCI functions
    /// ([`crate::acpi::Inputs::ivrs_devices`]).
    fn ivrs_devices(_state: &Self::State) -> alloc::vec::Vec<fstart_acpi::ivrs::DeviceEntry> {
        alloc::vec::Vec::new()
    }
    /// The DRAM of each die, for SRAT (domain = die), if the dies are NUMA
    /// nodes: several and not interleaved.
    fn die_memory(_dies: &[Die<Self, GlobalEcam>]) -> Option<DieMemory> {
        None
    }
    /// The display, at ready to boot ([`crate::flow::Soc::init_display`]).
    fn init_display(
        _silicon: &mut Silicon<Self>,
        _ctx: &Ctx<'_, Self>,
        _pci: &fstart_pci::PciEcam,
    ) -> Result<(), &'static str> {
        Ok(())
    }
    /// The board's devices for CrabEFI to drive, after the buses are set up.
    #[cfg(all(
        feature = "stage-runtime",
        target_os = "none",
        feature = "payload-uefi-basic"
    ))]
    fn peripherals(_ctx: &Ctx<'_, Self>, _config: &Self::Config) -> Peripherals {
        Peripherals::new()
    }
}

impl<S: DieSoc> crate::flow::Soc for S {
    const TSEG_SIZE: u32 = TSEG_SIZE;
    type Flow = ();

    /// The APOB where the PSP's directory puts it, the e820 with the
    /// firmware's DRAM and TSEG reserved, WB DRAM and WP flash, then the
    /// FFS of the layout.
    #[cfg(all(feature = "stage-runtime", target_os = "none"))]
    fn map(
        hw: &mut Hw<S>,
        _: &mut S::Config,
        board: &crate::board::Facts,
        msr: &fstart_arch::x86::cpu::msr::NativeMsr,
        _: fstart_driver_amd::ccx::tsc::Tsc,
        boot: &crate::ab::BootSource,
    ) -> Result<crate::flow::Mapped<S>, &'static str> {
        use crate::memory::{self, Reservation, TopOfMemory};
        use fstart_driver_amd::{
            apob::{Apob, sysmap},
            ccx::cache,
        };
        use fstart_log::Hex;
        let (top_mem, top_mem2) =
            fstart_driver_amd::ccx::msr::memory_limits(msr).map_err(|_| "TOP_MEM from the PSP")?;
        // SAFETY: the PSP wrote the APOB here before releasing the BSP and
        // the memory map keeps it reserved.
        let bytes = unsafe {
            core::slice::from_raw_parts(S::APOB.base as *const u8, S::APOB.size as usize)
        };
        let apob = Apob::new(bytes, S::psp(hw)).ok();
        let map = apob
            .as_ref()
            .and_then(|apob| sysmap::first_system_memory_map(apob).ok()?.sorted().ok())
            .ok_or("APOB")?;
        fstart_log::info!(
            "{}: TOM {}, TOM2 {}, APOB top {}",
            S::NAME,
            Hex(top_mem),
            Hex(top_mem2.unwrap_or(0)),
            Hex(map.top)
        );
        let mut regions = sysmap::memory_map(S::psp(hw), map.top, map.holes().iter().copied())
            .map_err(|_| "memory map")?;
        // The IOMMU's window in the old HyperTransport range below 1 TiB
        // stays reserved, also when DRAM ends below it.
        if map.top <= sysmap::HT_HOLE_BASE {
            regions
                .push(sysmap::Region {
                    base: sysmap::HT_HOLE_BASE,
                    size: 4 << 30,
                    kind: sysmap::RegionKind::HyperTransport,
                })
                .map_err(|_| "memory map")?;
        }
        // The cache plan makes the DRAM below the first hole above 1 GiB
        // write-back: TSEG goes below it, and the DRAM between it and TOM,
        // which would be uncached, is not handed out.
        let low_top = map.low_top_above(1 << 30).min(top_mem);
        let tseg = memory::place_tseg(
            &regions,
            low_top,
            u64::from(TSEG_SIZE),
            &[S::LAYOUT.early, S::APOB],
        )
        .ok_or("TSEG placement")?;
        // Page zero, the AP bootstrap page, the EBDA page and the legacy
        // area; the APOB, the firmware's DRAM, TSEG and what the cache plan
        // leaves uncached.
        let reservations = [
            Region::new(0, 0x1000),
            Region::new(fstart_arch::x86::mp::AP_BOOTSTRAP_ADDRESS, 0x1000),
            Region::new(0x9_f000, 0x6_1000),
            S::APOB,
            S::LAYOUT.early,
            tseg,
            Region::new(low_top, top_mem - low_top),
        ]
        .map(Reservation::reserved);
        let limits = TopOfMemory {
            tom: top_mem,
            tom2: top_mem2,
        };
        let e820 =
            memory::build(S::NAME, &regions, limits, &reservations).map_err(|_| "memory map")?;

        // The early cache plan: WB DRAM, WP flash.
        let address_bits = fstart_arch::x86::physical_address_bits() as u8;
        // SAFETY: CPUID reported MTRRs; the cache plan rejects CPUs without.
        let mtrrs = unsafe { fstart_arch::x86::mtrr::variable_count() } as usize;
        cache::Plan::new(low_top, address_bits, mtrrs)
            .and_then(|plan| cache::install(msr, &plan))
            .map_err(|_| "MTRR setup")?;

        if board.discrete_tpm {
            // SAFETY: the boot flash below 4 GiB, read only.
            let flash = unsafe {
                core::slice::from_raw_parts(
                    S::LAYOUT.flash.base as *const u8,
                    S::LAYOUT.flash.size as usize,
                )
            };
            crate::tpm::start(
                crate::media::reset_image(flash, S::BIOS_DIRECTORY),
                S::SERVER,
            )?;
            #[cfg(feature = "ab-rw")]
            if let crate::ab::BootSource::Ab(ab) = boot {
                ab.session.measure_tpm(ab.handoff_addr);
            }
        }

        let (ffs, nvram) = match boot {
            #[cfg(feature = "ab-rw")]
            crate::ab::BootSource::Ab(ab) => {
                let (ffs, _) = crate::ab::rw::active_slot_region(ab).ok_or("A/B active slot")?;
                fstart_arch::x86::boot::enable_boot_media_rom_cache();
                crate::ab::rw::mount_ab_ffs(ab, e820.entries(), &S::LAYOUT, ffs)
                    .map_err(|error| error.step())?;
                let nvram = crate::ab::rw::ab_nvram_slice(ab);
                (ffs, nvram)
            }
            crate::ab::BootSource::Reset => {
                let ffs = S::LAYOUT.ffs.ok_or("boot media")?;
                fstart_arch::x86::boot::enable_boot_media_rom_cache();
                crate::media::mount(e820.entries(), &S::LAYOUT, ffs)
                    .map_err(|error| error.step())?;
                let nvram = S::NVRAM.map(|region| {
                    // SAFETY: the SoC reserves this read-only view of boot flash.
                    unsafe {
                        core::slice::from_raw_parts(region.base as *const u8, region.size as usize)
                    }
                });
                (ffs, nvram)
            }
        };
        let mut options = fstart_options::Report::new();
        if nvram.is_some() {
            let mut level = fstart_log::max_level();
            crate::options::resolve(
                nvram,
                &fstart_log::option::KNOBS,
                &mut level,
                &mut options,
                |_| Ok(()),
            );
            // SAFETY: BSP only, before MP.
            unsafe { fstart_log::set_max_level(level) };
        }
        Ok(crate::flow::Mapped {
            top_mem,
            top_mem2,
            apob,
            tseg: tseg.base,
            e820,
            ffs: ffs.base..ffs.end(),
            nvram,
            options,
            flow: (),
        })
    }

    /// The board's handler in TSEG with the FCH as the SMI owner, then the
    /// PSP's SMM info.
    #[cfg(all(feature = "stage-runtime", target_os = "none"))]
    fn install_smm(
        ctx: &Ctx<'_, S>,
        state: &mut S::State,
        mp: &fstart_arch::x86::mp::MpHandle,
        (): &(),
    ) -> Result<(), &'static str> {
        let smi = crate::smm::Smi {
            fch: &ctx.hw.fch,
            config: crate::smm::SmmConfig {
                fch: S::smi(ctx, state),
                ecam_base: S::pci_segment(ctx.hw).ecam_base,
                bmc: ctx.board.bmc_sx_notify,
                soc: (),
            },
            sources: |_, _| {},
        };
        let tseg = crate::tseg::install(S::NAME, mp, &smi, ctx.memory.tseg, TSEG_SIZE)?;
        S::smm_installed(ctx, state, &tseg)
    }

    fn acpi_devices(
        config: &S::Config,
        state: &S::State,
    ) -> Result<(Devices, alloc::vec::Vec<u8>), &'static str> {
        <S as DieSoc>::acpi_devices(config, state)
    }

    fn init_display(
        silicon: &mut Silicon<S>,
        ctx: &Ctx<'_, S>,
        pci: &fstart_pci::PciEcam,
    ) -> Result<(), &'static str> {
        <S as DieSoc>::init_display(silicon, ctx, pci)
    }

    /// A host bridge per die from the root bridges `pci` was built from,
    /// with what the display and the SoC's controllers contributed.
    #[cfg(all(feature = "stage-runtime", target_os = "none"))]
    fn tables(
        ctx: &Ctx<'_, S>,
        silicon: &mut Silicon<S>,
        pci: &fstart_pci::PciEcam,
        (): &(),
        identity: &crate::acpi::SmbiosIdentity<'_>,
        board: crate::acpi::Board,
    ) -> Tables {
        let ioapics: [u32; MAX_DIES] =
            core::array::from_fn(|die| S::ioapic(&silicon.state, die as u8));
        let rsdp = acpi::install::<S>(ctx, pci.roots(), &ioapics, silicon, &board);
        let smbios = smbios::install::<S>(identity, ctx, &silicon.cpus, pci);
        Tables {
            rsdp,
            smbios,
            s5: fstart_core::description::AcpiSleepControl::new(
                S::ACPI.ports.control,
                crate::acpi::S5_SLEEP_TYPE,
            ),
        }
    }

    #[cfg(all(feature = "stage-runtime", target_os = "none"))]
    fn map_payload_ram(
        e820: &fstart_core::services::memory_detect::E820State,
        pci: &fstart_pci::PciEcam,
    ) -> Result<(), fstart_core::services::ServiceError> {
        boot::map_ram(e820, pci)
    }

    #[cfg(all(
        feature = "stage-runtime",
        target_os = "none",
        feature = "payload-uefi-basic"
    ))]
    fn peripherals(ctx: &Ctx<'_, S>, config: &S::Config) -> Peripherals {
        <S as DieSoc>::peripherals(ctx, config)
    }

    #[cfg(all(feature = "stage-runtime", target_os = "none"))]
    #[cfg_attr(not(feature = "payload-uefi"), allow(unused_mut))]
    fn launch(
        mut handoff: fstart_payload::Handoff<'_>,
        _ctx: &Ctx<'_, S>,
        _state: &S::State,
        (): &(),
        _options: &fstart_options::Report,
        boot: &crate::ab::BootSource,
    ) -> ! {
        #[cfg(feature = "ab-rw")]
        if let crate::ab::BootSource::Ab(ab) = boot {
            crate::ab::rw::launch_ab(ab, handoff, &_ctx.hw.fch, _ctx.clock, _ctx.board, _options)
        }
        #[cfg(not(feature = "ab-rw"))]
        let _ = boot;
        #[cfg(feature = "payload-uefi")]
        if let (Some(nvram), Some(ffs)) = (S::NVRAM, S::LAYOUT.ffs) {
            use fstart_driver_amd::fch::{FchHw, SPI_BASE, lpc, spi::flash::Extent};
            use fstart_driver_amd::window::Window;
            use tock_registers::interfaces::Readable;
            let base = _ctx
                .hw
                .fch
                .lpc()
                .at(lpc::SPI_BASE_ADDRESS)
                .read(lpc::SpiBase::BASE);
            handoff.settings = Some(crate::options::settings(_options));
            if base == SPI_BASE >> 8 {
                let flash_base = S::LAYOUT.flash.base;
                let extent = Extent {
                    offset: (nvram.base - flash_base) as u32,
                    size: nvram.size as u32,
                };
                static mut STORAGE: Option<crate::options::FlashStorage> = None;
                // SAFETY: BSP only. It now hands exclusive ownership of SPI100
                // to CrabEFI, from DRAM, and writes only the reserved extent.
                // The command engine must match the ROM view of the FFS.
                let storage = unsafe {
                    let probe = core::slice::from_raw_parts(ffs.base as *const u8, 64);
                    let storage = &mut *core::ptr::addr_of_mut!(STORAGE);
                    *storage = crate::options::storage(
                        _ctx.clock,
                        extent,
                        (ffs.base - flash_base) as u32,
                        probe,
                    );
                    storage
                };
                handoff.variable_storage = storage
                    .as_mut()
                    .map(|s| s as &mut dyn fstart_payload::crabefi::StorageBackend);
                if handoff.variable_storage.is_some()
                    && let Some(deferred) = S::DEFERRED_BUFFER
                {
                    handoff.deferred_buffer =
                        Some(fstart_payload::Range::new(deferred.base, deferred.size));
                }
            } else {
                fstart_log::warn!(
                    "options: SPI100 not decoded at its fixed base, settings are volatile"
                );
            }
        }
        fstart_payload::boot(handoff, ())
    }
}

/// The DRAM ranges of the dies, the domain being the die.
pub type DieMemory = heapless::Vec<fstart_acpi::numa::MemoryAffinity, 48>;
