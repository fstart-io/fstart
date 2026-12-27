//! Intel table collection shared by ramstage and the host ACPI check.

#[cfg(any(feature = "bundle", all(feature = "host", not(target_os = "none"))))]
extern crate alloc;

#[cfg(any(feature = "bundle", all(feature = "host", not(target_os = "none"))))]
use alloc::vec::Vec;
#[cfg(any(feature = "bundle", all(feature = "host", not(target_os = "none"))))]
use fstart_acpi::AmlError;
use fstart_acpi::device::AcpiDevice;
#[cfg(any(feature = "bundle", all(feature = "host", not(target_os = "none"))))]
use fstart_driver_intel::{IntelNorthbridgeDriver, namespace};

/// Board ACPI contribution consumed by the host baseline check.
///
/// Boards implement this directly, reusing their existing `mainboard::Acpi`
/// device without enabling any host-only features.
pub trait BoardAcpi: crate::IntelBoardFacts {
    type Acpi: AcpiDevice<Config = ()>;
    fn acpi_baseline() -> Self::Acpi;
}

#[cfg(any(feature = "bundle", all(feature = "host", not(target_os = "none"))))]
pub(crate) struct Tables {
    pub dsdt: Vec<u8>,
    pub extra: Vec<Vec<u8>>,
}

#[cfg(any(feature = "bundle", all(feature = "host", not(target_os = "none"))))]
pub(crate) fn collect<NB, SB>(
    north: &NB,
    south: &SB,
    roots: &[fstart_pci::PciRoot],
    board: &impl AcpiDevice<Config = ()>,
    video: &[u8],
) -> Result<Tables, AmlError>
where
    NB: IntelNorthbridgeDriver + AcpiDevice<Config = <NB as IntelNorthbridgeDriver>::Config>,
    SB: namespace::SouthbridgeAcpi,
{
    let mut dsdt = north.dsdt_aml(north.config());
    dsdt.extend(namespace::pci_root_resources::<NB>(roots)?);
    dsdt.extend(south.dsdt_aml(south.config(), &const { namespace::pci_root::<NB>() }));
    dsdt.extend(board.dsdt_aml(&()));
    dsdt.extend_from_slice(video);
    let mut extra = north.extra_tables(north.config());
    extra.extend(south.extra_tables(south.config()));
    extra.extend(board.extra_tables(&()));
    Ok(Tables { dsdt, extra })
}

#[cfg(all(feature = "host", not(target_os = "none")))]
mod host_baseline {
    use super::*;
    use crate::facts::BoardFacts;
    use alloc::{format, string::String};
    use fstart_acpi::AcpiPath;
    use fstart_acpi::platform::{PlatformConfig, X86PlatformProvider};
    use fstart_core::services::memory_detect::{E820Entry, E820Kind, E820State};
    use fstart_driver_intel::{IntelSouthbridgeDriver, igd::IgdBars};
    use fstart_image_build::acpi::{
        AcpiBaseline, AcpiOutcome, AddressRange, AddressSpace, ResourceModel,
    };
    use fstart_pci::{PciFixedBar, PciFixedBarType, PciFixedBars};

    const SYNTHETIC_IGD_BARS: IgdBars = IgdBars {
        gtt_mmio: 0xf400_0000,
        gmadr: 0xd000_0000,
        gtt_pte: None,
    };

    /// 2 GiB of RAM: what a northbridge that bounds its PCI memory by the
    /// detected memory map gets in place of one.
    fn synthetic_memory() -> E820State {
        const TOP: u64 = 0x8000_0000;
        let mut state = E820State::new();
        state.entries_mut()[0] = E820Entry::new(0, TOP, E820Kind::Ram);
        state
            .set_detected(1, TOP)
            .expect("one entry fits the memory map");
        state
    }

    /// Chipset-level host ACPI baseline builder, implemented once per Intel
    /// chipset pairing so boards never duplicate platform fixture wiring.
    pub trait HostAcpiChipset: crate::IntelPlatform {
        fn assemble_baseline(
            config: &'static Self::Config,
            facts: BoardFacts,
            board: &impl AcpiDevice<Config = ()>,
            base: u64,
        ) -> Result<AcpiBaseline, String>;
    }

