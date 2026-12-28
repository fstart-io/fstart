// SPDX-License-Identifier: MIT OR Apache-2.0
//! Alder Lake-P / Raptor Lake-P / Raptor Lake-S: the processor side of an
//! Intel 12th/13th Gen client platform using the 32-bit FSP.

mod acpi;
mod smram;
#[rustfmt::skip]
#[expect(
    dead_code,
    reason = "generated for every field, not only those used"
)]
mod upd;

use crate::{
    BootPath, IntelNorthbridgeDriver, generic::spd::read_spd5118, southbridge::smbus::I801SmBus,
};
use fstart_core::{
    mmio::{BarReg, MmioWindow},
    services::{
        ServiceError,
        memory_detect::{E820Entry, E820Kind, MemoryDetector},
    },
};
#[cfg(target_os = "none")]
use fstart_fsp::ppi;
use fstart_fsp::{
    Component, api,
    hob::{Guid, Hob, HobList, ResourceKind},
    memmap::{self, Range, RangeVec},
};
use fstart_pci::{
    PciEcamError, PciResource, PciRole, PciRoot, PciRootInfo, PciWindow,
    ecam::{self, EcamDevice},
};
use tock_registers::{
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields,
};
use upd::fspm::{
    FspmUpd, FspmUpdGpioOverride, FspmUpdMemorySpdDataLen, FspmUpdPcdDebugInterfaceFlags,
    FspmUpdPcdIsaSerialUartBase, FspmUpdPcdSerialDebugBaudRate, FspmUpdSaGv,
    FspmUpdSerialIoUartDebugControllerNumber, FspmUpdSerialIoUartDebugMode, FspmUpdTsegSize,
    FspmUpdUserBd, FspmUpdVtdDisable,
};
use upd::fsps::{FspsUpd, FspsUpdEndOfPostMessage, FspsUpdSkipMpInit};

/// Native enhanced-NEM cache-as-RAM window (1 MiB, naturally aligned power of
/// two). Verified on `riddler` (`intel-rpls-rvp`); `bentley` (`intel-adlrvp-p`)
/// remains unverified due to silent host UART0.
pub const CAR_BASE: u32 = 0xfef0_0000;
pub const CAR_SIZE: u32 = 0x10_0000;
/// Temporary RAM / HOB buffer passed to FSP-M (160 KiB, matching FSP-M's
/// default `StackSize`). On FSP 2.3 (`FSP_USES_CB_STACK`), FSP-M runs directly
/// on the bootblock stack rather than this region.
pub const FSP_M_HEAP_SIZE: usize = 0x02_8000;

/// Expected FSP image revision for an [`AlderLake`] pairing.
pub trait FspRevision: 'static {
    const REVISION: u32;
}

/// FSP image revision for `RaptorLakeFspBinPkg/Client/RaptorLakeP/Fsp.fd`.
pub const FSP_REVISION_P: u32 = 0x0c01_c850;
/// FSP image revision for `RaptorLakeFspBinPkg/Client/RaptorLakeS/Fsp.fd`.
pub const FSP_REVISION_S: u32 = 0x0c00_c850;

/// Type-level marker for [`FSP_REVISION_P`].
pub enum RevP {}
impl FspRevision for RevP {
    const REVISION: u32 = FSP_REVISION_P;
}

/// Type-level marker for [`FSP_REVISION_S`].
pub enum RevS {}
impl FspRevision for RevS {
    const REVISION: u32 = FSP_REVISION_S;
}

const FIRST_MIB: u64 = 1 << 20;
const LOW_MEM_END: u64 = 0xa_0000;
const FOUR_GIB: u64 = 1 << 32;
const MAX_RANGES: usize = 32;

const MCHBAR_BASE: u64 = 0xfedc_0000;
const MCHBAR_SIZE: u32 = 0x2_0000;
const DMIBAR_BASE: u64 = 0xfeda_0000;
const EPBAR_BASE: u64 = 0xfeda_1000;
const REGBAR_BASE: u64 = 0xfb00_0000;
const EDRAMBAR_BASE: u64 = 0xfed8_0000;

const SA_EPBAR: u16 = 0x40;
const SA_MCHBAR: u16 = 0x48;
const SA_PCIEXBAR: u8 = 0x60;
const SA_DMIBAR: u16 = 0x68;
const SA_PAM0: u16 = 0x80;
const SA_BGSM: u16 = 0xb4;
const SA_TSEGMB: u16 = 0xb8;
const SA_TOLUD: u16 = 0xbc;

const MCHBAR_EDRAMBAR: u32 = 0x5408;
const MCHBAR_REGBAR: u32 = 0x5420;
const MCHBAR_BIOS_RESET_CPL: BarReg<u8, BiosResetCpl::Register> = BarReg::new(0x5da8);

/// PCIe ECAM window on Alder Lake-P / Raptor Lake-S (256 MiB at 0xc000_0000).
pub const ECAM_BASE: u32 = 0xc000_0000;
pub const ECAM_SIZE: u32 = 0x1000_0000;

