// SPDX-License-Identifier: MIT OR Apache-2.0

extern crate alloc;

use alloc::vec::Vec;

use fstart_acpi::AmlError;
use fstart_acpi::devices::IpmiKcsAcpi;
use fstart_acpi::ivrs::IommuRegisters;
use fstart_acpi::platform::{PlatformConfig, X86Fadt};
pub use fstart_acpi::smbios::SmbiosIdentity;
use fstart_core::acpi::{AcpiGenericDevice, AcpiSmiConfig};
use fstart_core::description::PciRootInfo;
use fstart_driver_amd::fch::acpimmio::AcpiPorts;

pub mod apei;
#[cfg(all(feature = "host", not(target_os = "none")))]
pub mod baseline;
#[cfg(any(test, all(feature = "bundle", target_os = "none")))]
pub(crate) mod cppc;
pub mod display;
pub mod dsdt;
pub mod fixed;
pub(crate) mod i2c;
pub mod ivrs;
pub mod mobile;
pub mod numa;
pub mod prt;
mod video;

pub use numa::{Domain, MemoryAffinity, Numa};
pub use video::{vfct, video_rom_aml};

pub const S5_SLEEP_TYPE: u8 = 5;

#[derive(Debug, Clone, Copy)]
pub struct SocAcpi {
    pub ports: AcpiPorts,
    pub fadt: X86Fadt,
    pub bridges: &'static [prt::Bridge],
    pub fch_intx_gsi: Option<[u8; 4]>,
    /// NBIO IOAPIC pin for root-bus device 0 INTA (RCEC `00.3` on RS).
    pub root_complex_pin: Option<u8>,
    /// RCEC `(device, function)` on each root bus (RS: `00.3`) for IVRS coverage.
    pub rcec: Option<(u8, u8)>,
    pub wake: Option<Wake>,
    pub xhci: Option<((u8, u8), u32)>,
    pub sleep_states: &'static [(u8, u8)],
    /// SLIT distance between two domains of one socket (32 between sockets).
    pub socket_distance: u8,
}

#[derive(Debug, Clone, Copy)]
pub struct Wake {
    pub gpe: u8,
    pub bridges: &'static [(u8, u8)],
}