    /// `fixed_bars` are the southbridge's.
    fn assemble_chipset<NB, SB>(
        north: &NB,
        south: &SB,
        fixed_bars: &PciFixedBars,
        cpus: u32,
        board: &impl AcpiDevice<Config = ()>,
        base: u64,
    ) -> Result<AcpiBaseline, String>
    where
        NB: IntelNorthbridgeDriver + AcpiDevice<Config = <NB as IntelNorthbridgeDriver>::Config>,
        SB: namespace::SouthbridgeAcpi + X86PlatformProvider,
    {
        let pci = crate::pci::allocator(north, south, fixed_bars)
            .map_err(|e| format!("Intel PCI allocator: {e:?}"))?;
        let mut platform = south.x86_platform_config(cpus);
        platform.ioapics.extend(north.io_apics());
        let platform = PlatformConfig::X86(platform);
        // Host baseline has no POSTed VBIOS / video ROM AML.
        let tables = collect(north, south, pci.roots(), board, &[])
            .map_err(|e| format!("Intel ACPI collection: {e:?}"))?;
        let mut image = alloc::vec![0; 128 * 1024];
        let layout = fstart_acpi::platform::assemble_into(
            &mut image,
            base,
            &platform,
            &tables.dsdt,
            &tables.extra,
        )
        .map_err(|e| format!("Intel ACPI assembly: {e:?}"))?;
        image.truncate(layout.len);
        let model = || {
            ResourceModel::of(
                &pci,
                const { namespace::pci_root::<NB>() }.as_str(),
                const { AcpiPath::SB.child(namespace::MOTHERBOARD_NAME) }.as_str(),
                fixed_bars.iter().map(bar_range).collect::<Result<_, _>>()?,
                (south.io_blocks().iter())
                    .map(|block| ports(block.base, block.size))
                    .collect::<Result<_, _>>()?,
                (south.lpc_windows().iter())
                    .map(|window| ports(window.base, window.size))
                    .collect::<Result<_, _>>()?,
            )
        };
        // The model describes one root bridge.
        let resources = (pci.roots().len() == 1).then(model).transpose()?;
        Ok(AcpiBaseline {
            scenario: "baseline".into(),
            physical_base: base,
            rsdp: base,
            bytes: image,
            resources,
        })
    }

    fn bar_range(bar: &PciFixedBar) -> Result<AddressRange, String> {
        let space = match bar.kind {
            PciFixedBarType::Io => AddressSpace::Io,
            PciFixedBarType::Memory32 | PciFixedBarType::Memory64 => AddressSpace::Memory,
        };
        AddressRange::new(space, bar.base, bar.size).ok_or_else(|| format!("fixed BAR {bar:?}"))
    }

    fn ports(base: u16, size: u16) -> Result<AddressRange, String> {
        AddressRange::new(AddressSpace::Io, base.into(), size.into())
            .ok_or_else(|| format!("{size:#x} I/O ports at {base:#x}"))
    }

    impl<C: crate::legacy_cpu::LegacyCpu> HostAcpiChipset for crate::i945::I945Ich7<C> {
        fn assemble_baseline(
            config: &'static Self::Config,
            _facts: BoardFacts,
            board: &impl AcpiDevice<Config = ()>,
            base: u64,
        ) -> Result<AcpiBaseline, String> {
            use fstart_driver_intel::{i945::IntelI945, ich7::IntelIch7};
            let mut north = IntelI945::new_from_config(&config.northbridge)
                .map_err(|e| format!("i945 config: {e:?}"))?;
            north.memory_detected(&synthetic_memory());
            let south = IntelIch7::new_from_config(&config.southbridge)
                .map_err(|e| format!("ICH7 config: {e:?}"))?;
            assemble_chipset(&north, &south, &south.fixed_pci_bars(), 2, board, base)
        }
    }