register_bitfields![u8,
    /// System Agent PAM0, 00:00.0, offset 0x80 (8-bit).
    Pam0 [
        LOCK OFFSET(0) NUMBITS(1) [],
        HI_ENABLE OFFSET(4) NUMBITS(2) [
            Disabled = 0,
            ReadOnly = 1,
            WriteOnly = 2,
            ReadWrite = 3,
        ],
    ],
    /// System Agent PAM1..=PAM6, 00:00.0, offsets 0x81..=0x86 (8-bit).
    Pam [
        LO_ENABLE OFFSET(0) NUMBITS(2) [
            Disabled = 0,
            ReadOnly = 1,
            WriteOnly = 2,
            ReadWrite = 3,
        ],
        HI_ENABLE OFFSET(4) NUMBITS(2) [
            Disabled = 0,
            ReadOnly = 1,
            WriteOnly = 2,
            ReadWrite = 3,
        ],
    ],
    /// MCHBAR `BIOS_RESET_CPL`, MCHBAR + 0x5da8 (8-bit).
    BiosResetCpl [
        RST_CPL0 OFFSET(0) NUMBITS(1) [],
        RST_CPL1 OFFSET(1) NUMBITS(1) [],
    ],
];
register_bitfields![u32,
    /// Low dword of a System Agent BAR (MCHBAR/DMIBAR/EPBAR/REGBAR/EDRAMBAR, 32-bit).
    SaBarLow [
        ENABLE OFFSET(0) NUMBITS(1) [],
    ],
    /// System Agent PCIEXBAR, 00:00.0, offset 0x60 (32-bit low half).
    PciexBar [
        ENABLE OFFSET(0) NUMBITS(1) [],
        LENGTH OFFSET(1) NUMBITS(3) [
            Mb256 = 0,
            Mb128 = 1,
            Mb64 = 2,
        ],
        BASE OFFSET(26) NUMBITS(6) [],
    ],
    /// System Agent BGSM, 00:00.0, offset 0xb4 (32-bit).
    Bgsm [
        LOCK OFFSET(0) NUMBITS(1) [],
        BASE OFFSET(20) NUMBITS(12) [],
    ],
    /// System Agent TSEGMB, 00:00.0, offset 0xb8 (32-bit).
    TsegMb [
        LOCK OFFSET(0) NUMBITS(1) [],
        BASE OFFSET(20) NUMBITS(12) [],
    ],
    /// System Agent TOLUD, 00:00.0, offset 0xbc (32-bit).
    Tolud [
        LOCK OFFSET(0) NUMBITS(1) [],
        BASE OFFSET(20) NUMBITS(12) [],
    ],
];

/// Board memory topology hint passed to FSP-M (`FspmConfig.UserBd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserBd {
    Mobile,
    Desktop1Dpc,
    Desktop2DpcDaisyChain,
}

impl UserBd {
    fn to_upd(self) -> FspmUpdUserBd {
        match self {
            Self::Mobile => FspmUpdUserBd::MOBILE,
            Self::Desktop1Dpc => FspmUpdUserBd::DESKTOP1_DPC,
            Self::Desktop2DpcDaisyChain => FspmUpdUserBd::DESKTOP2_DPC_DAISY_CHAIN,
        }
    }
}

/// Requested TSEG size passed to FSP-M (`FspmConfig.TsegSize`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TsegSize {
    Mb4,
    Mb8,
    Mb16,
}

