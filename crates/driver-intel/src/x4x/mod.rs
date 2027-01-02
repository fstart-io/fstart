//! Intel 4 Series northbridges for LGA775 desktops: P43, P45, G41, G43, G45,
//! Q43, Q45 and B43, with DDR2 or DDR3.

mod igd;
mod link;
mod raminit;
mod regs;

use crate::BootPath;
use crate::gmch::uma;
use alloc::vec::Vec;
use fstart_core::memory_info::MemoryInfo;
use fstart_core::mmio::MmioWindow;
use fstart_core::services::memory_detect::{
    E820Entry, E820Kind, E820State, MemoryDetector, build_pc_compatible_e820,
};
use fstart_core::services::{ServiceError, SmBus};
use fstart_pci::ecam::{self, EcamDevice};
use fstart_pci::{PCI_BAR0, PciRootInfo};
use raminit::{Modules, Start, Training};
use tock_registers::interfaces::{Readable, Writeable};
use zerocopy::IntoBytes;

pub use igd::X4xIgdConfig;
use regs::{CLKCFG, CapidHigh, ClkCfg, Deven, Ggc, HostBridge, PM_STATUS, PmStatus};

/// Where the management engine's interface goes until enumeration.
const HECI_BAR: u32 = 0xfed1_0000;

#[derive(Debug, Clone, Copy)]
pub struct IntelX4xConfig {
    pub mchbar: u64,
    pub dmibar: u64,
    pub epbar: u64,
    pub ecam_base: u64,
    /// 64, 128 or 256 buses.
    pub ecam_buses: u16,
    /// The southbridge's root complex registers.
    pub rcba: u64,
    /// Channel A slot 0 and 1, channel B slot 0 and 1. 0 for a slot that is
    /// not there.
    pub spd_addresses: [u8; 4],
    /// The PCI Express graphics slot (01.0).
    pub peg: bool,
    /// The second graphics slot (06.0), which only the P45 has.
    pub peg2: bool,
    /// Integrated graphics, if the board wires a display.
    pub igd: Option<X4xIgdConfig>,
}

impl IntelX4xConfig {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            mchbar: 0xfed1_4000,
            dmibar: 0xfed1_8000,
            epbar: 0xfed1_9000,
            ecam_base: 0xe000_0000,
            ecam_buses: 64,
            rcba: 0xfed1_c000,
            spd_addresses: [0; 4],
            peg: false,
            peg2: false,
            igd: None,
        }
    }
}

impl Default for IntelX4xConfig {
    fn default() -> Self {
        Self::new()
    }
}

pub struct IntelX4x {
    config: &'static IntelX4xConfig,
    options: crate::igd::options::Options,
    /// Where the bootblock loads the next stages.
    bootstrap_windows: Option<crate::generic::ramtest::Windows>,
    memory_info: Option<MemoryInfo>,
    low_dram_end: Option<u64>,
    igd_bars: Option<crate::igd::IgdBars>,
    display: crate::igd::IgdDisplay,
}