    impl<C: crate::legacy_cpu::LegacyCpu> HostAcpiChipset for crate::gm965::Gm965Ich8<C> {
        fn assemble_baseline(
            config: &'static Self::Config,
            facts: BoardFacts,
            board: &impl AcpiDevice<Config = ()>,
            base: u64,
        ) -> Result<AcpiBaseline, String> {
            use fstart_driver_intel::{gm965::IntelGm965, ich8::IntelIch8};
            let mut north = IntelGm965::new_from_config(&config.northbridge)
                .map_err(|e| format!("GM965 config: {e:?}"))?;
            north.memory_detected(&synthetic_memory());
            north.set_host_igd_bars(Some(SYNTHETIC_IGD_BARS));
            north.set_s3_enabled(facts.memory_cache);
            let south = IntelIch8::new_from_config(&config.southbridge)
                .map_err(|e| format!("ICH8 config: {e:?}"))?;
            assemble_chipset(&north, &south, &south.fixed_pci_bars(), 2, board, base)
        }
    }

    impl<C: crate::legacy_cpu::LegacyCpu> HostAcpiChipset for crate::gm45::Gm45Ich9<C> {
        fn assemble_baseline(
            config: &'static Self::Config,
            facts: BoardFacts,
            board: &impl AcpiDevice<Config = ()>,
            base: u64,
        ) -> Result<AcpiBaseline, String> {
            use fstart_driver_intel::{
                gm45::{Gm45GraphicsPolicy, IntelGm45},
                ich9::IntelIch9,
            };
            let mut north = IntelGm45::new_from_config(&config.northbridge)
                .map_err(|e| format!("GM45 config: {e:?}"))?;
            north.memory_detected(&synthetic_memory());
            let igd = (!matches!(config.northbridge.graphics, Gm45GraphicsPolicy::Discrete))
                .then_some(SYNTHETIC_IGD_BARS);
            north.set_host_acpi_baseline(igd, true);
            let mut south = IntelIch9::new_from_config(&config.southbridge)
                .map_err(|e| format!("ICH9 config: {e:?}"))?;
            south.set_s3_enabled(facts.memory_cache);
            assemble_chipset(
                &north,
                &south,
                &south.fixed_pci_bars(),
                IntelGm45::HOST_CPUS as u32,
                board,
                base,
            )
        }
    }

    impl HostAcpiChipset for crate::ironlake::IronlakeIbexPeak {
        fn assemble_baseline(
            config: &'static Self::Config,
            facts: BoardFacts,
            board: &impl AcpiDevice<Config = ()>,
            base: u64,
        ) -> Result<AcpiBaseline, String> {
            use fstart_driver_intel::{ibexpeak::IntelIbexPeak, ironlake::IntelIronlake};
            let mut north = IntelIronlake::new_from_config(&config.northbridge)
                .map_err(|e| format!("Ironlake config: {e:?}"))?;
            north.set_host_igd_bars(Some(SYNTHETIC_IGD_BARS));
            let mut south = IntelIbexPeak::new_from_config(&config.southbridge)
                .map_err(|e| format!("Ibex Peak config: {e:?}"))?;
            south.set_s3_enabled(facts.memory_cache);
            assemble_chipset(
                &north,
                &south,
                &south.fixed_pci_bars(),
                IntelIronlake::HOST_CPUS as u32,
                board,
                base,
            )
        }
    }

    impl HostAcpiChipset for crate::sandybridge::SandybridgeBd82x6x {
        fn assemble_baseline(
            config: &'static Self::Config,
            facts: BoardFacts,
            board: &impl AcpiDevice<Config = ()>,
            base: u64,
        ) -> Result<AcpiBaseline, String> {
            use fstart_driver_intel::{bd82x6x::IntelBd82x6x, sandybridge::IntelSandybridge};
            let mut north = IntelSandybridge::new_from_config(&config.northbridge)
                .map_err(|e| format!("Sandy Bridge config: {e:?}"))?;
            north.memory_detected(&synthetic_memory());
            let mut south = IntelBd82x6x::new_from_config(&config.southbridge)
                .map_err(|e| format!("BD82x6x config: {e:?}"))?;
            south.set_s3_enabled(facts.memory_cache);
            assemble_chipset(
                &north,
                &south,
                &south.fixed_pci_bars(),
                IntelSandybridge::HOST_CPUS as u32,
                board,
                base,
            )
        }
    }