impl TsegSize {
    #[must_use]
    pub const fn bytes(self) -> u32 {
        match self {
            Self::Mb4 => FspmUpdTsegSize::MB4.0,
            Self::Mb8 => 0x80_0000,
            Self::Mb16 => FspmUpdTsegSize::MB16.0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// External Rcomp pull-down resistor value in ohms (0 lets FSP use default).
    pub rcomp_resistor: u16,
    /// Board Rcomp target values (all zeros lets FSP use defaults).
    pub rcomp_target: [u16; 5],
    /// 7-bit SMBus SPD5118 hub addresses per `[memory_controller][dimm_slot]`.
    pub dimms: [[Option<u8>; 2]; 2],
    /// Board topology hint for MRC (`FspmConfig.UserBd`).
    pub user_bd: UserBd,
    /// Requested TSEG size.
    pub tseg_size: TsegSize,
    /// Whether the board interleaves DDR DQ pins across bytes.
    pub dq_pins_interleaved: bool,
    /// Enable integrated graphics during FSP-M/FSP-S (guarded by a 00:02.0 probe).
    pub internal_gfx: bool,
    /// Enable FSP-M serial debug output on legacy COM1 (`0x3f8`).
    pub uart_debug: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The FSP binary does not match this generated UPD layout or variant.
    WrongFsp,
    Call(api::CallError),
    /// Reading a configured DIMM's SPD5118 hub failed, or no DIMM was found.
    Spd(ServiceError),
    /// FSP-M did not return a valid memory map.
    NoMemoryMap,
    /// FSP-S is not in the expected lifecycle phase.
    Phase,
}

impl From<api::CallError> for Error {
    fn from(error: api::CallError) -> Self {
        Self::Call(error)
    }
}

impl From<memmap::RangeError> for Error {
    fn from(_: memmap::RangeError) -> Self {
        Self::NoMemoryMap
    }
}

#[derive(Debug, Clone)]
struct Memory {
    /// End of usable low DRAM below 4 GiB.
    low_end: u32,
    /// All merged usable DRAM above 4 GiB.
    high: RangeVec<MAX_RANGES>,
    /// Address of the FSP-M HOB list in FSP-reserved DRAM.
    hobs: usize,
}

impl Memory {
    fn high_bytes(&self) -> Result<u64, ServiceError> {
        self.high
            .iter()
            .try_fold(0u64, |acc, r| acc.checked_add(r.size()))
            .ok_or(ServiceError::HardwareError)
    }
}

/// Alder Lake / Raptor Lake processor driver parameterized by its expected
/// FSP image revision ([`RevP`] or [`RevS`]).
pub struct AlderLake<R: FspRevision> {
    config: &'static Config,
    memory: Option<Memory>,
    silicon: api::SiliconState,
    _revision: core::marker::PhantomData<R>,
    #[cfg(not(target_os = "none"))]
    host_baseline: bool,
}

#[cfg(not(target_os = "none"))]
impl<R: FspRevision> AlderLake<R> {
    /// Describe a host-side baseline without touching ECAM, for `check-acpi`.
    pub fn set_host_acpi_baseline(&mut self) {
        self.host_baseline = true;
    }
}

impl<R: FspRevision> AlderLake<R> {
    fn sa() -> EcamDevice {
        EcamDevice::new(0, 0, 0)
    }

    /// TOLUD base address as programmed by FSP-M.
    #[must_use]
    pub fn tolud(&self) -> Option<u32> {
        #[cfg(not(target_os = "none"))]
        if self.host_baseline {
            return Some(0x8000_0000);
        }
        let sa = Self::sa();
        // SAFETY: 00:00.0 is the System Agent; offset 0xbc is 32-bit TOLUD.
        let reg = unsafe { sa.register::<u32, Tolud::Register>(SA_TOLUD) };
        let base = reg.read(Tolud::BASE) << 20;
        (base != 0).then_some(base)
    }

    /// TSEG base address as programmed by FSP-M.
    #[must_use]
    pub fn tseg_base(&self) -> Option<u32> {
        let sa = Self::sa();
        // SAFETY: 00:00.0 is the System Agent; offset 0xb8 is 32-bit TSEGMB.
        let reg = unsafe { sa.register::<u32, TsegMb::Register>(SA_TSEGMB) };
        let base = reg.read(TsegMb::BASE) << 20;
        (base != 0).then_some(base)
    }

    /// TSEG `(base, size)` when BGSM sits cleanly above TSEGMB.
    #[must_use]
    pub fn tseg(&self) -> Option<(u32, u32)> {
        let base = self.tseg_base()?;
        let sa = Self::sa();
        // SAFETY: 00:00.0 is the System Agent; offset 0xb4 is 32-bit BGSM.
        let bgsm = unsafe { sa.register::<u32, Bgsm::Register>(SA_BGSM) }.read(Bgsm::BASE) << 20;
        let size = bgsm.checked_sub(base)?;
        (size != 0).then_some((base, size))
    }

    /// Lock BGSM and TSEGMB if still open and verify both lock bits latch.
    pub(crate) fn verify_tseg_locked(&self) -> bool {
        let sa = Self::sa();
        // SAFETY: 00:00.0 is the System Agent; BGSM (0xb4) and TSEGMB (0xb8)
        // are 32-bit registers with LOCK at bit 0.
        let bgsm = unsafe { sa.register::<u32, Bgsm::Register>(SA_BGSM) };
        let tseg = unsafe { sa.register::<u32, TsegMb::Register>(SA_TSEGMB) };
        if !bgsm.is_set(Bgsm::LOCK) {
            bgsm.modify(Bgsm::LOCK::SET);
        }
        if !tseg.is_set(TsegMb::LOCK) {
            tseg.modify(TsegMb::LOCK::SET);
        }
        bgsm.is_set(Bgsm::LOCK) && tseg.is_set(TsegMb::LOCK)
    }

    /// Enable PAM0..=PAM6 shadow DRAM decode for 0xc0000..0x100000.
    fn enable_pam() {
        let sa = Self::sa();
        // SAFETY: 00:00.0 PAM0..=PAM6 are 8-bit registers at 0x80..=0x86.
        unsafe { sa.register::<u8, Pam0::Register>(SA_PAM0) }.write(Pam0::HI_ENABLE::ReadWrite);
        for offset in SA_PAM0 + 1..=SA_PAM0 + 6 {
            unsafe { sa.register::<u8, Pam::Register>(offset) }
                .write(Pam::LO_ENABLE::ReadWrite + Pam::HI_ENABLE::ReadWrite);
        }
    }

    /// Lock PAM0 (`PAM_LOCK`, bit 0) before handoff.
    fn lock_pam() -> Result<(), ServiceError> {
        let sa = Self::sa();
        // SAFETY: 00:00.0 PAM0 is an 8-bit register at 0x80.
        let pam0 = unsafe { sa.register::<u8, Pam0::Register>(SA_PAM0) };
        if pam0.get() == u8::MAX {
            return Err(ServiceError::HardwareError);
        }
        if !pam0.is_set(Pam0::LOCK) {
            pam0.modify(Pam0::LOCK::SET);
        }
        if !pam0.is_set(Pam0::LOCK) {
            fstart_log::error!("AlderLake: PAM0 lock did not latch");
            return Err(ServiceError::HardwareError);
        }
        Ok(())
    }

    /// Signal to the CPU that memory and power management are initialized
    /// (`MCHBAR + 0x5da8` bits 0 and 1).
    fn enable_bios_reset_cpl() {
        // SAFETY: MCHBAR was mapped and enabled in `early_init`.
        let mch = unsafe { MmioWindow::new(MCHBAR_BASE as usize, MCHBAR_SIZE) };
        mch.reg(MCHBAR_BIOS_RESET_CPL)
            .modify(BiosResetCpl::RST_CPL0::SET + BiosResetCpl::RST_CPL1::SET);
    }

    fn publish(&mut self, hobs: &HobList<'_>) -> Result<(), Error> {
        let reserved = hobs.resource(Guid::FSP_RESERVED_MEMORY).ok_or_else(|| {
            fstart_log::error!("HOB: missing FSP_RESERVED_MEMORY");
            Error::NoMemoryMap
        })?;
        if reserved.kind != ResourceKind::ReservedMemory || reserved.length == 0 {
            fstart_log::error!(
                "HOB: bad FSP_RESERVED_MEMORY {:#x}+{:#x}",
                reserved.start,
                reserved.length
            );
            return Err(Error::NoMemoryMap);
        }

        // Upper bound of usable low memory: below FSP reserved memory, optional
        // bootloader TOLUM, TOLUD, and TSEGMB.
        let mut low_end = u32::try_from(reserved.start).map_err(|_| Error::NoMemoryMap)?;
        if let Some(tolum) = hobs.resource(Guid::BOOTLOADER_TOLUM)
            && tolum.length != 0
            && let Ok(start) = u32::try_from(tolum.start)
        {
            low_end = low_end.min(start);
        }
        if let Some(tolud) = self.tolud() {
            low_end = low_end.min(tolud);
        }
        if let Some(tseg_base) = self.tseg_base() {
            low_end = low_end.min(tseg_base);
        }

        let mut memory_ranges = RangeVec::<MAX_RANGES>::new();
        let mut cuts = RangeVec::<MAX_RANGES>::new();
        for hob in hobs.iter() {
            let Hob::Resource(res) = hob else {
                continue;
            };
            let Some(range) = Range::from_span(res.start, res.length)? else {
                continue;
            };
            match res.kind {
                ResourceKind::Memory => {
                    memory_ranges.push(range).map_err(|_| Error::NoMemoryMap)?
                }
                ResourceKind::ReservedMemory | ResourceKind::MemoryMappedIo => {
                    cuts.push(range).map_err(|_| Error::NoMemoryMap)?;
                }
                ResourceKind::Other(_) => {}
            }
        }
        memmap::merge_ranges(&mut memory_ranges)?;
        memmap::merge_ranges(&mut cuts)?;
        for cut in cuts.iter().copied() {
            memmap::subtract_range(&mut memory_ranges, cut)?;
        }

        let low_end_u64 = u64::from(low_end);
        let base_ok = Range::from_bounds(0, LOW_MEM_END)
            .is_some_and(|needed| memmap::covers(&memory_ranges, needed));
        let ram_ok = low_end_u64 > 2 * FIRST_MIB
            && low_end.is_multiple_of(4096)
            && Range::from_bounds(FIRST_MIB, low_end_u64)
                .is_some_and(|needed| memmap::covers(&memory_ranges, needed));
        if !base_ok || !ram_ok {
            fstart_log::error!(
                "HOB: low_end={:#x} base_ok={} ram_ok={}",
                low_end,
                base_ok,
                ram_ok
            );
            return Err(Error::NoMemoryMap);
        }

        let mut high = RangeVec::<MAX_RANGES>::new();
        for r in memory_ranges.iter().copied() {
            if let Some(above) = Range::from_bounds(r.start().max(FOUR_GIB), r.end()) {
                high.push(above).map_err(|_| Error::NoMemoryMap)?;
            }
        }

        let memory = Memory {
            low_end,
            high,
            hobs: hobs.address(),
        };
        let high_total = memory.high_bytes().map_err(|_| Error::NoMemoryMap)?;
        let total_bytes = (LOW_MEM_END + (low_end_u64 - FIRST_MIB))
            .checked_add(high_total)
            .ok_or(Error::NoMemoryMap)?;

        fstart_log::info!(
            "FSP-M: {} MiB usable DRAM, low_end {:#x}, FSP memory {:#x}+{:#x}, HOBs {:#x}",
            total_bytes >> 20,
            low_end,
            reserved.start,
            reserved.length,
            memory.hobs
        );
        self.memory = Some(memory);
        Ok(())
    }

    /// Program System Agent early MMIO windows expected by FSP-M (high dword
    /// before low dword so no partial 32-bit base is ever decoded).
    fn init_sa_bars() {
        let sa = Self::sa();
        for (offset, base) in [
            (SA_MCHBAR, MCHBAR_BASE),
            (SA_DMIBAR, DMIBAR_BASE),
            (SA_EPBAR, EPBAR_BASE),
        ] {
            let [low, high] = [base as u32, (base >> 32) as u32];
            // SAFETY: BSP owns System Agent BAR registers on 00:00.0.
            unsafe {
                sa.register::<u32, ()>(offset + 4).set(high);
                sa.register::<u32, SaBarLow::Register>(offset)
                    .set(low | SaBarLow::ENABLE::SET.value);
            }
        }
        // SAFETY: MCHBAR (0xfedc_0000, 128 KiB) was just mapped and enabled above.
        let mch = unsafe { MmioWindow::new(MCHBAR_BASE as usize, MCHBAR_SIZE) };
        for (offset, base) in [
            (MCHBAR_REGBAR, REGBAR_BASE),
            (MCHBAR_EDRAMBAR, EDRAMBAR_BASE),
        ] {
            let [low, high] = [base as u32, (base >> 32) as u32];
            mch.reg(BarReg::<u32, ()>::new(offset + 4)).set(high);
            mch.reg(BarReg::<u32, SaBarLow::Register>::new(offset))
                .set(low | SaBarLow::ENABLE::SET.value);
        }
    }

    fn effective_internal_gfx(&self) -> bool {
        if !self.config.internal_gfx {
            return false;
        }
        let present = EcamDevice::new(0, 2, 0).vendor_id() != 0xffff;
        if !present {
            fstart_log::warn!("AlderLake: internal_gfx requested but 00:02.0 absent; disabling");
        }
        present
    }

    /// Train memory with FSP-M running in place from flash.
    ///
    /// # Safety
    /// `fsp_m` must be the Alder Lake-P / Raptor Lake-P / Raptor Lake-S FSP-M
    /// matching this UPD layout and `R::REVISION`. Call once on the BSP while
    /// running on native enhanced-NEM CAR, with a bootblock stack sized for
    /// FSP 2.3 (`FSP_USES_CB_STACK`) and `fsp_m_heap` a 16-byte-aligned CAR
    /// buffer below 4 GiB. Returned HOB pointers stay scoped to this call.
    pub unsafe fn init_memory(
        &mut self,
        fsp_m: Component<'static>,
        smbus: &mut I801SmBus,
        fsp_m_heap: &mut [u8; FSP_M_HEAP_SIZE],
    ) -> Result<(), Error> {
        let identity = fsp_m.identity();
        if identity.image_id != FspmUpd::IMAGE_ID
            || identity.image_revision != R::REVISION
            || identity.extended_image_revision != FspmUpd::EXTENDED_IMAGE_REVISION
        {
            return Err(Error::WrongFsp);
        }
        let mut bytes = [0; FspmUpd::SIZE];
        if fsp_m.config().len() != bytes.len() {
            return Err(Error::WrongFsp);
        }
        bytes.copy_from_slice(fsp_m.config());
        let upd = FspmUpd::from_upd_bytes(&mut bytes).map_err(|_| Error::WrongFsp)?;

        let config = self.config;
        let mut spd_bufs = [[0u8; 512]; 4];
        let mut present = [false; 4];
        for (mc, slots) in config.dimms.iter().enumerate() {
            for (dimm, addr) in slots.iter().enumerate() {
                let Some(addr) = *addr else {
                    continue;
                };
                let slot = mc * 2 + dimm;
                if let Some(data) = read_spd5118(smbus, addr).map_err(Error::Spd)? {
                    fstart_log::info!(
                        "SPD5 @{:#x}: {:02x} {:02x} {:02x} {:02x}",
                        addr,
                        data[0],
                        data[1],
                        data[2],
                        data[3]
                    );
                    spd_bufs[slot] = data;
                    present[slot] = true;
                }
            }
        }
        if !present.iter().any(|&p| p) {
            fstart_log::error!("alderlake: no DDR5 DIMMs answered on configured SMBus addresses");
            return Err(Error::Spd(ServiceError::NoDevice));
        }

        let ptr = |slot: usize| -> Result<u32, Error> {
            if present[slot] {
                u32::try_from(spd_bufs[slot].as_ptr().expose_provenance())
                    .map_err(|_| Error::Call(api::CallError::Unreachable))
            } else {
                Ok(0)
            }
        };
        let p00 = ptr(0)?;
        let p01 = ptr(1)?;
        let p10 = ptr(2)?;
        let p11 = ptr(3)?;

        let heap_base = u32::try_from(fsp_m_heap.as_mut_ptr().expose_provenance())
            .map_err(|_| Error::Call(api::CallError::Unreachable))?;
        upd.arch_stack_base = heap_base;
        upd.arch_stack_size = FSP_M_HEAP_SIZE as u32;
        upd.rcomp_resistor = config.rcomp_resistor;
        upd.rcomp_target = config.rcomp_target;
        upd.memory_spd_data_len = FspmUpdMemorySpdDataLen::BYTES512;
        upd.spd_address_table = [0; 16];
        // DDR5: each DIMM feeds both 32-bit subchannels of its controller.
        upd.memory_spd_ptr000 = p00;
        upd.memory_spd_ptr010 = p00;
        upd.memory_spd_ptr001 = p01;
        upd.memory_spd_ptr011 = p01;
        upd.memory_spd_ptr100 = p10;
        upd.memory_spd_ptr110 = p10;
        upd.memory_spd_ptr101 = p11;
        upd.memory_spd_ptr111 = p11;
        let mc0_en = present[0] || present[1];
        let mc1_en = present[2] || present[3];
        upd.disable_mc0_ch0 = !mc0_en;
        upd.disable_mc0_ch1 = !mc0_en;
        upd.disable_mc0_ch2 = true;
        upd.disable_mc0_ch3 = true;
        upd.disable_mc1_ch0 = !mc1_en;
        upd.disable_mc1_ch1 = !mc1_en;
        upd.disable_mc1_ch2 = true;
        upd.disable_mc1_ch3 = true;

        upd.tseg_size = FspmUpdTsegSize(config.tseg_size.bytes());
        upd.user_bd = config.user_bd.to_upd();
        upd.dq_pins_interleaved = config.dq_pins_interleaved;
        upd.ect = true;
        upd.lp_ddr_dq_dqs_re_training = true;
        upd.sa_gv = FspmUpdSaGv::DISABLED;
        upd.rmt = false;
        upd.vtd_disable = FspmUpdVtdDisable::DISABLE_TRUE_VT_D_DISABLED;
        upd.vtd_igd_enable = false;
        upd.vtd_ipu_enable = false;
        upd.vtd_iop_enable = false;
        upd.smbus_enable = true;
        upd.gpio_override =
            FspmUpdGpioOverride::LEVEL1_SKIPS_GPIO_CONFIGURATION_IN_PEI_FSPM_FSPT_PHASE;
        upd.skip_mbp_hob = false;
        upd.bios_guard = false;
        upd.internal_gfx = self.effective_internal_gfx();

        upd.serial_io_uart_debug_mode = FspmUpdSerialIoUartDebugMode::SERIAL_IO_UART_SKIP_INIT;
        upd.serial_io_uart_debug_controller_number =
            FspmUpdSerialIoUartDebugControllerNumber::SERIAL_IO_UART0;
        upd.pcd_isa_serial_uart_base = FspmUpdPcdIsaSerialUartBase::VALUE0X3_F8;
        upd.pcd_serial_debug_baud_rate = FspmUpdPcdSerialDebugBaudRate::VALUE115200;
        let debug_level = if config.uart_debug { 3 } else { 0 };
        if !config.uart_debug {
            upd.pcd_debug_interface_flags
                .remove(FspmUpdPcdDebugInterfaceFlags::UART);
        }
        upd.pcd_serial_debug_level = debug_level;
        upd.serial_debug_mrc_level = debug_level;

        // SAFETY: caller's contract; header and UPD identity checked above.
        let hobs = unsafe { api::memory_init(&fsp_m, &mut bytes) }?;
        self.publish(&hobs)
    }

    /// Initialize silicon with FSP-S running in place from flash.
    ///
    /// # Safety
    /// `fsp_s` must match this platform's `R::REVISION` and stay mapped in
    /// place. Call once on the BSP on a DRAM stack before PCI enumeration.
    pub unsafe fn init_silicon(&mut self, fsp_s: Component<'static>) -> Result<(), Error> {
        let identity = fsp_s.identity();
        if identity.image_id != FspsUpd::IMAGE_ID
            || identity.image_revision != R::REVISION
            || identity.extended_image_revision != FspsUpd::EXTENDED_IMAGE_REVISION
        {
            return Err(Error::WrongFsp);
        }
        let mut bytes = [0; FspsUpd::SIZE];
        if fsp_s.config().len() != bytes.len() {
            return Err(Error::WrongFsp);
        }
        bytes.copy_from_slice(fsp_s.config());
        let upd = FspsUpd::from_upd_bytes(&mut bytes).map_err(|_| Error::WrongFsp)?;

        // Match coreboot soc/intel/alderlake/fsp_params.c for native MP/SMM/timer
        // ownership and no HECI EOP yet.
        #[cfg(target_os = "none")]
        {
            upd.cpu_mp_ppi = ppi::mp_services2_noop_ptr()?;
        }
        upd.skip_mp_init = FspsUpdSkipMpInit::SKIP;
        upd.enable_tco_timer = true;
        upd.enable8254_clock_gating = false;
        upd.enable8254_clock_gating_on_s3 = false;
        upd.skip_pam_lock = true;
        upd.end_of_post_message = FspsUpdEndOfPostMessage::DISABLE;
        upd.pch_lock_down_global_smi = false;
        upd.pch_lock_down_bios_interface = true;
        upd.pch_unlock_gpio_pads = false;
        upd.rtc_memory_lock = true;
        upd.pei_graphics_peim_init = self.effective_internal_gfx();
        upd.fsp_event_handler = 0;

        // SAFETY: caller's contract; header and UPD identity checked above.
        let silicon = unsafe { api::Silicon::init(&fsp_s, &mut bytes) }?;
        Self::enable_bios_reset_cpl();
        self.silicon.set_initialized(silicon);
        Ok(())
    }

    /// Tell FSP-S that PCI enumeration completed.
    pub fn pci_enumerated(&mut self) -> Result<(), Error> {
        let silicon = self.silicon.take_initialized().ok_or(Error::Phase)?;
        self.silicon.set_pci_enumerated(silicon.pci_enumerated()?);
        Ok(())
    }

    /// Notify FSP-S ReadyToBoot and EndOfFirmware before jumping to a payload.
    pub fn leave_firmware(&mut self) -> Result<(), Error> {
        let silicon = self.silicon.take_pci_enumerated().ok_or(Error::Phase)?;
        Ok(silicon.ready_to_boot()?.end_of_firmware()?)
    }
}

impl<R: FspRevision> MemoryDetector for AlderLake<R> {
    fn detect_memory(&self, entries: &mut [E820Entry]) -> Result<usize, ServiceError> {
        let memory = self.memory.as_ref().ok_or(ServiceError::NotInitialized)?;
        let ram = |base, size| E820Entry::new(base, size, E820Kind::Ram);
        let low = [
            ram(0, LOW_MEM_END),
            ram(FIRST_MIB, u64::from(memory.low_end) - FIRST_MIB),
        ];
        let tolud = self.tolud().unwrap_or(memory.low_end).max(memory.low_end);
        let reserved = (tolud > memory.low_end).then(|| {
            E820Entry::new(
                u64::from(memory.low_end),
                u64::from(tolud - memory.low_end),
                E820Kind::Reserved,
            )
        });
        let ecam = E820Entry::new(
            u64::from(ECAM_BASE),
            u64::from(ECAM_SIZE),
            E820Kind::Reserved,
        );
        let high = memory
            .high
            .iter()
            .map(|range| ram(range.start(), range.size()));
        let mut count = 0;
        for entry in low.into_iter().chain(reserved).chain([ecam]).chain(high) {
            *entries.get_mut(count).ok_or(ServiceError::InvalidParam)? = entry;
            count += 1;
        }
        // Cache all DRAM write-back; SMRRs cover TSEG separately.
        let low_dram = (0, u64::from(tolud));
        let high_dram = memory
            .high
            .iter()
            .map(|range| (range.start(), range.size()));
        fstart_arch::x86::mtrr::set_ram_wb_ranges_from(
            core::iter::once(low_dram).chain(high_dram),
        )?;
        Ok(count)
    }

    fn total_ram_bytes(&self) -> Result<u64, ServiceError> {
        let memory = self.memory.as_ref().ok_or(ServiceError::NotInitialized)?;
        let low = LOW_MEM_END + (u64::from(memory.low_end) - FIRST_MIB);
        low.checked_add(memory.high_bytes()?)
            .ok_or(ServiceError::HardwareError)
    }
}

impl<R: FspRevision> IntelNorthbridgeDriver for AlderLake<R> {
    type Config = Config;
    type Options = ();
    const ACPI_PCI_ROOT_NAME: &'static str = "PCI0";
    const ACPI_IGD_NAME: &'static str = "GFX0";
    const KNOBS: &'static [fstart_options::Knob<()>] = &[];

    fn board_options(_config: &Config) {}
    fn options(&self) {}
    fn set_options(&mut self, _options: ()) {}

    fn pci_root(&self) -> Result<PciRoot, PciEcamError> {
        let mmio_base = u64::from(self.tolud().unwrap_or(0x8000_0000));
        let mmio_end = u64::from(ECAM_BASE);
        if mmio_base >= mmio_end {
            return Err(PciEcamError::ConfigError);
        }
        let info = PciRootInfo {
            segment: 0,
            ecam_base: u64::from(ECAM_BASE),
            bus_start: 0,
            bus_end: 255,
        };
        let window = |range| PciResource {
            role: PciRole::Window,
            range,
        };
        PciRoot::new(
            info,
            [
                // Keep below SMBus (0xefa0) and above ACPI (0x1800) / legacy ports.
                window(PciWindow::io(0x2000, 0xc000)),
                window(PciWindow::mmio(mmio_base, mmio_end - mmio_base)),
                PciRole::Own.mmio(u64::from(ECAM_BASE), u64::from(ECAM_SIZE)),
                PciRole::Forwarded.mmio(0xa_0000, 0x2_0000),
                PciRole::Forwarded.mmio(crate::sunrise_point::early::SPI_BASE as u64, 0x1000),
            ],
        )
    }

    fn memory_handoff(&self) -> Option<u64> {
        self.memory.as_ref().map(|memory| memory.hobs as u64)
    }

    unsafe fn adopt_memory(&mut self, handoff: u64) -> Result<(), ServiceError> {
        let address = usize::try_from(handoff).map_err(|_| ServiceError::InvalidParam)?;
        // SAFETY: caller passes the HOB list address returned by FSP-M in bootblock.
        unsafe { HobList::at(address) }
            .map_err(|_| Error::NoMemoryMap)
            .and_then(|hobs| self.publish(&hobs))
            .map_err(|_| ServiceError::HardwareError)
    }

    fn new_from_config(config: &'static Config) -> Result<Self, ServiceError> {
        Ok(Self {
            config,
            memory: None,
            silicon: api::SiliconState::Off,
            _revision: core::marker::PhantomData,
            #[cfg(not(target_os = "none"))]
            host_baseline: false,
        })
    }

    fn config(&self) -> &'static Config {
        self.config
    }

    fn pre_console_init(&mut self) -> Result<(), ServiceError> {
        let wanted = ECAM_BASE | PciexBar::LENGTH::Mb256.value | PciexBar::ENABLE::SET.value;
        // SAFETY: BSP owns System Agent PCIEXBAR (00:00.0 offsets 0x60/0x64)
        // through legacy CF8/CFC before ECAM consumers start.
        unsafe {
            let low = fstart_pci::cf8::read32(0, 0, 0, SA_PCIEXBAR);
            let high = fstart_pci::cf8::read32(0, 0, 0, SA_PCIEXBAR + 4);
            if low != wanted || high != 0 {
                fstart_pci::cf8::write32(0, 0, 0, SA_PCIEXBAR + 4, 0);
                fstart_pci::cf8::write32(0, 0, 0, SA_PCIEXBAR, wanted);
                if fstart_pci::cf8::read32(0, 0, 0, SA_PCIEXBAR) != wanted
                    || fstart_pci::cf8::read32(0, 0, 0, SA_PCIEXBAR + 4) != 0
                {
                    return Err(ServiceError::HardwareError);
                }
            }
        }
        ecam::init(ECAM_BASE as usize);
        Ok(())
    }

    fn early_init(&mut self) -> Result<(), ServiceError> {
        // Clear any stale TSEGMB left across warm reset before FSP-M runs;
        // `ramstage_early_init` overrides this so ramstage never touches it.
        // SAFETY: BSP owns System Agent 00:00.0 TSEGMB (offset 0xb8).
        let tseg = unsafe { Self::sa().register::<u32, TsegMb::Register>(SA_TSEGMB) };
        if !tseg.is_set(TsegMb::LOCK) {
            tseg.set(0);
        }
        Self::init_sa_bars();
        Ok(())
    }

    fn ramstage_early_init(&mut self) -> Result<(), ServiceError> {
        // Preserve live FSP-trained TSEGMB even if unlocked; only reopen SA BARs.
        Self::init_sa_bars();
        Ok(())
    }

    fn set_boot_path(&mut self, _boot_path: BootPath) {}

    fn early_post_dram_init(&mut self) -> Result<(), ServiceError> {
        if let Some((base, size)) = self.tseg() {
            fstart_log::info!("TSEG: {:#x}+{:#x}", base, size);
        } else if let Some(base) = self.tseg_base() {
            fstart_log::info!("TSEG base: {:#x}", base);
        }
        let end = self
            .memory
            .as_ref()
            .ok_or(ServiceError::NotInitialized)?
            .low_end;
        // SAFETY: `publish` verified `[1 MiB, end)` is free mapped DRAM and `> 2 MiB`.
        unsafe { crate::check_low_memory(end) }
    }

    fn bootstrap_ram_end(&self) -> Result<u64, ServiceError> {
        self.memory
            .as_ref()
            .map(|memory| u64::from(memory.low_end))
            .ok_or(ServiceError::NotInitialized)
    }

    fn stage_local_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    fn post_dram_init(&mut self) -> Result<(), ServiceError> {
        Self::enable_pam();
        Ok(())
    }

    fn finalize_init(&mut self) -> Result<(), ServiceError> {
        // SMM_CODE_CHK_EN and CSE End-of-Post are still deferred.
        Self::lock_pam()
    }

    fn processor_counts(&self) -> Option<(u16, u16)> {
        #[cfg(target_os = "none")]
        {
            use fstart_arch::x86::cpu::{
                intel::ratio::{CORE_THREAD_COUNT, CoreThreadCount},
                msr::{MsrAccess, NativeMsr},
            };
            use tock_registers::interfaces::Readable;
            // SAFETY: MSR_CORE_THREAD_COUNT (0x35) exists on Alder Lake / Raptor
            // Lake and reports physical cores in [31:16] and logical threads in
            // [15:0] across both P-cores and E-cores (coreboot cpu_read_topology).
            let raw = unsafe { NativeMsr::new() }.reg(CORE_THREAD_COUNT).extract();
            let threads = raw.read(CoreThreadCount::THREADS) as u16;
            let cores = raw.read(CoreThreadCount::CORES) as u16;
            if cores != 0 && threads != 0 {
                return Some((cores, threads));
            }
        }
        None
    }
}