impl IntelX4x {
    fn hostbridge(&self) -> &'static HostBridge {
        // SAFETY: pre_console_init enabled ECAM, and 00:00.0 is always there.
        unsafe { EcamDevice::new(0, 0, 0).regs::<HostBridge>() }
    }

    fn mchbar(&self) -> MmioWindow {
        // SAFETY: early_init enabled MCHBAR at this 16 KiB base.
        unsafe { MmioWindow::new(self.config.mchbar as usize, 0x4000) }
    }

    fn enable_ecam(&self) {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        {
            let length = match self.config.ecam_buses {
                256 => 0,
                128 => 1,
                _ => 2,
            };
            // SAFETY: the only legacy config accesses, needed to enable ECAM.
            unsafe {
                fstart_pci::cf8::write32(0, 0, 0, 0x64, 0);
                fstart_pci::cf8::write32(
                    0,
                    0,
                    0,
                    0x60,
                    self.config.ecam_base as u32 | length << 1 | 1,
                );
            }
        }
        ecam::init(self.config.ecam_base as usize);
    }

    /// Tell the chipset that no trusted environment was running.
    ///
    /// It otherwise assumes that memory still holds secrets from before the
    /// reset, and shuts the system down on the first access to it. Reading
    /// the TPM's access register, even without a TPM, clears that up.
    fn release_memory(&self) {
        const TPM_ACCESS: usize = 0xfed4_0000;
        // SAFETY: the chipset decodes the TPM's registers at this address,
        // which the bootblock maps. Reading them has no other effect.
        unsafe { fstart_core::mmio::read32(TPM_ACCESS as *const u32) };
    }

    fn enable_bars(&self) {
        let hb = self.hostbridge();
        for (low, high, base) in [
            (&hb.mchbar_lo, &hb.mchbar_hi, self.config.mchbar),
            (&hb.dmibar_lo, &hb.dmibar_hi, self.config.dmibar),
            (&hb.epbar_lo, &hb.epbar_hi, self.config.epbar),
        ] {
            high.set(0);
            low.set(base as u32 | 1);
        }
        EcamDevice::new(0, 3, 0).write32(PCI_BAR0, HECI_BAR);
        // Memory instead of flash behind 0xc0000-0xfffff.
        let [first, rest @ ..] = &hb.pam;
        first.set(0x30);
        rest.iter().for_each(|pam| pam.set(0x33));
    }

    fn enable_devices(&self) {
        let hb = self.hostbridge();
        let igd = self
            .config
            .igd
            .filter(|_| !hb.capid_high.is_set(CapidHigh::IGD_DISABLED));
        let bit = u32::from;
        hb.deven.write(
            Deven::HOST::SET
                + Deven::PEG.val(bit(self.config.peg))
                + Deven::PEG2.val(bit(self.config.peg2))
                + Deven::IGD.val(bit(igd.is_some()))
                + Deven::IGD_SECONDARY.val(bit(igd.is_some_and(|igd| igd.secondary))),
        );
        hb.ggc.write(match igd {
            Some(_) => {
                let gms = uma::gms_of_mib(self.options.uma_mb).unwrap_or(7);
                // 2 MiB of GTT, and 2 MiB of shadow GTT for VT-d.
                Ggc::GMS.val(gms) + Ggc::GGMS.val(0xb)
            }
            None => Ggc::IVD::SET,
        });
    }

    /// End of memory below 4 GiB, graphics memory included.
    fn low_memory_end(&self) -> u32 {
        u32::from(self.hostbridge().tolud.get() & 0xfff0) << 16
    }

    fn total_memory(&self) -> u64 {
        u64::from(self.hostbridge().tom.get() & 0x1ff) << 26
    }

    /// Usable memory below 4 GiB, and the end of memory above it.
    fn memory_map(&self) -> Result<(u32, u64), ServiceError> {
        let hb = self.hostbridge();
        let usable = hb.tsegmb.get();
        let low_end = self.low_memory_end();
        let (graphics, gtt) = raminit::graphics_memory(hb)?;
        let tseg = crate::gmch::tseg_size_bytes(hb.esmramc.get())
            .filter(|size| *size != 0)
            .ok_or(ServiceError::NotInitialized)?;
        if low_end
            .checked_sub((graphics + gtt) << 20)
            .and_then(|end| end.checked_sub(tseg))
            != Some(usable)
            || u64::from(low_end) > self.total_memory()
        {
            return Err(ServiceError::NotInitialized);
        }
        Ok((usable, u64::from(hb.touud.get()) << 20))
    }

    /// Bring up the memory, and test it unless it still holds a suspended OS.
    fn start_memory(
        &mut self,
        smbus: &mut dyn SmBus,
        boot_path: BootPath,
        cached: Option<&[u8]>,
    ) -> Result<Training, ServiceError> {
        /// LPC GEN_PMCON_2 bit 7, which survives all resets.
        const IN_PROGRESS: u8 = 1 << 7;
        const GEN_PMCON_2: u16 = 0xa2;
        let hb = self.hostbridge();
        hb.scratchpad[3].set(0xff);
        let lpc = EcamDevice::new(0, 0x1f, 0);
        let interrupted = lpc.read8(GEN_PMCON_2) & IN_PROGRESS != 0;
        if interrupted {
            // What it used is not to be trusted, so train.
            fstart_log::warn!("x4x: the last memory setup did not finish");
        }
        let modules = Modules::read(smbus, &self.config.spd_addresses)?;
        let kept = cached
            .filter(|_| !interrupted)
            .and_then(|bytes| Training::of(&modules, bytes));
        let start = match (boot_path, &kept) {
            (path, Some(training)) => Start::Replay(training, path),
            (BootPath::Normal, None) => Start::Train,
            (BootPath::WarmReset, None) => {
                fstart_log::info!("x4x: memory needs a power cycle to train");
                power_cycle(hb);
            }
            (BootPath::S3Resume, None) => {
                fstart_log::error!("x4x: no training to resume the memory with");
                return Err(ServiceError::HardwareError);
            }
        };
        lpc.or8(GEN_PMCON_2, IN_PROGRESS);
        let addresses = &self.config.spd_addresses;
        let (training, info) = raminit::run(self.mchbar(), hb, &modules, addresses, start)?;
        if boot_path != BootPath::S3Resume {
            let windows = (self.bootstrap_windows).ok_or(ServiceError::NotInitialized)?;
            let (usable, _) = self.memory_map()?;
            if let Err(error) = crate::generic::ramtest::sample(usable, windows) {
                if kept.is_none() {
                    return Err(error);
                }
                // The next boot finds this one unfinished, and trains.
                power_cycle(hb);
            }
        }
        lpc.and8(GEN_PMCON_2, !IN_PROGRESS);
        hb.init_done.set(hb.init_done.get() | 1);
        self.memory_info = Some(info);
        Ok(training)
    }
}

