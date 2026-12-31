// SPDX-License-Identifier: MIT OR Apache-2.0
pub mod acpi;
#[cfg(all(feature = "bundle", target_os = "none"))]
pub mod boot;
#[cfg(feature = "host")]
pub mod host;
pub mod smbios;

#[cfg(all(feature = "bundle", target_os = "none", feature = "payload-uefi-basic"))]
pub use crate::flow::Peripherals;
#[cfg(all(feature = "bundle", target_os = "none"))]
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

pub const MAX_DIES: usize = 8;

pub const TSEG_SIZE: u32 = 8 << 20;

pub(crate) const LOW_TOP_FLOOR: u64 = 1 << 30;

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

pub trait DieSoc: crate::soc::DieInit {
    const LAYOUT: Layout;
    const APOB: Region;
    const NVRAM: Option<Region> = None;
    const DEFERRED_BUFFER: Option<Region> = None;
    const BIOS_DIRECTORY: BiosDirectorySlot;
    const SERVER: bool;
    const SMBIOS: SocSmbios;
    const ACPI: &'static SocAcpi;
    const NBIO_OFFSET: u32 = 0;

    fn ioapic(state: &Self::State, die: u8) -> u32;
    /// # Safety
    /// As [`fstart_driver_amd::nbio::iommu::read`].
    unsafe fn iommu(
        _state: &Self::State,
        die: &Die<Self, GlobalEcam>,
    ) -> Option<fstart_driver_amd::nbio::iommu::Iommu> {
        // SAFETY: the caller's contract.
        unsafe { fstart_driver_amd::nbio::iommu::read(die) }
    }
    fn descriptors(_config: &Self::Config) -> &[&'static [fstart_driver_amd::dxio::Descriptor]] {
        &[]
    }
    fn acpi_devices(
        _config: &Self::Config,
        _state: &Self::State,
    ) -> Result<(Devices, alloc::vec::Vec<u8>), &'static str> {
        Ok((Devices::new(), alloc::vec::Vec::new()))
    }
    fn ivrs_devices(_state: &Self::State) -> alloc::vec::Vec<fstart_acpi::ivrs::DeviceEntry> {
        alloc::vec::Vec::new()
    }
    fn die_memory(_dies: &[Die<Self, GlobalEcam>]) -> Option<DieMemory> {
        None
    }
    fn init_display(
        _silicon: &mut Silicon<Self>,
        _ctx: &Ctx<'_, Self>,
        _pci: &fstart_pci::PciEcam,
    ) -> Result<(), &'static str> {
        Ok(())
    }
    fn cppc(_state: &Self::State) -> &[crate::silicon::Cppc] {
        &[]
    }
    fn tables_installed(_ctx: &Ctx<'_, Self>, _state: &mut Self::State, _rsdp: u64) {}
    #[cfg(all(feature = "bundle", target_os = "none", feature = "payload-uefi-basic"))]
    fn peripherals(_ctx: &Ctx<'_, Self>, _config: &Self::Config) -> Peripherals {
        Peripherals::new()
    }
}

impl<S: DieSoc> crate::flow::Soc for S {
    const TSEG_SIZE: u32 = TSEG_SIZE;
    type Flow = ();

    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn flash(_: &S::Config, _: &crate::board::Facts) -> Result<crate::flow::View, &'static str> {
        crate::flow::View::rom2(S::LAYOUT)
    }

    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn map(
        hw: &mut Hw<S>,
        _: &mut S::Config,
        board: &crate::board::Facts,
        msr: &fstart_arch::x86::cpu::msr::NativeMsr,
        boot: &crate::flow::Boot,
    ) -> Result<crate::flow::Mapped<S>, &'static str> {
        let Dram {
            top_mem,
            top_mem2,
            apob,
            tseg,
            e820,
        } = dram::<S>(hw, msr, S::APOB, S::LAYOUT.early)?;

        if board.discrete_tpm {
            // SAFETY: the boot flash below 4 GiB, read only.
            let flash = unsafe { S::LAYOUT.flash.as_slice() };
            crate::tpm::start(
                crate::media::reset_image(flash, S::BIOS_DIRECTORY),
                S::SERVER,
            )?;
            boot.measure_root();
        }

        fstart_arch::x86::boot::enable_boot_media_rom_cache();
        crate::media::mount(e820.entries(), &S::LAYOUT, boot.ffs())
            .map_err(|error| error.step())?;
        let nvram = S::NVRAM.map(|region| {
            // SAFETY: the SoC reserves this read-only view of boot flash.
            unsafe { region.as_slice() }
        });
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
            nvram,
            options,
            flow: (),
        })
    }

    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn install_smm(
        ctx: &Ctx<'_, S>,
        state: &mut S::State,
        mp: &fstart_arch::x86::mp::MpHandle,
        (): &(),
    ) -> Result<(), &'static str> {
        let smm = S::smm(state)?;
        let smi = crate::smm::Smi {
            fch: &ctx.hw.fch,
            config: crate::smm::SmmConfig {
                fch: S::smi(ctx, state),
                ecam_base: S::pci_segment(ctx.hw).ecam_base,
                bmc: ctx.board.bmc_sx_notify,
                soc: smm,
            },
            sources: |_, _| {},
        };
        let tseg = crate::tseg::install(S::NAME, mp, &smi, ctx.memory.tseg, TSEG_SIZE)?;
        if S::SMM_BASE_LOCK {
            crate::tseg::lock_bases(mp);
        }
        S::smm_installed(ctx, state, &tseg, &smm)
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

    #[cfg(all(feature = "bundle", target_os = "none"))]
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
        if let Some(rsdp) = rsdp {
            S::tables_installed(ctx, &mut silicon.state, rsdp);
        }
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

    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn map_payload_ram(
        e820: &fstart_core::services::memory_detect::E820State,
        pci: &fstart_pci::PciEcam,
    ) -> Result<(), fstart_core::services::ServiceError> {
        boot::map_ram(e820, pci)
    }

    #[cfg(all(feature = "bundle", target_os = "none", feature = "payload-uefi-basic"))]
    fn peripherals(ctx: &Ctx<'_, S>, config: &S::Config) -> Peripherals {
        <S as DieSoc>::peripherals(ctx, config)
    }

    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn prepare_payload(
        _handoff: &mut fstart_payload::Handoff<'_>,
        ctx: &Ctx<'_, S>,
        _state: &S::State,
        (): &(),
        _options: &fstart_options::Report,
    ) -> Option<crate::flow::Writer> {
        use fstart_driver_amd::fch::spi::Sharing;
        #[cfg(feature = "payload-uefi")]
        if let Some(nvram) = S::NVRAM {
            // SAFETY: BSP only, running from DRAM. Settings and the active
            // FFS lie in the same permanent ROM2 mapping.
            let storage = unsafe {
                crate::options::spi_store(
                    &ctx.hw.fch,
                    ctx.clock,
                    Sharing::Exclusive,
                    nvram,
                    ctx.boot.ffs(),
                    S::LAYOUT.flash.base,
                )
            };
            _handoff.attach_uefi_options(
                storage,
                S::DEFERRED_BUFFER.map(Into::into),
                Some((_options, None)),
            );
        }
        // SAFETY: BSP only, from DRAM. The payload serializes SPI100 calls.
        unsafe { ctx.boot.writer(&ctx.hw.fch, ctx.clock, Sharing::Exclusive) }
    }
}

