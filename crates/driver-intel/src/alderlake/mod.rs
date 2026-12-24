// SPDX-License-Identifier: MIT OR Apache-2.0
//! Alder Lake-P / Raptor Lake-P / Raptor Lake-S: the processor side of an
//! Intel 12th/13th Gen client platform using the 32-bit FSP.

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
    mmio::MmioWindow,
    services::{
        ServiceError,
        memory_detect::{E820Entry, E820Kind, MemoryDetector},
    },
};
use fstart_fsp::{
    Component, api,
    hob::{Guid, Hob, HobList, ResourceKind},
};
use fstart_pci::ecam::{self, EcamDevice};
use tock_registers::{interfaces::Readable, register_bitfields};
use upd::fspm::{
    FspmUpd, FspmUpdGpioOverride, FspmUpdMemorySpdDataLen, FspmUpdPcdIsaSerialUartBase,
    FspmUpdPcdSerialDebugBaudRate, FspmUpdSaGv, FspmUpdSerialIoUartDebugControllerNumber,
    FspmUpdSerialIoUartDebugMode, FspmUpdTsegSize, FspmUpdUserBd, FspmUpdVtdDisable,
};

/// Cache-as-RAM window that FSP-T sets up. Verified on `riddler` (`intel-rpls-rvp`);
/// `bentley` (`intel-adlrvp-p`) remains unverified due to silent host UART0.
pub const CAR_BASE: u32 = 0xfef0_0000;
pub const CAR_SIZE: u32 = 0x0c_0000;
/// Space at the start of CAR reserved for FSP-M's temporary RAM / HOBs (160 KiB,
/// matching FSP-M's default `StackSize`). On FSP 2.3 (`FSP_USES_CB_STACK`),
/// FSP-M runs directly on the bootblock stack rather than this region.
pub const FSP_M_CAR_SIZE: u32 = 0x02_8000;
/// Space at the top of CAR kept by FSP-T.
pub const FSP_T_CAR_SIZE: u32 = 0x1000;

/// FSP image revision for `RaptorLakeFspBinPkg/Client/RaptorLakeP/Fsp.fd`.
pub const FSP_REVISION_P: u32 = 0x0c01_c850;
/// FSP image revision for `RaptorLakeFspBinPkg/Client/RaptorLakeS/Fsp.fd`.
pub const FSP_REVISION_S: u32 = 0x0c00_c850;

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
const SA_PCIEXBAR: u16 = 0x60;
const SA_DMIBAR: u16 = 0x68;
const SA_BGSM: u16 = 0xb4;
const SA_TSEGMB: u16 = 0xb8;
const SA_TOLUD: u16 = 0xbc;

const MCHBAR_EDRAMBAR: u32 = 0x5408;
const MCHBAR_REGBAR: u32 = 0x5420;

/// PCIe ECAM window on Alder Lake-P / Raptor Lake-S (256 MiB at 0xc000_0000).
pub const ECAM_BASE: u32 = 0xc000_0000;
pub const ECAM_SIZE: u32 = 0x1000_0000;