/// Reset, and lose what the memory controller and the memory hold.
fn power_cycle(hb: &HostBridge) -> ! {
    // Undocumented: the chip wants this bit to rise before the reset.
    hb.reset_control.set(hb.reset_control.get() & !(1 << 2));
    hb.reset_control.set(hb.reset_control.get() | 1 << 2);
    fstart_arch::x86::boot::full_reset()
}

impl crate::IntelNorthbridgeDriver for IntelX4x {
    type Config = IntelX4xConfig;
    const ACPI_PCI_ROOT_NAME: &'static str = "PCI0";
    const ACPI_IGD_NAME: &'static str = "GFX0";

    type Options = crate::igd::options::Options;
    const KNOBS: &'static [fstart_options::Knob<Self::Options>] =
        &[crate::igd::options::uma(uma::SIZES)];

    fn board_options(config: &Self::Config) -> Self::Options {
        crate::igd::options::Options::new(config.igd.is_some(), 64)
    }

    fn options(&self) -> Self::Options {
        self.options
    }

    fn set_options(&mut self, options: Self::Options) {
        self.options = options;
    }

    fn new_from_config(config: &'static Self::Config) -> Result<Self, ServiceError> {
        let ecam_size = u64::from(config.ecam_buses) << 20;
        let bars = [config.mchbar, config.dmibar, config.epbar, config.rcba];
        if !matches!(config.ecam_buses, 64 | 128 | 256)
            || !config.ecam_base.is_multiple_of(ecam_size)
            || config.ecam_base == 0
            || config.ecam_base + ecam_size > 1 << 32
            || bars
                .iter()
                .any(|bar| *bar == 0 || *bar > u32::MAX.into() || !bar.is_multiple_of(0x1000))
        {
            return Err(ServiceError::InvalidParam);
        }
        Ok(Self {
            config,
            options: Self::board_options(config),
            bootstrap_windows: None,
            memory_info: None,
            low_dram_end: None,
            igd_bars: None,
            display: crate::igd::IgdDisplay::new(),
        })
    }

    fn config(&self) -> &'static Self::Config {
        self.config
    }

    fn pci_root(&self) -> Result<fstart_pci::PciRoot, fstart_pci::PciEcamError> {
        use fstart_pci::PciRole::Own;
        let config = self.config;
        #[cfg(target_os = "none")]
        let high_end = self.memory_map().map_or(1 << 32, |(_, high_end)| high_end);
        #[cfg(not(target_os = "none"))]
        let high_end = 1u64 << 32;
        // Core 2 desktop CPUs have 36 address bits.
        let above_4g = Some((high_end.max(1 << 32), 1 << 36));
        let chipset = [
            Own.mmio(config.ecam_base, u64::from(config.ecam_buses) << 20),
            Own.mmio(config.rcba, 0x4000),
            Own.mmio(config.mchbar, 0x4000),
            Own.mmio(config.dmibar, 0x1000),
            Own.mmio(config.epbar, 0x1000),
            Own.mmio(0xfed2_0000, 0x2_0000),
            Own.mmio(0xfed4_5000, 0x4_b000),
        ];
        fstart_pci::PciRoot::new(
            PciRootInfo {
                segment: 0,
                ecam_base: config.ecam_base,
                bus_start: 0,
                bus_end: (config.ecam_buses - 1) as u8,
            },
            crate::host_bridge::forwarded(self.low_dram_end, above_4g)
                .into_iter()
                .chain(chipset),
        )
    }

    fn pre_console_init(&mut self) -> Result<(), ServiceError> {
        self.enable_ecam();
        Ok(())
    }
}