/// Slice order is the ACPI processor UID (MADT and `_UID`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cpu {
    pub apic_id: u32,
    pub domain: u32,
    pub aml: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ioapic {
    pub id: u8,
    pub base: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Iommu {
    pub base: u64,
    pub registers: IommuRegisters,
}

impl From<fstart_driver_amd::nbio::iommu::Iommu> for Iommu {
    fn from(iommu: fstart_driver_amd::nbio::iommu::Iommu) -> Self {
        Self {
            base: iommu.base,
            registers: IommuRegisters {
                capability: iommu.capability,
                range: iommu.range,
                misc: iommu.misc,
                control: iommu.control,
                efr: iommu.efr,
                efr2: iommu.efr2,
                counter_config: iommu.counter_config,
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RootBridgeAcpi<'a> {
    pub root: &'a fstart_pci::PciRoot,
    pub fch: bool,
    pub domain: Option<u32>,
    pub ioapic: Option<Ioapic>,
    /// SMN address of `IOAPIC::FEATURES_ENABLE` through this root bus.
    pub ioapic_features: u32,
    pub routes: Option<&'a [prt::Bridge]>,
    pub iommu: Option<Iommu>,
    /// Index of the root bridge whose IOMMU hosts this one (Brh small IOHCs).
    pub iommu_host: Option<usize>,
}

pub use fstart_driver_amd::ccx::power::Power;

#[derive(Debug, Clone, Default)]
pub struct Board {
    pub ipmi: Option<IpmiKcsAcpi>,
    /// `IAPC_BOOT_ARCH` bit 1.
    pub i8042: bool,
    pub lpc_aml: Vec<u8>,
    pub peripheral_io: Vec<(u16, u16)>,
    pub sb_aml: Vec<u8>,
    pub tables: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    pub soc: &'a SocAcpi,
    pub pci: PciRootInfo,
    pub cpus: &'a [Cpu],
    pub fch_ioapic_id: u8,
    /// HPET general capabilities (dword at `0xFED0_0000`).
    pub hpet_block_id: u32,
    pub root_bridges: &'a [RootBridgeAcpi<'a>],
    pub numa: Option<Numa<'a>>,
    pub power: Option<Power<'a>>,
    pub acpi_smi: Option<AcpiSmiConfig>,
    pub bmc_sx_notify: Option<fstart_driver_ipmi::SleepNotify>,
    pub tpm: Option<fstart_acpi::devices::tpm::TpmTisAcpi>,
    pub devices: &'a [AcpiGenericDevice],
    pub ivrs_devices: &'a [fstart_acpi::ivrs::DeviceEntry],
    pub sb_aml: &'a [u8],
    pub sb_osc: Option<&'a [u8]>,
    pub tables: &'a [Vec<u8>],
    pub apei: Option<apei::Apei>,
    pub board: &'a Board,
}

#[derive(Debug, Clone, Copy)]
pub struct Soc<'a> {
    pub soc: &'a SocAcpi,
    pub pci: PciRootInfo,
    pub cpus: &'a [Cpu],
    pub fch_ioapic_id: u8,
    pub root_bridges: &'a [RootBridgeAcpi<'a>],
    pub numa: Option<Numa<'a>>,
    pub cstates: Option<fstart_driver_amd::ccx::power::CstateInfo>,
    pub threads_per_core: u8,
    pub devices: &'a [AcpiGenericDevice],
    pub ivrs_devices: &'a [fstart_acpi::ivrs::DeviceEntry],
    pub sb_aml: &'a [u8],
    pub sb_osc: Option<&'a [u8]>,
    pub tables: &'a [Vec<u8>],
    pub abl: &'a [fstart_driver_amd::apob::event::AblError],
}

#[cfg(all(feature = "bundle", target_os = "none"))]
pub fn install(
    soc: &Soc,
    smi: Option<&fstart_driver_amd::fch::smi::Config>,
    facts: &crate::board::Facts,
    board: &Board,
    storage: &mut [u8],
) -> Result<u64, AmlError> {
    // SAFETY: the HPET general capabilities register, decoded by the FCH;
    // read only.
    let hpet_block_id =
        unsafe { fstart_core::mmio::read32(fstart_driver_amd::fch::HPET as usize as *const u32) };
    // SAFETY: the BSP, reading the architectural P-state MSRs.
    let msr = unsafe { fstart_arch::x86::cpu::msr::NativeMsr::new() };
    let pstates =
        fstart_driver_amd::ccx::power::pstates_for_family(&msr, fstart_arch::x86::family_model().0);
    let apei = Some(apei::Apei {
        mcg_cap: fstart_arch::x86::cpu::msr::MsrAccess::read(
            &msr,
            fstart_arch::x86::cpu::msr::MCG_CAP.index(),
        ),
        threshold: facts.ras.threshold,
        boot_errors: boot_errors(facts.bmc_event, soc.abl),
    });
    let tables = build(&Inputs {
        soc: soc.soc,
        pci: soc.pci,
        cpus: soc.cpus,
        fch_ioapic_id: soc.fch_ioapic_id,
        hpet_block_id,
        root_bridges: soc.root_bridges,
        numa: soc.numa,
        power: Some(Power {
            pstates: &pstates,
            cstates: soc.cstates,
            threads_per_core: soc.threads_per_core,
            c2_latency_us: fstart_driver_amd::ccx::power::c2_latency_us(
                fstart_arch::x86::mp::CpuIdentity::current(),
            ),
            c3_latency_us: fstart_driver_amd::ccx::power::c3_latency_us(
                fstart_arch::x86::mp::CpuIdentity::current(),
            ),
        }),
        acpi_smi: smi.map(|smi| AcpiSmiConfig {
            smi_cmd: smi.command.into(),
            acpi_enable: smi.acpi_enable,
            acpi_disable: smi.acpi_disable,
        }),
        bmc_sx_notify: facts.bmc_sx_notify,
        tpm: crate::tpm::acpi(),
        devices: soc.devices,
        ivrs_devices: soc.ivrs_devices,
        sb_aml: soc.sb_aml,
        sb_osc: soc.sb_osc,
        tables: soc.tables,
        apei,
        board,
    })?;
    let address = storage.as_ptr() as u64;
    let length = tables.assemble_into(storage, address)?;
    fstart_log::info!("acpi: {} bytes at {:#x}", length as u32, address);
    Ok(address)
}

#[cfg(all(feature = "bundle", target_os = "none"))]
const BOOT_EVENTS: u32 = 24;

#[cfg(all(feature = "bundle", target_os = "none"))]
fn boot_errors(
    bmc: Option<crate::board::BmcEvent>,
    abl: &[fstart_driver_amd::apob::event::AblError],
) -> (u64, u32) {
    use crate::smm::ras::{Delivery, Event};
    #[repr(align(16))]
    struct Region([u8; 16 << 10]);
    static mut REGION: Region = Region([0; 16 << 10]);
    let (mut events, mut skipped) = (0u32, 0u32);
    let mut report = |group: &[Event<'_>]| {
        let Some(bmc) = bmc else { return };
        if events + group.len() as u32 > BOOT_EVENTS {
            skipped += group.len() as u32;
            return;
        }
        events += group.len() as u32;
        // SAFETY: the BSP; the P-state MSRs.
        let timer = fstart_driver_amd::ccx::tsc::Tsc::native(&unsafe {
            fstart_arch::x86::cpu::msr::NativeMsr::new()
        });
        if group
            .iter()
            .any(|event| bmc(event, timer) != Delivery::Sent)
        {
            fstart_log::warn!("ras: the BMC did not take it");
        }
    };
    let (records, dropped) = fstart_driver_amd::ccx::mca::BOOT.records();
    for error in records.iter().flat_map(apei::errors) {
        fstart_log::error!(
            "ras: last boot's error: APIC {:#x} bank {} status {:#x} address {:#x} ipid {:#x}",
            error.cpu,
            error.bank,
            error.status,
            error.address,
            error.ipid
        );
        report(&[Event::Mca(&apei::alone(&error))]);
    }
    if dropped != 0 {
        fstart_log::warn!("ras: {} more errors dropped", dropped as u32);
    }
    for (number, error) in abl.iter().enumerate() {
        use fstart_driver_amd::apob::event::AblError;
        match *error {
            AblError::Dimm {
                event,
                socket,
                channel,
                dimm,
                data_a,
                data_b,
            } => fstart_log::error!(
                "ras: the ABL mapped out socket {} channel {} DIMM {} (event {:#x} data {:#x} {:#x})",
                socket,
                channel,
                dimm,
                event,
                data_a,
                data_b
            ),
            AblError::CcdBist { data_a, data_b } => {
                fstart_log::error!(
                    "ras: the ABL's CCD BIST failed: data {:#x} {:#x}",
                    data_a,
                    data_b
                )
            }
            AblError::Pmic {
                event,
                socket,
                channel,
                dimm,
                data_a,
                data_b,
                ..
            } => fstart_log::error!(
                "ras: PMIC error socket {} channel {} DIMM {} (event {:#x} data {:#x} {:#x})",
                socket,
                channel,
                dimm,
                event,
                data_a,
                data_b
            ),
        }
        let mut group: heapless::Vec<Event<'_>, { 1 + crate::smm::ras::ABL_EVENT_PARTS }> =
            heapless::Vec::new();
        let _ = group.push(Event::Abl(error));
        if crate::smm::ras::abl_event(error).is_some() {
            for part in 0..crate::smm::ras::ABL_EVENT_PARTS as u8 {
                let _ = group.push(Event::AblEvent(error, number as u8, part));
            }
        }
        report(&group);
    }
    if skipped != 0 {
        fstart_log::warn!("ras: {} events not sent to the BMC", skipped);
    }
    let (eax, ebx, ecx, edx) = fstart_arch::x86::cpuid(1);
    let brand = fstart_arch::x86::boot::cpuid::brand_string().unwrap_or([0; 48]);
    // SAFETY: BSP only, before the payload; the region is reserved.
    let storage = unsafe { &mut (*core::ptr::addr_of_mut!(REGION)).0 };
    let capacity = storage.len().min(apei::PRINTABLE);
    let (region, omitted) =
        apei::boot_error_region(&records, abl, [eax, ebx, ecx, edx], &brand, capacity);
    if omitted != 0 {
        fstart_log::warn!(
            "ras: {} least severe errors left out of the BERT",
            omitted as u32
        );
    }
    storage[..region.len()].copy_from_slice(&region);
    (storage.as_ptr() as u64, region.len() as u32)
}

pub struct Tables {
    pub platform: PlatformConfig,
    pub dsdt: Vec<u8>,
    pub extra: Vec<Vec<u8>>,
}

impl Tables {
    pub fn assemble_into(&self, bytes: &mut [u8], table_addr: u64) -> Result<usize, AmlError> {
        fstart_acpi::platform::assemble_into(
            bytes,
            table_addr,
            &self.platform,
            &self.dsdt,
            &self.extra,
        )
        .map(|layout| layout.len)
    }
}

pub fn build(inputs: &Inputs) -> Result<Tables, AmlError> {
    if inputs.cpus.is_empty() {
        return Err(AmlError::InvalidOperand);
    }
    let base_seg = inputs.pci.segment;
    let mut max_seg = base_seg;
    for rb in inputs.root_bridges {
        let seg = rb.root.info().segment;
        if seg < base_seg || usize::from(seg - base_seg) >= crate::soc::MAX_PCI_SEGMENTS {
            return Err(AmlError::InvalidOperand);
        }
        max_seg = max_seg.max(seg);
    }
    let mcfg_segments = crate::soc::segments(inputs.pci, max_seg - base_seg + 1);
    let windows = fixed::gsi_windows(inputs.fch_ioapic_id, inputs.root_bridges);
    let dsdt = dsdt::build(inputs, &windows)?;
    let board = inputs.board;
    let extra = core::iter::once(fstart_acpi::build_mcfg(&mcfg_segments))
        .chain(
            inputs
                .numa
                .as_ref()
                .map(|n| numa::tables(inputs.soc, n, inputs.cpus))
                .unwrap_or_default(),
        )
        .chain(ivrs::ivrs(inputs, &windows))
        .chain(board.ipmi.map(|k| k.spmi()))
        .chain(inputs.tables.iter().cloned())
        .chain(inputs.tpm.map(|tpm| tpm.tables()).unwrap_or_default())
        .chain(inputs.apei.as_ref().map(apei::tables).unwrap_or_default())
        // The SMM handlers take no buffers from the OS (SP3's EINJ uses a
        // fixed, validated communication page and follows no input
        // pointers). The system-resource lock audit remains open.
        .chain(inputs.acpi_smi.map(|_| {
            use fstart_acpi::wsmt;
            wsmt::build_wsmt(wsmt::FIXED_COMM_BUFFERS | wsmt::COMM_BUFFER_NESTED_PTR_PROTECTION)
        }))
        .chain(board.tables.iter().cloned())
        .collect();
    Ok(Tables {
        platform: PlatformConfig::X86(fixed::x86_config(inputs, &windows)),
        dsdt,
        extra,
    })
}

#[cfg(test)]
pub(crate) mod tests;