    impl<C: crate::legacy_cpu::LegacyCpu> HostAcpiChipset for crate::pineview::PineviewIch7<C> {
        fn assemble_baseline(
            config: &'static Self::Config,
            _facts: BoardFacts,
            board: &impl AcpiDevice<Config = ()>,
            base: u64,
        ) -> Result<AcpiBaseline, String> {
            use fstart_driver_intel::{ich7::IntelIch7, pineview::IntelPineview};
            let north = IntelPineview::new_from_config(&config.northbridge)
                .map_err(|e| format!("Pineview config: {e:?}"))?;
            let south = IntelIch7::new_from_config(&config.southbridge)
                .map_err(|e| format!("ICH7 config: {e:?}"))?;
            assemble_chipset(&north, &south, &south.fixed_pci_bars(), 2, board, base)
        }
    }

    impl HostAcpiChipset for crate::baytrail::Baytrail {
        fn assemble_baseline(
            config: &'static Self::Config,
            facts: BoardFacts,
            board: &impl AcpiDevice<Config = ()>,
            base: u64,
        ) -> Result<AcpiBaseline, String> {
            use fstart_driver_intel::baytrail::{BaytrailNorth, BaytrailSouth};
            let north = BaytrailNorth::new_from_config(&config.north)
                .map_err(|e| format!("Bay Trail north: {e:?}"))?;
            let mut south = BaytrailSouth::new_from_config(&config.south)
                .map_err(|e| format!("Bay Trail south: {e:?}"))?;
            south.set_s3_enabled(facts.memory_cache);
            assemble_chipset(
                &north,
                &south,
                &south.fixed_pci_bars(),
                BaytrailNorth::HOST_CPUS as u32,
                board,
                base,
            )
        }
    }

    impl<const LP: bool> HostAcpiChipset for crate::haswell::HaswellLynxPoint<LP> {
        fn assemble_baseline(
            config: &'static Self::Config,
            facts: BoardFacts,
            board: &impl AcpiDevice<Config = ()>,
            base: u64,
        ) -> Result<AcpiBaseline, String> {
            use fstart_driver_intel::{haswell::Haswell, lynxpoint::LynxPoint};
            let north = Haswell::new_from_config(&config.northbridge)
                .map_err(|e| format!("Haswell config: {e:?}"))?;
            let mut south = LynxPoint::new_from_config(&config.southbridge)
                .map_err(|e| format!("Lynx Point config: {e:?}"))?;
            south.set_host_acpi_baseline();
            south.set_s3_enabled(facts.memory_cache);
            assemble_chipset(&north, &south, &south.fixed_pci_bars(), 1, board, base)
        }
    }

    impl HostAcpiChipset for crate::skylake::SkylakeSunrisePoint {
        fn assemble_baseline(
            config: &'static Self::Config,
            _facts: BoardFacts,
            board: &impl AcpiDevice<Config = ()>,
            base: u64,
        ) -> Result<AcpiBaseline, String> {
            use fstart_driver_intel::{
                skylake::driver::IntelSkylake, sunrise_point::driver::IntelSunrisePoint,
            };
            let mut north = IntelSkylake::new_from_config(config.northbridge)
                .map_err(|e| format!("Skylake config: {e:?}"))?;
            north.set_host_acpi_baseline();
            let mut south = IntelSunrisePoint::new_from_config(config.southbridge)
                .map_err(|e| format!("Sunrise Point config: {e:?}"))?;
            south.set_host_acpi_baseline();
            // Which fixed BARs this PCH has is read from its functions, so
            // none of them are in the baseline's model.
            assemble_chipset(
                &north,
                &south,
                &PciFixedBars::new(),
                IntelSkylake::HOST_CPUS as u32,
                board,
                base,
            )
        }
    }