pub type DieMemory = heapless::Vec<fstart_acpi::numa::MemoryAffinity, 48>;

#[cfg(all(feature = "bundle", target_os = "none"))]
pub(crate) struct Dram {
    pub top_mem: u64,
    pub top_mem2: Option<u64>,
    pub apob: Option<fstart_driver_amd::apob::Apob<'static>>,
    pub tseg: Region,
    pub e820: fstart_core::services::memory_detect::E820State,
}

#[cfg(all(feature = "bundle", target_os = "none"))]
pub(crate) fn dram<S: crate::soc::Init>(
    hw: &S::Hw,
    msr: &fstart_arch::x86::cpu::msr::NativeMsr,
    apob_region: Region,
    early: Region,
) -> Result<Dram, &'static str> {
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
    let bytes = unsafe { apob_region.as_slice() };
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
    // TSEG goes below the first hole above 1 GiB, and the DRAM between it
    // and TOM (holes and their gaps) is not handed out.
    let low_top = map.low_top_above(LOW_TOP_FLOOR).min(top_mem);
    let tseg = memory::place_tseg(
        &regions,
        low_top,
        u64::from(TSEG_SIZE),
        &[early, apob_region],
    )
    .ok_or("TSEG placement")?;
    // Page zero, the AP bootstrap page, the EBDA page and the legacy
    // area; the APOB, the firmware's DRAM, TSEG and the DRAM from the
    // first hole to TOM.
    let reservations = [
        Region::new(0, 0x1000),
        Region::new(fstart_arch::x86::mp::AP_BOOTSTRAP_ADDRESS, 0x1000),
        Region::new(0x9_f000, 0x6_1000),
        apob_region,
        early,
        tseg,
        Region::new(low_top, top_mem - low_top),
    ]
    .map(Reservation::reserved);
    let limits = TopOfMemory {
        tom: top_mem,
        tom2: top_mem2,
    };
    let mut e820 =
        memory::build(S::NAME, &regions, limits, &reservations).map_err(|_| "memory map")?;
    // The ECAM window is in the MMIO hole, which the map leaves out. An OS
    // that needs ECAM before it has the ACPI namespace takes the window
    // from the MCFG only if the memory map reserves it.
    let ecam = S::pci_segment(hw);
    e820.add_reserved(ecam.ecam_base, ecam.ecam_size())
        .map_err(|_| "memory map")?;

    // The early cache plan: WB DRAM, WP flash. The holes the PSP keeps
    // for itself below TOM are DRAM, cached like the rest, and needn't be
    // 8-MiB aligned. Only a frame buffer or MMIO below TOM ends write-back
    // early.
    let cache_top = regions
        .iter()
        .filter(|r| matches!(r.kind, sysmap::RegionKind::Uma | sysmap::RegionKind::Mmio))
        .map(|r| r.base)
        .fold(top_mem, u64::min);
    let address_bits = fstart_arch::x86::physical_address_bits() as u8;
    // SAFETY: CPUID reported MTRRs; the cache plan rejects CPUs without.
    let mtrrs = unsafe { fstart_arch::x86::mtrr::variable_count() } as usize;
    cache::Plan::new(cache_top, address_bits, mtrrs)
        .and_then(|plan| cache::install(msr, &plan))
        .map_err(|_| "MTRR setup")?;
    Ok(Dram {
        top_mem,
        top_mem2,
        apob,
        tseg,
        e820,
    })
}