/// Static FSP-T UPD block for `ADLUPD_T` rev 2 with legacy COM1 (0x3f8) debug output.
/// Used by `fstart_platform_intel::entry!(main, reset_vector, fsp: alderlake)`.
pub const TEMP_RAM_CONFIG: TempRamConfig = {
    use upd::fspt::FsptUpd;
    const fn put<const N: usize>(bytes: &mut [u8; FsptUpd::SIZE], at: usize, value: [u8; N]) {
        let mut i = 0;
        while i < N {
            bytes[at + i] = value[i];
            i += 1;
        }
    }
    let mut bytes = [0; FsptUpd::SIZE];
    put(&mut bytes, 0x00, FsptUpd::SIGNATURE);
    put(&mut bytes, 0x08, [2]);
    // FSPT_ARCH_UPD: Revision = 1, Length = 0x20.
    put(&mut bytes, 0x20, [1]);
    put(&mut bytes, 0x24, 0x20u32.to_le_bytes());
    put(
        &mut bytes,
        core::mem::offset_of!(FsptUpd, code_region_base),
        0xff00_0000u32.to_le_bytes(),
    );
    put(
        &mut bytes,
        core::mem::offset_of!(FsptUpd, code_region_size),
        0x0100_0000u32.to_le_bytes(),
    );
    put(
        &mut bytes,
        core::mem::offset_of!(FsptUpd, pcd_pci_express_base_address),
        (ECAM_BASE as u64).to_le_bytes(),
    );
    put(
        &mut bytes,
        core::mem::offset_of!(FsptUpd, pcd_pci_express_region_length),
        ECAM_SIZE.to_le_bytes(),
    );
    put(
        &mut bytes,
        core::mem::offset_of!(FsptUpd, pcd_serial_io_uart_parity),
        [1],
    );
    put(
        &mut bytes,
        core::mem::offset_of!(FsptUpd, pcd_serial_io_uart_data_bits),
        [8],
    );
    put(
        &mut bytes,
        core::mem::offset_of!(FsptUpd, pcd_serial_io_uart_stop_bits),
        [1],
    );
    put(
        &mut bytes,
        core::mem::offset_of!(FsptUpd, pcd_lpc_uart_debug_enable),
        [1],
    );
    // BIT1 = UART debug interface.
    put(
        &mut bytes,
        core::mem::offset_of!(FsptUpd, pcd_debug_interface_flags),
        [0x02],
    );
    put(
        &mut bytes,
        core::mem::offset_of!(FsptUpd, pcd_serial_debug_level),
        [3],
    );
    put(&mut bytes, FsptUpd::SIZE - 2, 0x55aau16.to_le_bytes());
    TempRamConfig(bytes)
};

#[repr(C, align(16))]
pub struct TempRamConfig([u8; upd::fspt::FsptUpd::SIZE]);

register_bitfields![u32,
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
    /// Requested TSEG size in bytes.
    pub tseg_size: u32,
    /// Whether the board interleaves DDR DQ pins across bytes.
    pub dq_pins_interleaved: bool,
    /// Enable integrated graphics during FSP-M.
    pub internal_gfx: bool,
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
}

impl From<api::CallError> for Error {
    fn from(error: api::CallError) -> Self {
        Self::Call(error)
    }
}

/// Non-empty half-open physical address interval `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Range {
    start: u64,
    end: u64,
}

impl Range {
    fn from_hob(start: u64, length: u64) -> Result<Option<Self>, Error> {
        if length == 0 {
            return Ok(None);
        }
        let end = start.checked_add(length).ok_or(Error::NoMemoryMap)?;
        Ok(Some(Self { start, end }))
    }

    fn size(self) -> u64 {
        self.end - self.start
    }
}

type RangeVec = heapless::Vec<Range, MAX_RANGES>;

/// Sort and merge overlapping or adjacent intervals.
fn merge_ranges(ranges: &mut RangeVec) -> Result<(), Error> {
    ranges.sort_unstable_by_key(|r| (r.start, r.end));
    let mut merged = RangeVec::new();
    for cur in ranges.iter().copied() {
        if let Some(last) = merged.last_mut()
            && cur.start <= last.end
        {
            last.end = last.end.max(cur.end);
        } else {
            merged.push(cur).map_err(|_| Error::NoMemoryMap)?;
        }
    }
    *ranges = merged;
    Ok(())
}

/// Check whether `needed` is completely contained in the merged `ranges`.
fn covers(ranges: &[Range], needed: Range) -> bool {
    ranges
        .iter()
        .any(|r| r.start <= needed.start && needed.end <= r.end)
}

/// Subtract `cut` from every interval in `ranges`.
fn subtract_range(ranges: &mut RangeVec, cut: Range) -> Result<(), Error> {
    let mut out = RangeVec::new();
    for r in ranges.iter().copied() {
        if cut.end <= r.start || cut.start >= r.end {
            out.push(r).map_err(|_| Error::NoMemoryMap)?;
            continue;
        }
        if r.start < cut.start {
            out.push(Range {
                start: r.start,
                end: cut.start,
            })
            .map_err(|_| Error::NoMemoryMap)?;
        }
        if cut.end < r.end {
            out.push(Range {
                start: cut.end,
                end: r.end,
            })
            .map_err(|_| Error::NoMemoryMap)?;
        }
    }
    *ranges = out;
    Ok(())
}