impl IntelX4x {
    pub fn early_init(&mut self) {
        self.release_memory();
        self.enable_ecam();
        self.enable_bars();
        self.enable_devices();
    }

    pub fn ramstage_early_init(&mut self) {
        self.enable_ecam();
        self.enable_bars();
    }

    pub fn detect_warm_reset(&self) -> bool {
        self.mchbar().reg(PM_STATUS).is_set(PmStatus::WARM_RESET)
    }

    pub fn set_bootstrap_windows(
        &mut self,
        postcar: core::ops::Range<u64>,
        mainstage: core::ops::Range<u64>,
    ) -> Result<(), ServiceError> {
        self.bootstrap_windows = Some(crate::generic::ramtest::windows([postcar, mainstage])?);
        Ok(())
    }

    pub fn memory_info(&self) -> Option<MemoryInfo> {
        self.memory_info
    }

    pub fn training_identity(&self) -> Option<[u8; 32]> {
        // Only what no boot changes: the bootblock and the ramstage both ask.
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        {
            let hb = self.hostbridge();
            Some(crate::generic::training::identity(
                b"x4x-raminit-v1",
                &self.config.spd_addresses,
                hb.deven.is_set(Deven::IGD).into(),
                self.mchbar().reg(CLKCFG).read(ClkCfg::FSB) as u8,
                crate::generic::training::HardwareIdentity {
                    vendor_id: hb.vendor_id.get(),
                    device_id: hb.device_id.get(),
                    revision_id: hb.revision_id.get(),
                    capabilities: [hb.capid_high.get(), hb.capid_top.get()],
                    cpu_signature: fstart_arch::x86::cpuid(1).0,
                },
            ))
        }
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        None
    }

    pub fn resume_graphics(&mut self, opregion: Option<u32>) {
        self.igd_init();
        if self.igd_bars.is_some() {
            crate::igd::restore_opregion(&self.igd(), opregion);
        }
    }

    pub fn bootstrap_ram_end(&self) -> Result<u64, ServiceError> {
        self.memory_map().map(|(usable, _)| usable.into())
    }

    pub fn early_post_dram_init(&mut self) -> Result<(), ServiceError> {
        self.start_links()
    }

    pub fn finish_early_post_dram_init(&mut self) -> Result<(), ServiceError> {
        self.finish_links()
    }

    pub fn init_graphics(&mut self) -> Result<(), ServiceError> {
        self.memory_map()?;
        self.igd_init();
        Ok(())
    }

    pub fn bound_pci_memory(&mut self, state: &E820State) {
        self.low_dram_end = crate::host_bridge::low_dram_end(state);
    }

    pub fn init_display(&mut self, opregion: crate::igd::OpRegionMemory<'_>) {
        self.igd_publish_and_modeset(opregion);
    }

    pub fn framebuffer_info(&self) -> Option<fstart_core::services::FramebufferInfo> {
        self.display.framebuffer_info()
    }
}

impl fstart_core::services::MemoryInit for IntelX4x {
    type Input<'a> = crate::SpdTraining<'a>;
    type Output = Option<usize>;

    fn bring_up(
        &mut self,
        crate::SpdTraining {
            smbus,
            boot_path,
            cached,
            capture,
        }: crate::SpdTraining<'_>,
    ) -> Result<Option<usize>, ServiceError> {
        let training = self.start_memory(smbus, boot_path, cached)?;
        if boot_path == BootPath::S3Resume || capture.is_empty() {
            return Ok(None);
        }
        let bytes = training.as_bytes();
        capture
            .get_mut(..bytes.len())
            .ok_or(ServiceError::InvalidParam)?
            .copy_from_slice(bytes);
        Ok(Some(bytes.len()))
    }
}