    #[cfg(target_arch = "x86_64")]
    impl HostAcpiChipset for crate::skylake_sp::SkylakeSpLewisburg {
        fn assemble_baseline(
            config: &'static Self::Config,
            _facts: BoardFacts,
            board: &impl AcpiDevice<Config = ()>,
            base: u64,
        ) -> Result<AcpiBaseline, String> {
            use fstart_driver_intel::{lewisburg::Lewisburg, skylake_sp::SkylakeSp};
            let mut north = SkylakeSp::new_from_config(config.northbridge)
                .map_err(|e| format!("Skylake-SP config: {e:?}"))?;
            north.set_host_acpi_baseline();
            let mut south = Lewisburg::new_from_config(config.southbridge)
                .map_err(|e| format!("Lewisburg config: {e:?}"))?;
            south.set_host_acpi_baseline();
            // One thread in each socket. Which fixed BARs the PCH has is read
            // from its functions, so none of them are in the model.
            assemble_chipset(&north, &south, &PciFixedBars::new(), 2, board, base)
        }
    }

    /// What `fbuild check-acpi` gets for a board `B` of a platform.
    pub trait HostAcpiCheck<B>: crate::IntelPlatform {
        fn outcome(base: u64) -> Result<AcpiOutcome, String>;
    }

    impl<P: HostAcpiChipset, B: BoardAcpi<Platform = P>> HostAcpiCheck<B> for P {
        fn outcome(base: u64) -> Result<AcpiOutcome, String> {
            let board = B::acpi_baseline();
            let image = P::assemble_baseline(B::CONFIG, B::FACTS, &board, base)?;
            Ok(AcpiOutcome::Images {
                images: alloc::vec![image],
            })
        }
    }

    #[cfg(target_arch = "x86_64")]
    impl HostAcpiChipset for crate::alderlake_p::AlderLakePPchP {
        fn assemble_baseline(
            config: &'static Self::Config,
            _facts: BoardFacts,
            board: &impl AcpiDevice<Config = ()>,
            base: u64,
        ) -> Result<AcpiBaseline, String> {
            use fstart_driver_intel::{
                IntelNorthbridgeDriver, IntelSouthbridgeDriver,
                alderlake::{AlderLake, FSP_REVISION_P},
                alderlake_pch::{AlderLakePch, PCR_BASE_P},
            };
            let mut north = AlderLake::<FSP_REVISION_P>::new_from_config(config.northbridge)
                .map_err(|e| format!("AlderLake config: {e:?}"))?;
            north.set_host_acpi_baseline();
            let mut south = AlderLakePch::<PCR_BASE_P>::new_from_config(config.southbridge)
                .map_err(|e| format!("AlderLakePch config: {e:?}"))?;
            south.set_host_acpi_baseline();
            assemble_chipset(&north, &south, &PciFixedBars::new(), 1, board, base)
        }
    }

    #[cfg(target_arch = "x86_64")]
    impl HostAcpiChipset for crate::alderlake_p::RaptorLakeSPchS {
        fn assemble_baseline(
            config: &'static Self::Config,
            _facts: BoardFacts,
            board: &impl AcpiDevice<Config = ()>,
            base: u64,
        ) -> Result<AcpiBaseline, String> {
            use fstart_driver_intel::{
                IntelNorthbridgeDriver, IntelSouthbridgeDriver,
                alderlake::{AlderLake, FSP_REVISION_S},
                alderlake_pch::{AlderLakePch, PCR_BASE_S},
            };
            let mut north = AlderLake::<FSP_REVISION_S>::new_from_config(config.northbridge)
                .map_err(|e| format!("AlderLake config: {e:?}"))?;
            north.set_host_acpi_baseline();
            let mut south = AlderLakePch::<PCR_BASE_S>::new_from_config(config.southbridge)
                .map_err(|e| format!("AlderLakePch config: {e:?}"))?;
            south.set_host_acpi_baseline();
            assemble_chipset(&north, &south, &PciFixedBars::new(), 1, board, base)
        }
    }
}

#[cfg(all(feature = "host", not(target_os = "none")))]
pub use host_baseline::{HostAcpiCheck, HostAcpiChipset};