#[derive(Debug, Clone)]
struct Memory {
    /// End of usable low DRAM below 4 GiB.
    low_end: u32,
    high: RangeVec,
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
/// FSP image revision ([`FSP_REVISION_P`] or [`FSP_REVISION_S`]).
pub struct AlderLake<const FSP_REVISION: u32> {
    config: &'static Config,
    memory: Option<Memory>,
}

impl<const FSP_REVISION: u32> AlderLake<FSP_REVISION> {
    fn sa() -> EcamDevice {
        EcamDevice::new(0, 0, 0)
    }

    /// TOLUD base address as programmed by FSP-M.
    #[must_use]
    pub fn tolud(&self) -> Option<u32> {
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

        let mut memory_ranges = RangeVec::new();
        let mut cuts = RangeVec::new();
        for hob in hobs.iter() {
            let Hob::Resource(res) = hob else {
                continue;
            };
            let Some(range) = Range::from_hob(res.start, res.length)? else {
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
        merge_ranges(&mut memory_ranges)?;
        merge_ranges(&mut cuts)?;
        for cut in cuts.iter().copied() {
            subtract_range(&mut memory_ranges, cut)?;
        }

        let low_end_u64 = u64::from(low_end);
        let base_ok = covers(
            &memory_ranges,
            Range {
                start: 0,
                end: LOW_MEM_END,
            },
        );
        let ram_ok = low_end_u64 > 2 * FIRST_MIB
            && low_end.is_multiple_of(4096)
            && covers(
                &memory_ranges,
                Range {
                    start: FIRST_MIB,
                    end: low_end_u64,
                },
            );
        if !base_ok || !ram_ok {
            fstart_log::error!(
                "HOB: low_end={:#x} base_ok={} ram_ok={}",
                low_end,
                base_ok,
                ram_ok
            );
            return Err(Error::NoMemoryMap);
        }

        let mut high = RangeVec::new();
        for r in memory_ranges.iter().copied() {
            if r.end > FOUR_GIB {
                high.push(Range {
                    start: r.start.max(FOUR_GIB),
                    end: r.end,
                })
                .map_err(|_| Error::NoMemoryMap)?;
            }
        }

        let memory = Memory { low_end, high };
        let high_total = memory.high_bytes().map_err(|_| Error::NoMemoryMap)?;
        let total_bytes = (LOW_MEM_END + (low_end_u64 - FIRST_MIB))
            .checked_add(high_total)
            .ok_or(Error::NoMemoryMap)?;

        fstart_log::info!(
            "FSP-M: {} MiB usable DRAM, low_end {:#x}, FSP memory {:#x}+{:#x}",
            total_bytes >> 20,
            low_end,
            reserved.start,
            reserved.length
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
            sa.write32(offset + 4, (base >> 32) as u32);
            sa.write32(offset, (base as u32) | 1);
        }
        // SAFETY: MCHBAR (0xfedc_0000, 128 KiB) was just mapped and enabled above.
        let mch = unsafe { MmioWindow::new(MCHBAR_BASE as usize, MCHBAR_SIZE) };
        for (offset, base) in [
            (MCHBAR_REGBAR, REGBAR_BASE),
            (MCHBAR_EDRAMBAR, EDRAMBAR_BASE),
        ] {
            mch.write32(offset + 4, (base >> 32) as u32);
            mch.write32(offset, (base as u32) | 1);
        }
    }

    /// Train memory with FSP-M running in place from flash.
    ///
    /// # Safety
    /// `fsp_m` must be the Alder Lake-P / Raptor Lake-P / Raptor Lake-S FSP-M
    /// matching this UPD layout and `FSP_REVISION`. Call once on the BSP while
    /// running on the CAR window FSP-T initialized, with a bootblock stack
    /// sized for FSP 2.3 (`FSP_USES_CB_STACK`) and [`FSP_M_CAR_SIZE`] bytes at
    /// [`CAR_BASE`] unused.
    pub unsafe fn init_memory(
        &mut self,
        fsp_m: Component<'static>,
        smbus: &mut I801SmBus,
    ) -> Result<(), Error> {
        let identity = fsp_m.identity();
        if identity.image_id != FspmUpd::IMAGE_ID
            || identity.image_revision != FSP_REVISION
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

        upd.arch_stack_base = CAR_BASE;
        upd.arch_stack_size = FSP_M_CAR_SIZE;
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

        upd.tseg_size = FspmUpdTsegSize(config.tseg_size);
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
        upd.internal_gfx = config.internal_gfx;

        upd.serial_io_uart_debug_mode = FspmUpdSerialIoUartDebugMode::SERIAL_IO_UART_SKIP_INIT;
        upd.serial_io_uart_debug_controller_number =
            FspmUpdSerialIoUartDebugControllerNumber::SERIAL_IO_UART0;
        upd.pcd_isa_serial_uart_base = FspmUpdPcdIsaSerialUartBase::VALUE0X3_F8;
        upd.pcd_serial_debug_baud_rate = FspmUpdPcdSerialDebugBaudRate::VALUE115200;
        upd.pcd_serial_debug_level = 3;
        upd.serial_debug_mrc_level = 3;

        // SAFETY: caller's contract; header and UPD identity checked above.
        let hobs = unsafe { api::memory_init(&fsp_m, &mut bytes) }?;
        self.publish(&hobs)
    }
}

impl<const FSP_REVISION: u32> MemoryDetector for AlderLake<FSP_REVISION> {
    fn detect_memory(&self, entries: &mut [E820Entry]) -> Result<usize, ServiceError> {
        let memory = self.memory.as_ref().ok_or(ServiceError::NotInitialized)?;
        let ram = |base, size| E820Entry::new(base, size, E820Kind::Ram);
        let low = [
            ram(0, LOW_MEM_END),
            ram(FIRST_MIB, u64::from(memory.low_end) - FIRST_MIB),
        ];
        let high = memory
            .high
            .iter()
            .map(|range| ram(range.start, range.size()));
        let mut count = 0;
        for entry in low.into_iter().chain(high) {
            *entries.get_mut(count).ok_or(ServiceError::InvalidParam)? = entry;
            count += 1;
        }
        Ok(count)
    }

    fn total_ram_bytes(&self) -> Result<u64, ServiceError> {
        let memory = self.memory.as_ref().ok_or(ServiceError::NotInitialized)?;
        let low = LOW_MEM_END + (u64::from(memory.low_end) - FIRST_MIB);
        low.checked_add(memory.high_bytes()?)
            .ok_or(ServiceError::HardwareError)
    }
}

impl<const FSP_REVISION: u32> IntelNorthbridgeDriver for AlderLake<FSP_REVISION> {
    type Config = Config;
    type Options = ();
    const ACPI_PCI_ROOT_NAME: &'static str = "PCI0";
    const ACPI_IGD_NAME: &'static str = "GFX0";
    const KNOBS: &'static [fstart_options::Knob<()>] = &[];

    fn board_options(_config: &Config) {}
    fn options(&self) {}
    fn set_options(&mut self, _options: ()) {}

    fn pci_root(&self) -> Result<fstart_pci::PciRoot, fstart_pci::PciEcamError> {
        Err(fstart_pci::PciEcamError::ConfigError)
    }

    fn new_from_config(config: &'static Config) -> Result<Self, ServiceError> {
        Ok(Self {
            config,
            memory: None,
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
            let low = fstart_pci::cf8::read32(0, 0, 0, SA_PCIEXBAR as u8);
            let high = fstart_pci::cf8::read32(0, 0, 0, (SA_PCIEXBAR + 4) as u8);
            if low != wanted || high != 0 {
                fstart_pci::cf8::write32(0, 0, 0, (SA_PCIEXBAR + 4) as u8, 0);
                fstart_pci::cf8::write32(0, 0, 0, SA_PCIEXBAR as u8, wanted);
                if fstart_pci::cf8::read32(0, 0, 0, SA_PCIEXBAR as u8) != wanted
                    || fstart_pci::cf8::read32(0, 0, 0, (SA_PCIEXBAR + 4) as u8) != 0
                {
                    return Err(ServiceError::HardwareError);
                }
            }
        }
        ecam::init(ECAM_BASE as usize);
        Ok(())
    }

    fn early_init(&mut self) -> Result<(), ServiceError> {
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
}