impl MemoryDetector for IntelX4x {
    fn detect_memory(&self, entries: &mut [E820Entry]) -> Result<usize, ServiceError> {
        let (usable, high_end) = self.memory_map()?;
        let count = build_pc_compatible_e820(entries, usable, high_end, self.low_memory_end())?;
        fstart_arch::x86::mtrr::set_ram_wb_ranges_from(
            entries[..count]
                .iter()
                .filter(|entry| entry.kind == E820Kind::Ram as u32)
                .map(|entry| (entry.addr, entry.size)),
        )?;
        Ok(count)
    }

    fn total_ram_bytes(&self) -> Result<u64, ServiceError> {
        self.memory_map().map(|_| self.total_memory())
    }
}

impl fstart_arch::x86::cpu::intel::smm::SmramControl for IntelX4x {
    fn tseg(&self) -> Option<(u64, u32)> {
        let (base, _) = self.memory_map().ok()?;
        let size = crate::gmch::tseg_size_bytes(self.hostbridge().esmramc.get())?;
        Some((base.into(), size))
    }

    fn smram_open(&self) -> bool {
        let smram = &self.hostbridge().smram;
        smram.set(crate::gmch::smram::open());
        crate::gmch::smram::is_open(smram.get())
    }

    fn smram_close(&self) {
        self.hostbridge().smram.set(crate::gmch::smram::closed());
    }

    fn smram_lock(&self) -> bool {
        let smram = &self.hostbridge().smram;
        smram.set(crate::gmch::smram::locked());
        crate::gmch::smram::is_locked(smram.get()) && self.tseg().is_some()
    }
}

impl fstart_acpi::device::AcpiDevice for IntelX4x {
    type Config = IntelX4xConfig;

    fn dsdt_aml(&self, config: &Self::Config) -> Vec<u8> {
        use crate::IntelNorthbridgeDriver;
        use crate::namespace::pci_root;
        use fstart_acpi::aml_linker::scope_vec;
        use fstart_acpi_macros::acpi_dsl;

        let mut aml: Vec<u8> = acpi_dsl! {
            Device(#{const name Self::ACPI_PCI_ROOT_NAME}) {
                Name("_HID", EisaId("PNP0A08"));
                Name("_CID", EisaId("PNP0A03"));
                Name("_SEG", 0u32);
                Name("_BBN", 0u32);
                Name("_UID", 0u32);
                Device("MCHC") { Name("_ADR", 0u32); }
                Method("_OSC", 4, NotSerialized) {
                    If (Arg0 == ToUUID("33DB4D5B-1FF7-401C-9657-7441C03DD766")) {
                        Return(Arg3);
                    }
                    CreateDwordField(Arg3, 0u32, "CDW1");
                    CDW1 = CDW1 | 4u32;
                    Return(Arg3);
                }
            }
        }
        .into();
        let mut functions = Vec::new();
        if config.peg {
            functions.extend(crate::gmch::acpi::peg_node());
        }
        if let Some(bars) = self.igd_bars {
            functions.extend(crate::igd::gfx0_acpi_node::<Self>(bars.gtt_mmio));
        }
        if !functions.is_empty() {
            let root = const { pci_root::<Self>() };
            aml.extend(scope_vec(root.as_str(), &functions).expect("X4x PCI0 scope"));
        }
        #[cfg(target_os = "none")]
        let cpus = usize::from(fstart_arch::x86::mp::online_cpus());
        #[cfg(not(target_os = "none"))]
        let cpus = Self::HOST_CPUS;
        let cpus = crate::cpu::core2_aml::desktop_cpu_devices_aml(cpus);
        aml.extend(scope_vec("\\", &cpus).expect("X4x CPU scope"));
        aml
    }

    fn extra_tables(&self, config: &Self::Config) -> Vec<Vec<u8>> {
        alloc::vec![crate::gmch::acpi::mcfg(PciRootInfo {
            segment: 0,
            ecam_base: config.ecam_base,
            bus_start: 0,
            bus_end: (config.ecam_buses - 1) as u8,
        })]
    }
}

#[cfg(not(target_os = "none"))]
impl IntelX4x {
    /// CPUs in the tables that host builds render.
    pub const HOST_CPUS: usize = 2;

    pub fn set_host_igd_bars(&mut self, bars: crate::igd::IgdBars) {
        self.igd_bars = self.config.igd.map(|_| bars);
    }
}
